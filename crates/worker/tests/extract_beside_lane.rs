#![allow(clippy::unwrap_used)]
//! Spec 0225 (ADR 0020): the claim extraction of an ingest group makes its model calls beside
//! the tenant's lane; only each window's write takes the lane.
//!
//! The model is a function of the request, and the extraction of a source with "SLOW" in it is
//! held at a gate until the test lets it go. Everything is counted or awaited, never timed.
mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use ko_kernel::*;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, Purpose, Usage,
};
use ko_store::Ref;
use ko_worker::{Job, JobQueue, Worker};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

fn answer(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage::default(),
        model: "mock".into(),
    })
}

/// Every sentence "Acme <attribute> is <value>." of a quoted source is one claim about Acme.
fn claims_in(req: &ChatRequest) -> Value {
    let prompt: String = req
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let mut claims = Vec::new();
    for (n, text) in quoted_sources(&prompt) {
        for sentence in text.split('.') {
            let Some(rest) = sentence.trim().strip_prefix("Acme ") else {
                continue;
            };
            let Some((attr, value)) = rest.split_once(" is ") else {
                continue;
            };
            claims.push(acme_claim(
                attr,
                value,
                &format!("Acme {attr} is {value}."),
                n,
            ));
        }
    }
    extraction(claims)
}

/// The judge agrees with the structural rule, as the common mock's does.
fn verdicts(req: &ChatRequest) -> Value {
    let results: Vec<Value> = req
        .messages
        .iter()
        .flat_map(|m| m.content.lines())
        .filter(|l| l.contains(ko_conflict::STRUCTURAL_HINT))
        .filter_map(|l| l.strip_prefix('[')?.split_once(']')?.0.parse::<i64>().ok())
        .map(|i| json!({ "index": i, "relation": "contradicts", "explanation": "scripted" }))
        .collect();
    json!({ "results": results })
}

fn model() -> Arc<MockChat> {
    Arc::new(MockChat::new().with_handler(|req| match req.purpose {
        Purpose::Extraction => answer(claims_in(req)),
        Purpose::ConflictCheck => answer(verdicts(req)),
        Purpose::Summary => answer(json!({ "summary": "Summary [1]" })),
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
}

/// The model, with the extraction of a "SLOW" source held while the gate is closed.
struct Gate {
    inner: Arc<MockChat>,
    closed: AtomicBool,
    permits: Semaphore,
    /// Extraction requests made, held or not.
    extractions: AtomicUsize,
    /// Extraction requests that met the closed gate.
    held: AtomicUsize,
    prompts: Mutex<Vec<String>>,
}

impl Gate {
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
    fn release(&self) {
        self.closed.store(false, Ordering::SeqCst);
        self.permits.add_permits(10_000);
    }
    fn held(&self) -> usize {
        self.held.load(Ordering::SeqCst)
    }
    fn extractions(&self) -> usize {
        self.extractions.load(Ordering::SeqCst)
    }
    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

#[async_trait]
impl ChatModel for Gate {
    fn info(&self) -> ko_models::ProviderInfo {
        self.inner.info()
    }
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        if request.purpose == Purpose::Extraction {
            self.extractions.fetch_add(1, Ordering::SeqCst);
            let prompt: String = request
                .messages
                .iter()
                .map(|m| m.content.clone())
                .collect::<Vec<_>>()
                .join("\n");
            let slow = prompt.contains("SLOW");
            self.prompts.lock().unwrap().push(prompt);
            if slow && self.closed.load(Ordering::SeqCst) {
                self.held.fetch_add(1, Ordering::SeqCst);
                self.permits.acquire().await.unwrap().forget();
            }
        }
        self.inner.chat(request).await
    }
}

struct World {
    e: Env,
    t: T,
    gate: Arc<Gate>,
}

async fn world(cap: usize) -> World {
    let mut e = env();
    let gate = Arc::new(Gate {
        inner: model(),
        closed: AtomicBool::new(false),
        permits: Semaphore::new(0),
        extractions: AtomicUsize::new(0),
        held: AtomicUsize::new(0),
        prompts: Mutex::default(),
    });
    e.models = ModelSet::offline(gate.clone());
    e.rt = e.runtime(Setup::default()).with_model_phase_in_flight(cap);
    let t = e.tenant("acme-co").await;
    World { e, t, gate }
}

/// Long enough that two such sources are two extraction windows.
fn long(facts: &str) -> String {
    let mut text = facts.to_owned();
    for i in 0..22 {
        text.push_str(&format!(" This is only filler text, line number {i}."));
    }
    text
}

async fn ingest(w: &World, sources: Vec<SourceId>) {
    w.e.queue
        .enqueue(Job::Ingest {
            tenant: w.t.id(),
            sources,
            cause: Cause::Human,
        })
        .await
        .unwrap();
}

/// A save: one short source and its ingest.
async fn save(w: &World, text: &str) -> SourceId {
    let s = w.t.source(text, None).await;
    ingest(w, vec![s]).await;
    s
}

/// An upload's sources (long, so a window each) and their ingest, as `IngestFile` queues it.
async fn upload(w: &World, texts: &[&str]) -> Vec<SourceId> {
    let mut sources = Vec::new();
    for text in texts {
        sources.push(w.t.source(&long(text), None).await);
    }
    ingest(w, sources.clone()).await;
    sources
}

async fn statements(t: &T) -> Vec<String> {
    let mut out: Vec<String> = t
        .claims()
        .await
        .iter()
        .map(|c| c.value.statement.clone())
        .collect();
    out.sort();
    out
}

/// The tenant's work, without ids: claims with status and labels, conflicts by their sides.
async fn written(t: &T) -> Vec<String> {
    let claims = t.claims().await;
    let statement = |id: &ClaimId| {
        claims
            .iter()
            .find(|c| c.value.id == *id)
            .map(|c| c.value.statement.clone())
            .unwrap_or_default()
    };
    let mut out: Vec<String> = claims
        .iter()
        .map(|c| {
            format!(
                "{} | {:?} | {:?} | confidential {}",
                c.value.statement, c.value.status, c.labels, c.value.confidential
            )
        })
        .collect();
    for c in t.all::<Conflict>().await {
        let mut sides: Vec<String> = c.value.claims.iter().map(statement).collect();
        sides.sort();
        out.push(format!("conflict {:?} {sides:?}", c.value.status));
    }
    out.sort();
    out
}

async fn relabel(t: &T, source: SourceId, label: &str) {
    let mut node = t
        .store()
        .get_node(&t.sys(), &Ref::main(), source.into())
        .await
        .unwrap()
        .unwrap();
    node.labels = LabelSet::from_labels([Label::new(label).unwrap()]);
    let mut tx = t.graph().tx(&t.sys(), &BranchName::main()).await.unwrap();
    tx.put_node(node).unwrap();
    tx.commit_at(Cause::Human, "relabel", Vec::new(), ts())
        .await
        .unwrap();
}

/// Polls (yielding to the other futures of the test) until `f`; a bound turns a hang into a
/// failure.
async fn until<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..200_000 {
        if f().await {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("never happened: {what}");
}

async fn no_trouble(w: &World) {
    assert!(
        w.e.queue.dead().await.is_empty(),
        "{:?}",
        w.e.queue.dead().await
    );
    assert!(w.e.queue.unfinished().await.is_empty());
}

#[tokio::test]
async fn a_save_goes_ahead_while_an_uploads_extraction_waits_for_the_model() {
    let w = world(2).await;
    w.gate.close();
    upload(&w, &["SLOW. Acme terms is net30."]).await;

    let worker = Worker::new(w.e.rt.clone());
    let drain = worker.run_until_idle(ts());
    let driver = async {
        until("the upload's extraction waits", || async {
            w.gate.held() == 1
        })
        .await;
        save(&w, "Acme owner is lea.").await;
        // The lane is free while the model is out: the save is extracted and committed.
        until("the save is written", || async {
            statements(&w.t).await == vec!["Acme owner is lea.".to_owned()]
        })
        .await;
        assert_eq!(w.gate.held(), 1, "the upload's extraction still waits");
        w.gate.release();
    };
    tokio::join!(drain, driver);
    no_trouble(&w).await;
    assert_eq!(
        statements(&w.t).await,
        vec!["Acme owner is lea.", "Acme terms is net30."]
    );

    // On the lane (with_model_phase_in_flight(1)), as before: the save waits for the upload.
    let w = world(1).await;
    w.gate.close();
    upload(&w, &["SLOW. Acme terms is net30."]).await;
    let worker = Worker::new(w.e.rt.clone());
    let drain = worker.run_until_idle(ts());
    let driver = async {
        until("the upload's extraction waits", || async {
            w.gate.held() == 1
        })
        .await;
        save(&w, "Acme owner is lea.").await;
        for _ in 0..2_000 {
            tokio::task::yield_now().await;
        }
        assert!(statements(&w.t).await.is_empty(), "the lane is held");
        assert_eq!(w.gate.extractions(), 1);
        w.gate.release();
    };
    tokio::join!(drain, driver);
    no_trouble(&w).await;
    assert_eq!(
        statements(&w.t).await,
        vec!["Acme owner is lea.", "Acme terms is net30."]
    );
}

#[tokio::test]
async fn a_source_erased_while_its_extraction_is_planned_gets_no_claim() {
    let w = world(2).await;
    w.gate.close();
    let kept = w.t.source("SLOW. Acme terms is net30.", None).await;
    let gone = w.t.source("Acme secret is pelican.", None).await;
    ingest(&w, vec![kept, gone]).await;

    let worker = Worker::new(w.e.rt.clone());
    let drain = worker.run_until_idle(ts());
    let driver = async {
        until("the extraction waits", || async { w.gate.held() == 1 }).await;
        assert!(w.gate.prompts()[0].contains("pelican"), "one window");
        w.t.rt
            .erase_source(&w.t.admin_ctx(), gone, ts())
            .await
            .unwrap();
        w.gate.release();
    };
    tokio::join!(drain, driver);
    no_trouble(&w).await;

    assert_eq!(statements(&w.t).await, vec!["Acme terms is net30."]);
    // The stale plan was made again without the erased source: its text was not sent again.
    let prompts = w.gate.prompts();
    assert_eq!(prompts.len(), 2);
    assert!(!prompts[1].contains("pelican"));
}

#[tokio::test]
async fn a_stale_extraction_plan_is_made_again_and_writes_what_the_lane_would() {
    // On the lane: the source was relabelled before its extraction.
    let lane = world(1).await;
    let s = lane.t.source("SLOW. Acme terms is net30.", None).await;
    relabel(&lane.t, s, ko_graph::LABEL_CONFIDENTIAL).await;
    ingest(&lane, vec![s]).await;
    Worker::new(lane.e.rt.clone()).run_until_idle(ts()).await;
    no_trouble(&lane).await;
    let expected = written(&lane.t).await;
    assert!(expected[0].contains("confidential true"), "{expected:?}");

    // Beside the lane: relabelled while the model answers; the plan is stale and made again.
    let w = world(2).await;
    w.gate.close();
    let s = w.t.source("SLOW. Acme terms is net30.", None).await;
    ingest(&w, vec![s]).await;
    let worker = Worker::new(w.e.rt.clone());
    let drain = worker.run_until_idle(ts());
    let driver = async {
        until("the extraction waits", || async { w.gate.held() == 1 }).await;
        relabel(&w.t, s, ko_graph::LABEL_CONFIDENTIAL).await;
        w.gate.release();
    };
    tokio::join!(drain, driver);
    no_trouble(&w).await;
    assert_eq!(w.gate.extractions(), 2, "planned again");
    assert_eq!(written(&w.t).await, expected);
}

#[tokio::test]
async fn extraction_beside_the_lane_writes_what_the_lane_writes() {
    let mut results = Vec::new();
    for cap in [0usize, 1, 2, 4] {
        let w = world(cap).await;
        save(&w, "Acme terms is net30.").await;
        Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
        upload(
            &w,
            &[
                "Acme terms is net60. Acme region is apac.",
                "Acme region is emea. Acme owner is lea.",
                "Acme terms is net90.",
            ],
        )
        .await;
        save(&w, "Acme owner is max.").await;
        save(&w, "Acme terms is net45.").await;
        Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
        no_trouble(&w).await;
        let got = written(&w.t).await;
        assert_eq!(w.t.claims().await.len(), 8, "cap {cap}: {got:?}");
        assert!(got.iter().any(|l| l.starts_with("conflict")), "cap {cap}");
        results.push((cap, got));
    }
    for (cap, got) in &results[1..] {
        assert_eq!(got, &results[0].1, "cap {cap}");
    }
}
