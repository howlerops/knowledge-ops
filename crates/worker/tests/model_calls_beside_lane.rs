#![allow(clippy::unwrap_used)]
//! Spec 0226 (ADR 0020): a correction's conflict checks (`Job::Detect`), each batch of the
//! conflict re-check pass and interview work (the interviewer's next question, the ingest of a
//! finished interview) make their model calls beside the tenant's lane.
//!
//! The model is a function of the request. A request of the held purpose whose text names
//! "SLOW" (for a conflict check: whose new statement does) waits at a gate until the test lets it
//! go. Everything is counted or awaited, never timed.
mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use common::*;
use ko_conflict::recheck::{RecheckPass, RecheckStatus};
use ko_control::Metric;
use ko_kernel::*;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, Purpose, Usage,
};
use ko_store::Ref;
use ko_worker::{Job, JobQueue, RecheckStart, WorkState, Worker};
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

fn prompt_of(req: &ChatRequest) -> String {
    req.messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The statement a conflict check is about (the line after "New statement:").
fn new_statement(req: &ChatRequest) -> String {
    let prompt = prompt_of(req);
    let mut lines = prompt.lines();
    while let Some(line) = lines.next() {
        if line == "New statement:" {
            return lines.next().unwrap_or_default().to_owned();
        }
    }
    String::new()
}

/// Every sentence "Acme <attribute> is <value>." of a quoted source is one claim about Acme.
fn claims_in(req: &ChatRequest) -> Value {
    let mut claims = Vec::new();
    for (n, text) in quoted_sources(&prompt_of(req)) {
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

/// The model behind the gate. `blind`: the judge finds nothing (a check that missed, so a later
/// correction or pass has something to find). A statement with "MUTE" gets no usable answer.
fn model(blind: Arc<AtomicBool>, questions: Arc<AtomicUsize>) -> Arc<MockChat> {
    Arc::new(MockChat::new().with_handler(move |req| match req.purpose {
        Purpose::Extraction => answer(claims_in(req)),
        Purpose::ConflictCheck => {
            if new_statement(req).contains("MUTE") {
                return Err(ModelError::SchemaViolation("scripted: no answer".into()));
            }
            if blind.load(Ordering::SeqCst) {
                return answer(json!({ "results": [] }));
            }
            answer(verdicts(req))
        }
        Purpose::Summary => answer(json!({ "summary": "Summary [1]" })),
        Purpose::Interview => {
            let n = questions.fetch_add(1, Ordering::SeqCst) + 1;
            answer(json!({ "message": format!("Question {n}."), "done": false }))
        }
        other => Err(ModelError::Scripted(format!("unexpected {other:?}"))),
    }))
}

/// The model, with the requests of one purpose that name "SLOW" held while the gate is closed.
struct Gate {
    inner: Arc<MockChat>,
    hold: Mutex<Option<Purpose>>,
    permits: Semaphore,
    /// Requests that met the closed gate.
    held: AtomicUsize,
    /// Every request: (purpose, the text it is about).
    seen: Mutex<Vec<(Purpose, String)>>,
}

impl Gate {
    fn close(&self, purpose: Purpose) {
        *self.hold.lock().unwrap() = Some(purpose);
    }
    fn release(&self) {
        *self.hold.lock().unwrap() = None;
        self.permits.add_permits(10_000);
    }
    fn held(&self) -> usize {
        self.held.load(Ordering::SeqCst)
    }
    /// Requests of `purpose` whose text names `marker`.
    fn asked(&self, purpose: Purpose, marker: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, text)| *p == purpose && text.contains(marker))
            .count()
    }
}

#[async_trait]
impl ChatModel for Gate {
    fn info(&self) -> ko_models::ProviderInfo {
        self.inner.info()
    }
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let about = if request.purpose == Purpose::ConflictCheck {
            new_statement(&request)
        } else {
            prompt_of(&request)
        };
        self.seen
            .lock()
            .unwrap()
            .push((request.purpose, about.clone()));
        let gated = *self.hold.lock().unwrap() == Some(request.purpose);
        if gated && (about.contains("SLOW") || request.purpose == Purpose::Interview) {
            self.held.fetch_add(1, Ordering::SeqCst);
            self.permits.acquire().await.unwrap().forget();
        }
        self.inner.chat(request).await
    }
}

struct World {
    e: Env,
    t: T,
    gate: Arc<Gate>,
    blind: Arc<AtomicBool>,
}

async fn world(cap: usize) -> World {
    let mut e = env();
    let blind = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(Gate {
        inner: model(blind.clone(), Arc::default()),
        hold: Mutex::default(),
        permits: Semaphore::new(0),
        held: AtomicUsize::new(0),
        seen: Mutex::default(),
    });
    e.models = ModelSet::offline(gate.clone());
    e.rt = e.runtime(Setup::default()).with_model_phase_in_flight(cap);
    let t = e.tenant("acme-co").await;
    World { e, t, gate, blind }
}

impl World {
    /// A save: a source and its ingest.
    async fn save(&self, text: &str) -> SourceId {
        let s = self.t.source(text, None).await;
        self.e
            .queue
            .enqueue(Job::Ingest {
                tenant: self.t.id(),
                sources: vec![s],
                cause: Cause::Human,
            })
            .await
            .unwrap();
        s
    }

    /// Saves and works them now, with the judge finding nothing (as a check that missed).
    async fn saved_unchecked(&self, texts: &[&str], now: DateTime<Utc>) -> Vec<SourceId> {
        self.blind.store(true, Ordering::SeqCst);
        let mut sources = Vec::new();
        for text in texts {
            sources.push(self.save(text).await);
            Worker::new(self.e.rt.clone()).run_until_idle(now).await;
        }
        self.blind.store(false, Ordering::SeqCst);
        assert!(self.t.all::<Conflict>().await.is_empty());
        sources
    }

    async fn claim(&self, statement: &str) -> ClaimId {
        self.t
            .claims()
            .await
            .iter()
            .find(|c| c.value.statement == statement)
            .unwrap()
            .value
            .id
    }

    async fn detect(&self, statements: &[&str]) {
        let mut claims = Vec::new();
        for s in statements {
            claims.push(self.claim(s).await);
        }
        self.e
            .queue
            .enqueue(Job::Detect {
                tenant: self.t.id(),
                claims,
            })
            .await
            .unwrap();
    }

    async fn statements(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .t
            .claims()
            .await
            .iter()
            .map(|c| c.value.statement.clone())
            .collect();
        out.sort();
        out
    }

    async fn has(&self, statement: &str) -> bool {
        self.statements().await.iter().any(|s| s == statement)
    }

    /// The tenant's work, without ids: claims with status and labels, conflicts by their sides.
    async fn written(&self) -> Vec<String> {
        let claims = self.t.claims().await;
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
        for c in self.t.all::<Conflict>().await {
            let mut sides: Vec<String> = c.value.claims.iter().map(statement).collect();
            sides.sort();
            out.push(format!("conflict {:?} {sides:?}", c.value.status));
        }
        out.sort();
        out
    }

    async fn no_trouble(&self) {
        assert!(
            self.e.queue.dead().await.is_empty(),
            "{:?}",
            self.e.queue.dead().await
        );
        assert!(self.e.queue.unfinished().await.is_empty());
    }

    async fn conflicts_between(&self) -> Vec<Vec<String>> {
        let claims = self.t.claims().await;
        let mut out = Vec::new();
        for c in self.t.all::<Conflict>().await {
            let mut sides: Vec<String> = c
                .value
                .claims
                .iter()
                .filter_map(|id| claims.iter().find(|r| r.value.id == *id))
                .map(|r| r.value.statement.clone())
                .collect();
            sides.sort();
            out.push(sides);
        }
        out.sort();
        out
    }

    /// Rewrites a claim's statement as another writer would (same id, other text).
    async fn reword(&self, statement: &str, to: &str) {
        let mut rec = self
            .t
            .claims()
            .await
            .into_iter()
            .find(|c| c.value.statement == statement)
            .unwrap();
        rec.value.statement = to.to_owned();
        let mut tx = self
            .t
            .graph()
            .tx(&self.t.sys(), &BranchName::main())
            .await
            .unwrap();
        tx.put(rec).unwrap();
        tx.commit_at(Cause::Human, "edit claim", Vec::new(), ts())
            .await
            .unwrap();
    }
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

/// Lets the other futures of the test run a while.
async fn a_while() {
    for _ in 0..2_000 {
        tokio::task::yield_now().await;
    }
}

// ---- Detect (a correction's checks) ----------------------------------------------------------

#[tokio::test]
async fn a_save_goes_ahead_while_a_corrections_check_waits_for_the_model() {
    for cap in [2usize, 1] {
        let w = world(cap).await;
        w.saved_unchecked(&["Acme terms is net30.", "Acme terms is SLOW60."], ts())
            .await;
        w.gate.close(Purpose::ConflictCheck);
        w.detect(&["Acme terms is SLOW60."]).await;

        let worker = Worker::new(w.e.rt.clone());
        let drain = worker.run_until_idle(ts());
        let driver = async {
            until("the check waits", || async { w.gate.held() == 1 }).await;
            w.save("Acme owner is lea.").await;
            if cap >= 2 {
                // The lane is free while the model is out: the save is extracted and committed.
                until("the save is written", || async {
                    w.has("Acme owner is lea.").await
                })
                .await;
                assert_eq!(w.gate.held(), 1, "the check still waits");
            } else {
                // On the lane, as before: the save waits for the check.
                a_while().await;
                assert!(!w.has("Acme owner is lea.").await, "the lane is held");
            }
            w.gate.release();
        };
        tokio::join!(drain, driver);
        w.no_trouble().await;
        assert!(w.has("Acme owner is lea.").await);
        assert_eq!(
            w.conflicts_between().await,
            vec![vec![
                "Acme terms is SLOW60.".to_owned(),
                "Acme terms is net30.".to_owned()
            ]],
            "cap {cap}"
        );
    }
}

#[tokio::test]
async fn a_claim_erased_while_its_check_is_planned_writes_nothing() {
    let w = world(2).await;
    let sources = w
        .saved_unchecked(&["Acme terms is net30.", "Acme terms is SLOW60."], ts())
        .await;
    let asked = w.gate.asked(Purpose::ConflictCheck, "SLOW60");
    w.gate.close(Purpose::ConflictCheck);
    w.detect(&["Acme terms is SLOW60."]).await;

    let worker = Worker::new(w.e.rt.clone());
    let drain = worker.run_until_idle(ts());
    let driver = async {
        until("the check waits", || async { w.gate.held() == 1 }).await;
        w.t.rt
            .erase_source(&w.t.admin_ctx(), sources[1], ts())
            .await
            .unwrap();
        w.gate.release();
    };
    tokio::join!(drain, driver);
    w.no_trouble().await;

    assert!(w.t.all::<Conflict>().await.is_empty(), "nothing written");
    assert!(
        !w.t.claims()
            .await
            .iter()
            .any(|c| c.value.statement == "Acme terms is SLOW60."
                && c.value.status == ClaimStatus::Active),
        "the claim is erased"
    );
    // The stale plan was not made again for a claim that is gone.
    assert_eq!(w.gate.asked(Purpose::ConflictCheck, "SLOW60"), asked + 1);
}

#[tokio::test]
async fn a_stale_check_plan_is_made_again_and_writes_what_the_lane_would() {
    // On the lane: the other side was reworded before the check.
    let lane = world(1).await;
    lane.saved_unchecked(&["Acme terms is net30.", "Acme terms is SLOW60."], ts())
        .await;
    lane.reword("Acme terms is net30.", "Acme terms is net30 by contract.")
        .await;
    lane.detect(&["Acme terms is SLOW60."]).await;
    Worker::new(lane.e.rt.clone()).run_until_idle(ts()).await;
    lane.no_trouble().await;
    let expected = lane.written().await;
    assert!(
        expected
            .iter()
            .any(|l| l.contains("conflict") && l.contains("by contract")),
        "{expected:?}"
    );

    // Beside the lane: reworded while the model answers; the plan is stale and made again.
    let w = world(2).await;
    w.saved_unchecked(&["Acme terms is net30.", "Acme terms is SLOW60."], ts())
        .await;
    w.gate.close(Purpose::ConflictCheck);
    w.detect(&["Acme terms is SLOW60."]).await;
    let worker = Worker::new(w.e.rt.clone());
    let drain = worker.run_until_idle(ts());
    let driver = async {
        until("the check waits", || async { w.gate.held() == 1 }).await;
        w.reword("Acme terms is net30.", "Acme terms is net30 by contract.")
            .await;
        w.gate.release();
    };
    tokio::join!(drain, driver);
    w.no_trouble().await;
    assert_eq!(
        w.gate.asked(Purpose::ConflictCheck, "SLOW60"),
        lane.gate.asked(Purpose::ConflictCheck, "SLOW60") + 1,
        "planned again: one check more than the lane made"
    );
    assert_eq!(w.written().await, expected);
}

#[tokio::test]
async fn checks_beside_the_lane_write_what_the_lane_writes() {
    let mut results = Vec::new();
    for cap in [0usize, 1, 2, 4] {
        let w = world(cap).await;
        w.saved_unchecked(
            &[
                "Acme terms is net30.",
                "Acme terms is net60.",
                "Acme region is apac.",
                "Acme region is emea.",
            ],
            ts(),
        )
        .await;
        w.detect(&["Acme terms is net60.", "Acme region is emea."])
            .await;
        w.save("Acme terms is net90.").await;
        w.save("Acme owner is lea.").await;
        w.detect(&["Acme region is apac."]).await;
        Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
        w.no_trouble().await;
        let got = w.written().await;
        assert!(
            got.iter().filter(|l| l.starts_with("conflict")).count() >= 2,
            "cap {cap}: {got:?}"
        );
        results.push((cap, got));
    }
    for (cap, got) in &results[1..] {
        assert_eq!(got, &results[0].1, "cap {cap}");
    }
}

// ---- The re-check pass -----------------------------------------------------------------------

/// When the statements are saved: `ts()`. When a pass starts: an hour later.
fn pass_at() -> DateTime<Utc> {
    ts() + Duration::hours(1)
}

async fn start_pass(w: &World) -> RecheckPass {
    match w
        .t
        .rt
        .start_recheck(&w.t.admin_ctx(), None, false, pass_at())
        .await
        .unwrap()
    {
        RecheckStart::Started(p) => p,
        other => panic!("{other:?}"),
    }
}

async fn pass_of(w: &World) -> RecheckPass {
    w.t.rt
        .recheck_status(&w.t.admin_ctx())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn a_save_goes_ahead_while_a_recheck_batch_waits_for_the_model() {
    let w = world(2).await;
    w.saved_unchecked(&["Acme terms is net30.", "Acme terms is SLOW60."], ts())
        .await;
    start_pass(&w).await;
    w.gate.close(Purpose::ConflictCheck);

    let later = pass_at() + Duration::minutes(1);
    let worker = Worker::new(w.e.rt.clone());
    let drain = worker.run_until_idle(later);
    let driver = async {
        until("the batch's check waits", || async { w.gate.held() == 1 }).await;
        w.save("Acme owner is lea.").await;
        until("the save is written", || async {
            w.has("Acme owner is lea.").await
        })
        .await;
        assert_eq!(w.gate.held(), 1, "the batch still waits");
        w.gate.release();
    };
    tokio::join!(drain, driver);
    w.no_trouble().await;

    let pass = pass_of(&w).await;
    assert_eq!(pass.status, RecheckStatus::Done);
    assert_eq!((pass.checked, pass.total), (2, 2));
    assert_eq!(pass.contradictions, 1);
    assert_eq!(pass.model_calls, 1);
    assert_eq!(
        w.conflicts_between().await,
        vec![vec![
            "Acme terms is SLOW60.".to_owned(),
            "Acme terms is net30.".to_owned()
        ]]
    );
}

#[tokio::test]
async fn a_recheck_beside_the_lane_finds_and_counts_what_the_lane_does() {
    let mut results = Vec::new();
    for cap in [0usize, 1, 2, 4] {
        let w = world(cap).await;
        // Eleven statements: a batch of 8, then 3. One gets no usable answer.
        w.saved_unchecked(
            &[
                "Acme terms is net30.",
                "Acme terms is net60.",
                "Acme region is apac.",
                "Acme region is emea.",
                "Acme owner is lea.",
                "Acme owner is max.",
                "Acme size is big.",
                "Acme size is MUTE.",
                "Acme tier is gold.",
                "Acme tier is silver.",
                "Acme city is oslo.",
            ],
            ts(),
        )
        .await;
        start_pass(&w).await;
        Worker::new(w.e.rt.clone())
            .run_until_idle(pass_at() + Duration::minutes(1))
            .await;
        w.no_trouble().await;
        let pass = pass_of(&w).await;
        assert_eq!(pass.status, RecheckStatus::Done, "cap {cap}");
        // Five pairs; the one whose later side gets no usable answer is not found.
        assert_eq!(pass.contradictions, 4, "cap {cap}");
        assert_eq!(pass.unchecked, 1, "cap {cap}");
        let counted = (
            pass.status,
            pass.total,
            pass.checked,
            pass.model_calls,
            pass.contradictions,
            pass.conflicts_opened,
            pass.unchecked,
            pass.hold.is_some(),
            pass.cursor.is_some(),
        );
        results.push((cap, counted, w.written().await));
    }
    for (cap, counted, got) in &results[1..] {
        assert_eq!(counted, &results[0].1, "cap {cap}");
        assert_eq!(got, &results[0].2, "cap {cap}");
    }
}

// ---- Interview work --------------------------------------------------------------------------

struct Interviewing {
    ctx: TenantCtx,
    id: InterviewId,
    person: PersonId,
}

async fn interviewing(w: &World) -> Interviewing {
    let person = w.t.add_person("Ann", &["member"]).await;
    let ctx = w.t.rt_ctx(person);
    let id =
        w.t.rt
            .sessions
            .self_start(&ctx, "Payment terms", InterviewMode::Text, "en", ts())
            .await
            .unwrap()
            .value
            .id;
    w.t.rt.sessions.start(&ctx, id, false, ts()).await.unwrap();
    Interviewing { ctx, id, person }
}

impl Interviewing {
    async fn reply(&self, w: &World, text: &str) {
        w.t.rt
            .queue_interview_reply(&self.ctx, self.id, text, "en", false, ts())
            .await
            .unwrap();
    }

    async fn finish(&self, w: &World) {
        w.t.rt
            .queue_interview_complete(&self.ctx, self.id, ts())
            .await
            .unwrap();
    }

    async fn state(&self, w: &World) -> WorkState {
        w.t.rt
            .interview_work(&self.ctx, self.id)
            .await
            .unwrap()
            .state
    }

    async fn speakers(&self, w: &World) -> Vec<String> {
        let view = w.t.graph().view(&w.t.sys(), &Ref::main()).await.unwrap();
        let node = view.node(self.id.into()).await.unwrap().unwrap();
        node.props["transcript"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["speaker"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// Commits that marked sources ingested.
async fn marker_commits(w: &World) -> usize {
    w.t.store()
        .log(&w.t.sys(), &Ref::main(), 1_000)
        .await
        .unwrap()
        .iter()
        .filter(|c| c.meta.message == "mark sources ingested")
        .count()
}

#[tokio::test]
async fn a_save_goes_ahead_while_the_interviewer_waits_for_the_model() {
    for cap in [2usize, 1] {
        let w = world(cap).await;
        let iv = interviewing(&w).await;
        w.gate.close(Purpose::Interview);
        iv.reply(&w, "We pay on net 30.").await;

        let worker = Worker::new(w.e.rt.clone());
        let drain = worker.run_until_idle(ts());
        let driver = async {
            until("the interviewer waits", || async { w.gate.held() == 1 }).await;
            w.save("Acme owner is lea.").await;
            if cap >= 2 {
                until("the save is written", || async {
                    w.has("Acme owner is lea.").await
                })
                .await;
                assert_eq!(w.gate.held(), 1, "the interviewer still waits");
                assert_eq!(iv.state(&w).await, WorkState::Running);
            } else {
                a_while().await;
                assert!(!w.has("Acme owner is lea.").await, "the lane is held");
            }
            w.gate.release();
        };
        tokio::join!(drain, driver);
        w.no_trouble().await;
        assert_eq!(iv.state(&w).await, WorkState::Done);
        assert_eq!(
            iv.speakers(&w).await,
            ["interviewer", "interviewee", "interviewer"],
            "cap {cap}"
        );
        assert!(w.has("Acme owner is lea.").await);
    }
}

#[tokio::test]
async fn a_save_goes_ahead_while_a_finished_interviews_extraction_waits() {
    for cap in [2usize, 1] {
        let w = world(cap).await;
        let iv = interviewing(&w).await;
        iv.reply(&w, "SLOW. Acme terms is net30.").await;
        iv.finish(&w).await;
        w.gate.close(Purpose::Extraction);

        let worker = Worker::new(w.e.rt.clone());
        let drain = worker.run_until_idle(ts());
        let driver = async {
            until("the interview's extraction waits", || async {
                w.gate.held() == 1
            })
            .await;
            w.save("Acme owner is lea.").await;
            if cap >= 2 {
                until("the save is written", || async {
                    w.has("Acme owner is lea.").await
                })
                .await;
                assert_eq!(w.gate.held(), 1, "the extraction still waits");
                // Not done before the knowledge is in (ADR 0013).
                assert_ne!(iv.state(&w).await, WorkState::Done);
            } else {
                a_while().await;
                assert!(!w.has("Acme owner is lea.").await, "the lane is held");
            }
            w.gate.release();
        };
        tokio::join!(drain, driver);
        w.no_trouble().await;
        assert_eq!(iv.state(&w).await, WorkState::Done);
        assert_eq!(
            w.statements().await,
            vec!["Acme owner is lea.", "Acme terms is net30."],
            "cap {cap}"
        );
    }
}

#[tokio::test]
async fn a_finished_interview_writes_what_the_lane_writes_once() {
    let mut results = Vec::new();
    for cap in [0usize, 1, 2, 4] {
        let w = world(cap).await;
        w.save("Acme terms is net30.").await;
        Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
        let iv = interviewing(&w).await;
        iv.reply(&w, "Acme terms is net60.").await;
        iv.reply(&w, "Acme region is emea.").await;
        iv.finish(&w).await;
        // The same work queued again (a retry, a lost acknowledgement).
        w.e.queue
            .enqueue(Job::InterviewWork {
                tenant: w.t.id(),
                interview: iv.id,
                person: iv.person,
            })
            .await
            .unwrap();
        Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
        w.no_trouble().await;
        assert_eq!(iv.state(&w).await, WorkState::Done, "cap {cap}");

        // Each reply was extracted once and marked once.
        assert_eq!(w.gate.asked(Purpose::Extraction, "net60"), 1, "cap {cap}");
        assert_eq!(w.gate.asked(Purpose::Extraction, "emea"), 1, "cap {cap}");
        assert_eq!(
            marker_commits(&w).await,
            2,
            "the save's and the interview's"
        );
        let totals = w.e.totals(w.t.id()).await;
        let metered = (
            totals[&Metric::InterviewTurns],
            totals[&Metric::SourcesIngested],
        );
        assert_eq!(metered, (2, 3), "cap {cap}");

        // Doing it all again changes nothing.
        w.e.queue
            .enqueue(Job::InterviewWork {
                tenant: w.t.id(),
                interview: iv.id,
                person: iv.person,
            })
            .await
            .unwrap();
        Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
        assert_eq!(w.gate.asked(Purpose::Extraction, "net60"), 1);
        assert_eq!(marker_commits(&w).await, 2);

        let got = w.written().await;
        assert!(got.iter().any(|l| l.starts_with("conflict")), "cap {cap}");
        results.push((cap, got, iv.speakers(&w).await));
    }
    for (cap, got, speakers) in &results[1..] {
        assert_eq!(got, &results[0].1, "cap {cap}");
        assert_eq!(speakers, &results[0].2, "cap {cap}");
    }
}
