#![allow(clippy::unwrap_used)]
//! Spec 0168 (ADR 0018): a pack refresh whose time has come is the next job of its tenant, not
//! the last of a backlog. Time is the `now` the worker is given and every step is one call of
//! `run_once`; nothing sleeps and the model is a mock.
mod common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_kernel::*;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, ProviderInfo, Purpose,
    Usage,
};
use ko_worker::{Job, JobQueue, JobRetry, MemoryQueue, Worker};
use serde_json::json;

const SECRET: &str = "ZEBRA-4711";
const DELAY: i64 = 30;

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Summaries echo the prompt (so a pack holds exactly what the model was shown); every other
/// purpose goes to the env's mock. Counts calls by purpose.
struct Model {
    inner: Arc<MockChat>,
    name: String,
    prompts: Mutex<Vec<String>>,
    by_purpose: Mutex<BTreeMap<String, usize>>,
    /// Extraction answers from the sources it is shown (a source "Fact K: ..." gives one claim
    /// of Acme) instead of the env's script: for jobs that run together.
    facts: bool,
}

impl Model {
    fn new(inner: Arc<MockChat>, facts: bool) -> Arc<Self> {
        Arc::new(Self {
            inner,
            name: format!("first-{}", NEXT.fetch_add(1, Ordering::SeqCst)),
            prompts: Mutex::default(),
            by_purpose: Mutex::default(),
            facts,
        })
    }

    fn calls(&self, purpose: Purpose) -> usize {
        self.by_purpose
            .lock()
            .unwrap()
            .get(&format!("{purpose:?}"))
            .copied()
            .unwrap_or(0)
    }
}

#[async_trait]
impl ChatModel for Model {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: self.name.clone(),
            model: "first".to_owned(),
            self_hosted: true,
            covered_by_agreement: true,
        }
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        *self
            .by_purpose
            .lock()
            .unwrap()
            .entry(format!("{:?}", request.purpose))
            .or_insert(0) += 1;
        if self.facts && request.purpose == Purpose::Extraction {
            let prompt: String = request
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let claims: Vec<serde_json::Value> = quoted_sources(&prompt)
                .iter()
                .filter_map(|(n, t)| {
                    let k = t
                        .strip_prefix("Fact ")?
                        .split(':')
                        .next()?
                        .trim()
                        .to_owned();
                    Some(acme_claim(
                        &format!("attr_{k}"),
                        &format!("value_{k}"),
                        &format!("Acme attr_{k} is value_{k}."),
                        *n,
                    ))
                })
                .collect();
            return Ok(ChatResponse {
                text: String::new(),
                json: Some(extraction(claims)),
                usage: Usage {
                    input_tokens: INPUT,
                    output_tokens: OUTPUT,
                },
                model: "first".into(),
            });
        }
        if request.purpose != Purpose::Summary {
            return self.inner.chat(request).await;
        }
        let _ = self.inner.chat(request.clone()).await;
        let prompt = request.messages[0].content.clone();
        self.prompts.lock().unwrap().push(prompt.clone());
        Ok(ChatResponse {
            text: String::new(),
            json: Some(json!({ "summary": format!("Summary: {prompt}") })),
            usage: Usage {
                input_tokens: INPUT,
                output_tokens: OUTPUT,
            },
            model: "first".into(),
        })
    }
}

fn no_waiting() -> JobRetry {
    JobRetry {
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        ..JobRetry::default()
    }
}

fn at(seconds: i64) -> DateTime<Utc> {
    ts() + chrono::Duration::seconds(seconds)
}

struct World {
    e: Env,
    t: T,
    model: Arc<Model>,
    counting: Arc<CountingStore>,
    worker: Worker,
}

async fn world(max_coalesced: usize, facts: bool) -> World {
    let mut e = env();
    let model = Model::new(e.chat.clone(), facts);
    e.models = ModelSet::offline(model.clone());
    let counting = CountingStore::new(e.store.clone());
    e.rt = e
        .runtime_over(counting.clone(), Setup::default())
        .with_job_retry(no_waiting())
        .with_pack_refresh_delay(Duration::from_secs(DELAY as u64));
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone()).with_max_coalesced(max_coalesced);
    World {
        e,
        t,
        model,
        counting,
        worker,
    }
}

impl World {
    /// A source of one claim about Acme and the `Ingest` job for it, queued (not run).
    async fn queue_save(&self, k: usize, statement: &str) -> SourceId {
        let src = self.t.source(statement, None).await;
        if !self.model.facts {
            self.script(k, statement);
        }
        self.queue(src).await;
        src
    }

    fn script(&self, k: usize, statement: &str) {
        self.e.script_ok(extraction(vec![acme_claim(
            &format!("attr_{k}"),
            statement,
            statement,
            1,
        )]));
    }

    async fn queue(&self, src: SourceId) {
        self.e
            .queue
            .enqueue(Job::Ingest {
                tenant: self.t.id(),
                sources: vec![src],
                cause: Cause::Human,
            })
            .await
            .unwrap();
    }

    fn pack_commits(&self) -> usize {
        self.counting
            .commits()
            .iter()
            .filter(|(_, m)| m.contains("packs"))
            .count()
    }

    /// One `run_once` at `now`: the kinds of the jobs it finished, oldest first (none when it
    /// found nothing to run).
    async fn step(&self, now: DateTime<Utc>) -> Vec<&'static str> {
        let before: Vec<(u64, &'static str)> = self
            .e
            .queue
            .unfinished()
            .await
            .iter()
            .map(|q| (q.id, q.job.kind()))
            .collect();
        self.worker.run_once(now).await;
        let after: Vec<u64> = self
            .e
            .queue
            .unfinished()
            .await
            .iter()
            .map(|q| q.id)
            .collect();
        before
            .into_iter()
            .filter(|(id, _)| !after.contains(id))
            .map(|(_, k)| k)
            .collect()
    }

    async fn most_cited(&self) -> usize {
        self.t
            .all::<Pack>()
            .await
            .iter()
            .map(|p| p.value.citations.len())
            .max()
            .unwrap_or(0)
    }

    async fn dead_is_empty(&self) {
        assert!(
            self.e.queue.dead().await.is_empty(),
            "{:?}",
            self.e.queue.dead().await
        );
    }
}

// ---- the worker -------------------------------------------------------------------------------

#[tokio::test]
async fn a_backlog_longer_than_the_delay_does_not_hold_the_packs_back() {
    const SAVES: usize = 90;
    let w = world(1, false).await;
    for k in 0..SAVES {
        w.queue_save(k, &format!("Acme attr_{k} is value_{k}"))
            .await;
    }
    // One save a step, a second a step. The first save's refresh is due at second 30.
    let mut refreshes: Vec<i64> = Vec::new();
    let mut steps = 0i64;
    let mut cited_at_first = 0;
    let mut left_at_first = 0;
    loop {
        let ran = w.step(at(steps)).await;
        if ran.is_empty() {
            break;
        }
        if ran.contains(&"pack_refresh") {
            if refreshes.is_empty() {
                cited_at_first = w.most_cited().await;
                left_at_first = w.e.queue.pending().await;
            }
            refreshes.push(steps);
        }
        steps += 1;
    }
    w.dead_is_empty().await;
    let total = steps;
    println!(
        "{SAVES} saves, {total} steps, refreshes at {refreshes:?}: {} of {total} steps ({:.1} percent of the lane)",
        refreshes.len(),
        100.0 * refreshes.len() as f64 / total as f64
    );

    // Fresh within the delay plus one run, not after the backlog: the first refresh ran in
    // the step at second 30, with the 60 other saves still queued, and covered the 30 saves
    // made so far.
    assert_eq!(refreshes.first().copied(), Some(DELAY));
    assert_eq!(cited_at_first, DELAY as usize);
    assert!(left_at_first >= SAVES - DELAY as usize, "{left_at_first}");
    // At most one refresh a delay period, and so a small share of the lane.
    for pair in refreshes.windows(2) {
        assert!(pair[1] - pair[0] >= DELAY, "{refreshes:?}");
    }
    assert!(
        refreshes.len() as i64 * DELAY <= total + DELAY,
        "{refreshes:?}"
    );
    assert_eq!(refreshes.len(), 3, "{refreshes:?}");
    // Ingest finished, every claim is stored, the last saves are covered by the last refresh,
    // and nothing is left in the queue.
    assert_eq!(w.t.claims().await.len(), SAVES);
    assert_eq!(w.e.queue.unfinished().await.len(), 0);
    assert_eq!(w.most_cited().await, 40, "packs cite at most 40 claims");
    assert_eq!(
        w.pack_commits(),
        2,
        "the third refresh found nothing to change"
    );
}

#[tokio::test]
async fn a_refresh_taken_out_of_order_does_not_break_the_ingest_groups() {
    let w = world(3, true).await;
    for k in 0..9 {
        w.queue_save(k, &format!("Fact {k}: Acme attr_{k} is value_{k}."))
            .await;
    }
    // The first group is three saves; it leaves a refresh due at second 30.
    assert_eq!(w.step(at(0)).await, vec!["ingest"; 3]);
    assert_eq!(w.e.queue.pending().await, 7);
    // At its time the refresh goes before the six saves still waiting.
    assert_eq!(w.step(at(30)).await, vec!["pack_refresh"]);
    assert_eq!(w.most_cited().await, 3);
    // And they are still ingested together, three at a time.
    assert_eq!(w.step(at(30)).await, vec!["ingest"; 3]);
    assert_eq!(w.step(at(30)).await, vec!["ingest"; 3]);
    assert_eq!(
        w.model.calls(Purpose::Extraction),
        3,
        "one extraction a group"
    );
    assert_eq!(w.t.claims().await.len(), 9);
    // The groups made after it left one refresh for the rest.
    assert_eq!(w.step(at(60)).await, vec!["pack_refresh"]);
    assert_eq!(w.most_cited().await, 9);
    w.dead_is_empty().await;
}

// ---- erasure ----------------------------------------------------------------------------------

/// A save of the secret, and its packs built (they hold the text).
async fn secret_world() -> (World, SourceId) {
    let w = world(1, false).await;
    let statement = format!("Acme pays net 30 {SECRET}");
    let src = w.queue_save(0, &statement).await;
    assert_eq!(w.step(at(0)).await, vec!["ingest"]);
    assert_eq!(w.step(at(DELAY)).await, vec!["pack_refresh"]);
    assert!(
        w.model
            .prompts
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains(SECRET)),
        "the packs were built from the text"
    );
    (w, src)
}

async fn assert_no_pack_has_the_secret(w: &World, since: usize) {
    let packs = w.t.all::<Pack>().await;
    assert!(!packs.is_empty());
    for p in &packs {
        let json = serde_json::to_string(&p.value).unwrap();
        assert!(!json.contains(SECRET), "{json}");
    }
    for p in &w.model.prompts.lock().unwrap()[since..] {
        assert!(!p.contains(SECRET), "{p}");
    }
}

#[tokio::test]
async fn a_refresh_queued_before_an_erasure_goes_first_and_builds_nothing_from_the_erased_text() {
    let (w, src) = secret_world().await;
    let known = w.model.prompts.lock().unwrap().len();
    // A refresh is waiting (due at 70) behind two older saves, then the erasure queues its
    // settle behind them both.
    w.queue_save(1, "Acme renews in May").await;
    w.queue_save(2, "Acme has 40 staff").await;
    w.queue_save(3, "Acme sells widgets").await;
    assert_eq!(w.step(at(40)).await, vec!["ingest"]);
    w.t.rt
        .erase_source(&w.t.admin_ctx(), src, at(41))
        .await
        .unwrap();
    let mut order = Vec::new();
    for _ in 0..8 {
        order.extend(w.step(at(70)).await);
    }
    w.dead_is_empty().await;
    println!("order: {order:?}");
    // The refresh went before the saves and before the settle; the purge came after the settle.
    assert_eq!(order[0], "pack_refresh");
    let at_of = |k: &str| order.iter().position(|o| *o == k).unwrap();
    assert!(at_of("settle") > at_of("pack_refresh"));
    assert!(at_of("purge_erased") > at_of("settle"));
    assert_no_pack_has_the_secret(&w, known).await;
    assert_eq!(w.t.claims().await.len(), 4);
}

#[tokio::test]
async fn a_refresh_queued_after_an_erasure_waits_for_the_settle_and_goes_before_the_purge() {
    let (w, src) = secret_world().await;
    let known = w.model.prompts.lock().unwrap().len();
    // Queue: a save, the settle, a save. Running the first save queues the refresh behind them.
    w.queue_save(1, "Acme renews in May").await;
    w.t.rt
        .erase_source(&w.t.admin_ctx(), src, at(39))
        .await
        .unwrap();
    w.queue_save(2, "Acme has 40 staff").await;
    assert_eq!(w.step(at(40)).await, vec!["ingest"]);
    // Everything is due now; the refresh does not pass the settle queued before it.
    let mut order = Vec::new();
    for _ in 0..6 {
        order.extend(w.step(at(70)).await);
    }
    w.dead_is_empty().await;
    println!("order: {order:?}");
    // The refresh does not pass the settle queued before it, and goes before the save behind it
    // and before the purge the settle queued.
    assert_eq!(order, ["settle", "pack_refresh", "ingest", "purge_erased"]);
    assert_no_pack_has_the_secret(&w, known).await;
}

// ---- the memory queue --------------------------------------------------------------------------

fn refresh(tenant: TenantId, due: DateTime<Utc>, generation: u32) -> Job {
    Job::PackRefresh {
        tenant,
        after: CommitId::new("ab"),
        due,
        generation,
    }
}

#[tokio::test]
async fn the_memory_queue_leases_a_due_refresh_before_older_jobs_of_its_tenant_only() {
    let q = MemoryQueue::new();
    let (a, b) = (TenantId::new(), TenantId::new());
    let mut older = Vec::new();
    for _ in 0..5 {
        older.push(q.enqueue(Job::FindGaps { tenant: a }).await.unwrap());
    }
    let b1 = q.enqueue(Job::FindGaps { tenant: b }).await.unwrap();
    let r = q.enqueue(refresh(a, at(30), 0)).await.unwrap();
    let later = q.enqueue(Job::FindGaps { tenant: a }).await.unwrap();

    // Before its time: plain queue order.
    let first = q.next_for_at(&[a, b], at(29)).await.unwrap();
    assert_eq!(first.id, older[0]);
    q.done(first.id).await;
    // At its time it is the next job of its tenant, and nothing else moves.
    assert_eq!(q.next_for_at(&[a, b], at(30)).await.unwrap().id, r);
    for expect in [older[1], older[2], older[3], older[4], b1, later] {
        let job = q.next_for_at(&[a, b], at(30)).await.unwrap();
        assert_eq!(job.id, expect);
    }
    assert!(q.next_for_at(&[a, b], at(30)).await.is_none());
}

#[tokio::test]
async fn the_memory_queue_does_not_pass_another_tenants_first_job_and_serves_only_its_tenants() {
    let q = MemoryQueue::new();
    let (a, b) = (TenantId::new(), TenantId::new());
    let b1 = q.enqueue(Job::FindGaps { tenant: b }).await.unwrap();
    let a1 = q.enqueue(Job::FindGaps { tenant: a }).await.unwrap();
    let r = q.enqueue(refresh(a, at(0), 1)).await.unwrap();
    assert_eq!(q.next_for_at(&[a, b], at(5)).await.unwrap().id, b1);
    assert_eq!(q.next_for_at(&[a, b], at(5)).await.unwrap().id, r);
    assert_eq!(q.next_for_at(&[a, b], at(5)).await.unwrap().id, a1);
    // A process that serves only `b` does not take `a`'s refresh.
    q.enqueue(refresh(a, at(0), 0)).await.unwrap();
    let b2 = q.enqueue(Job::FindGaps { tenant: b }).await.unwrap();
    assert_eq!(q.next_for_at(&[b], at(5)).await.unwrap().id, b2);
    assert!(q.next_for_at(&[b], at(5)).await.is_none());
}

#[tokio::test]
async fn the_memory_queue_never_passes_an_erasure_job_queued_before_the_refresh() {
    let q = MemoryQueue::new();
    let a = TenantId::new();
    let i1 = q.enqueue(Job::FindGaps { tenant: a }).await.unwrap();
    let settle = q
        .enqueue(Job::Settle {
            tenant: a,
            commit: CommitId::new("ab"),
        })
        .await
        .unwrap();
    let i2 = q.enqueue(Job::FindGaps { tenant: a }).await.unwrap();
    let purge = q.enqueue(Job::PurgeErased { tenant: a }).await.unwrap();
    let r = q.enqueue(refresh(a, at(0), 0)).await.unwrap();
    for expect in [i1, settle, i2, purge, r] {
        assert_eq!(q.next_for_at(&[a], at(5)).await.unwrap().id, expect);
    }
    // An erasure job queued after the refresh does not hold it back.
    let c = q.enqueue(Job::FindGaps { tenant: a }).await.unwrap();
    let r2 = q.enqueue(refresh(a, at(0), 0)).await.unwrap();
    let late = q.enqueue(Job::PurgeErased { tenant: a }).await.unwrap();
    for expect in [r2, c, late] {
        assert_eq!(q.next_for_at(&[a], at(5)).await.unwrap().id, expect);
    }
}
