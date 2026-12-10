#![allow(clippy::unwrap_used)]
//! Spec 0164 (ADR 0018): a save's job leaves the packs to one refresh job per tenant that runs
//! a delay later. Time is the `now` the worker is given; nothing sleeps, and the model is one
//! the test controls (it echoes what it was asked, can be switched off, and can be held shut).
mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
use ko_store::Ref;
use ko_worker::{Enqueued, Job, JobQueue, JobRetry, QueuedJob, Worker, uses_read_scope};
use serde_json::json;
use tokio::sync::Semaphore;

const SECRET: &str = "ZEBRA-4711";
const DELAY: u64 = 30;

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// The summary model of these tests: it answers "Summary: " and the whole prompt, so a pack's
/// summary holds exactly what the model was shown; it fails while `down`; it waits for a permit
/// while `held`. Every other purpose goes to the env's mock.
struct Summaries {
    inner: Arc<MockChat>,
    /// A name of its own: the model limiter is shared by name, and tests run side by side.
    name: String,
    down: AtomicBool,
    held: AtomicBool,
    permits: Semaphore,
    calls: AtomicUsize,
    in_flight: AtomicUsize,
    prompts: Mutex<Vec<String>>,
    /// A summary prompt that starts with this is refused (the one pack the model never gives).
    refuse: Mutex<Option<String>>,
    refused: AtomicUsize,
}

impl Summaries {
    fn new(inner: Arc<MockChat>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            name: format!("packs-{}", NEXT.fetch_add(1, Ordering::SeqCst)),
            down: AtomicBool::new(false),
            held: AtomicBool::new(false),
            permits: Semaphore::new(0),
            calls: AtomicUsize::new(0),
            in_flight: AtomicUsize::new(0),
            prompts: Mutex::default(),
            refuse: Mutex::default(),
            refused: AtomicUsize::new(0),
        })
    }

    /// From now on the model gives no summary for prompts that start with `prefix`.
    fn refuse_prompts_starting(&self, prefix: &str) {
        *self.refuse.lock().unwrap() = Some(prefix.to_owned());
    }

    fn refused(&self) -> usize {
        self.refused.load(Ordering::SeqCst)
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn set_down(&self, down: bool) {
        self.down.store(down, Ordering::SeqCst);
    }

    fn hold(&self) {
        self.held.store(true, Ordering::SeqCst);
    }

    fn release(&self) {
        self.held.store(false, Ordering::SeqCst);
        self.permits.add_permits(1_000);
    }

    fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }

    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

#[async_trait]
impl ChatModel for Summaries {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: self.name.clone(),
            model: "packs".to_owned(),
            self_hosted: true,
            covered_by_agreement: true,
        }
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        if request.purpose != Purpose::Summary {
            return self.inner.chat(request).await;
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        // Recorded for the mock's own log too, so `e.chat.requests()` shows every call.
        let _ = self.inner.chat(request.clone()).await;
        let prompt = request.messages[0].content.clone();
        self.prompts.lock().unwrap().push(prompt.clone());
        let refuse = self.refuse.lock().unwrap().clone();
        if refuse.is_some_and(|p| prompt.starts_with(&p)) {
            self.refused.fetch_add(1, Ordering::SeqCst);
            return Err(ModelError::Scripted("this pack is refused".into()));
        }
        if self.held.load(Ordering::SeqCst) {
            self.in_flight.fetch_add(1, Ordering::SeqCst);
            self.permits.acquire().await.unwrap().forget();
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
        }
        if self.down.load(Ordering::SeqCst) {
            return Err(ModelError::Scripted("summary model is down".into()));
        }
        Ok(ChatResponse {
            text: String::new(),
            json: Some(json!({ "summary": format!("Summary: {prompt}") })),
            usage: Usage {
                input_tokens: INPUT,
                output_tokens: OUTPUT,
            },
            model: "packs".into(),
        })
    }
}

fn no_waiting() -> JobRetry {
    JobRetry {
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        ..JobRetry::default()
    }
}

async fn until(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..100_000 {
        if cond() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("never happened: {what}");
}

struct World {
    e: Env,
    t: T,
    model: Arc<Summaries>,
    worker: Worker,
    /// The head of `main` just before each save's ingest job ran, oldest first.
    befores: Mutex<Vec<CommitId>>,
}

/// An env whose summaries come from [`Summaries`], a tenant, and a worker. `delay` 0 is the
/// inline path.
async fn world(delay: u64) -> World {
    let mut e = env();
    let model = Summaries::new(e.chat.clone());
    e.models = ModelSet::offline(model.clone());
    e.rt = e
        .runtime(Setup::default())
        .with_job_retry(no_waiting())
        .with_pack_refresh_delay(Duration::from_secs(delay));
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone());
    World {
        e,
        t,
        model,
        worker,
        befores: Mutex::default(),
    }
}

fn at(seconds: i64) -> DateTime<Utc> {
    ts() + chrono::Duration::seconds(seconds)
}

impl World {
    /// One save: a source, one claim about Acme, an `Ingest` job, run at `now`.
    async fn save(&self, predicate: &str, statement: &str, now: DateTime<Utc>) -> SourceId {
        let src = self.t.source(statement, None).await;
        self.e.script_ok(extraction(vec![acme_claim(
            predicate, statement, statement, 1,
        )]));
        self.e
            .queue
            .enqueue(Job::Ingest {
                tenant: self.t.id(),
                sources: vec![src],
                cause: Cause::Human,
            })
            .await
            .unwrap();
        let head = self.head().await;
        self.befores.lock().unwrap().push(head);
        self.worker.run_until_idle(now).await;
        src
    }

    /// The head before the `n`th save's ingest (from 0).
    fn before(&self, n: usize) -> CommitId {
        self.befores.lock().unwrap()[n].clone()
    }

    async fn head(&self) -> CommitId {
        self.t
            .store()
            .resolve(&self.t.sys(), &Ref::main())
            .await
            .unwrap()
    }

    async fn refresh_jobs(&self) -> Vec<QueuedJob> {
        self.e
            .queue
            .unfinished()
            .await
            .into_iter()
            .filter(|q| matches!(q.job, Job::PackRefresh { .. }))
            .collect()
    }

    /// The packs as text: what each summary says (it holds the whole prompt) and the statements
    /// each cites, sorted. No ids, so two worlds can be compared.
    async fn packs(&self) -> Vec<String> {
        let mut out = Vec::new();
        for p in self.t.all::<Pack>().await {
            let mut cited = Vec::new();
            for id in &p.value.citations {
                let claim = self
                    .t
                    .claims()
                    .await
                    .into_iter()
                    .find(|c| c.value.id == *id)
                    .unwrap();
                cited.push(claim.value.statement);
            }
            cited.sort();
            out.push(format!("{} || {:?}", p.value.summary, cited));
        }
        out.sort();
        out
    }

    async fn dead_is_empty(&self) {
        assert!(
            self.e.queue.dead().await.is_empty(),
            "{:?}",
            self.e.queue.dead().await
        );
    }
}

#[tokio::test]
async fn the_refresh_is_a_job_kind_with_a_time_and_off_the_read_scope() {
    let job = Job::PackRefresh {
        tenant: TenantId::new(),
        after: CommitId::new("ab"),
        due: ts(),
        generation: 0,
    };
    assert_eq!(job.kind(), "pack_refresh");
    assert_eq!(job.not_before(), Some(ts()));
    assert!(job.is_held_at(at(-1)));
    assert!(!job.is_held_at(ts()));
    // It reads the head again when a commit loses a race and writes one commit at the end:
    // nothing repeats, and a read scope would hold it to the head it first saw.
    assert!(!uses_read_scope(&job));
}

#[tokio::test]
async fn a_save_stores_its_claims_builds_no_pack_and_leaves_one_refresh_due_after_the_delay() {
    let w = world(DELAY).await;
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    let before = w.before(0);
    w.dead_is_empty().await;

    assert_eq!(w.t.claims().await.len(), 1, "the claim is stored at once");
    assert!(w.t.all::<Pack>().await.is_empty());
    assert_eq!(w.model.calls(), 0, "no summary was asked for");
    let jobs = w.refresh_jobs().await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0].job,
        Job::PackRefresh {
            tenant: w.t.id(),
            after: before,
            due: at(DELAY as i64),
            generation: 0,
        }
    );
    assert_eq!(w.e.queue.pending().await, 1);

    // Before its time the job is not run, however often the worker looks.
    assert_eq!(w.worker.run_until_idle(at(0)).await, 0);
    assert_eq!(w.worker.run_until_idle(at(DELAY as i64 - 1)).await, 0);
    assert_eq!(w.model.calls(), 0);
    assert_eq!(w.e.queue.pending().await, 1);

    // At its time it runs, builds the packs, and is gone.
    assert_eq!(w.worker.run_until_idle(at(DELAY as i64)).await, 1);
    w.dead_is_empty().await;
    assert!(w.refresh_jobs().await.is_empty());
    assert_eq!(w.e.queue.pending().await, 0);
    let packs = w.t.all::<Pack>().await;
    assert!(!packs.is_empty());
    assert!(packs.iter().all(|p| p.value.citations.len() == 1));
    assert_eq!(w.model.calls(), packs.len());
    // Nothing is stale any more: a second look at the same time does nothing.
    assert_eq!(w.worker.run_until_idle(at(DELAY as i64)).await, 0);
}

#[tokio::test]
async fn a_delayed_refresh_builds_the_packs_the_inline_path_builds() {
    let inline = world(0).await;
    let delayed = world(DELAY).await;
    for (i, (predicate, statement)) in [
        ("payment_terms", "Acme pays net 30"),
        ("renewal", "Acme renews in May"),
        ("region", "Acme is in the north"),
    ]
    .into_iter()
    .enumerate()
    {
        let now = at(i as i64 * 5);
        inline.save(predicate, statement, now).await;
        delayed.save(predicate, statement, now).await;
    }
    inline.dead_is_empty().await;
    delayed.dead_is_empty().await;
    assert!(delayed.t.all::<Pack>().await.is_empty());
    assert!(!inline.t.all::<Pack>().await.is_empty());

    delayed.worker.run_until_idle(at(DELAY as i64)).await;
    delayed.dead_is_empty().await;
    let (inline_packs, delayed_packs) = (inline.packs().await, delayed.packs().await);
    assert!(!inline_packs.is_empty());
    assert_eq!(inline_packs, delayed_packs);
    // The pack says how old it is, and the delayed one was built later than its claims.
    for p in delayed.t.all::<Pack>().await {
        assert!(p.value.built_at >= at(DELAY as i64 - 1), "{:?}", p.value);
    }
}

#[tokio::test]
async fn three_groups_before_the_due_time_make_one_job_due_from_the_first_and_one_rebuild_per_pack()
{
    let inline = world(0).await;
    let delayed = world(DELAY).await;
    for (i, (predicate, statement)) in [
        ("payment_terms", "Acme pays net 30"),
        ("renewal", "Acme renews in May"),
        ("region", "Acme is in the north"),
    ]
    .into_iter()
    .enumerate()
    {
        let now = at(i as i64 * 7);
        inline.save(predicate, statement, now).await;
        delayed.save(predicate, statement, now).await;
        // One job after each group, with the first group's coverage and time.
        let jobs = delayed.refresh_jobs().await;
        assert_eq!(jobs.len(), 1, "after group {i}");
        assert_eq!(
            jobs[0].job,
            Job::PackRefresh {
                tenant: delayed.t.id(),
                after: delayed.before(0),
                due: at(DELAY as i64),
                generation: 0,
            }
        );
    }
    assert_eq!(delayed.model.calls(), 0);
    let inline_calls = inline.model.calls();

    delayed.worker.run_until_idle(at(DELAY as i64)).await;
    delayed.dead_is_empty().await;
    let packs = delayed.t.all::<Pack>().await;
    // One rebuild per stale pack, whatever number of groups touched it.
    assert_eq!(delayed.model.calls(), packs.len());
    // Before: every one of the three groups rebuilt every one of them.
    assert_eq!(inline_calls, 3 * packs.len());
    assert!(delayed.model.calls() < inline_calls);
    assert_eq!(inline.packs().await, delayed.packs().await);
    // One commit for the refresh (spec 0158).
    let log = delayed
        .t
        .store()
        .log(&delayed.t.sys(), &Ref::main(), 1000)
        .await
        .unwrap();
    assert_eq!(
        log.iter()
            .filter(|c| c.meta.message == "build packs")
            .count(),
        1
    );
}

#[tokio::test]
async fn a_group_that_fails_after_its_first_commits_is_still_covered() {
    let w = world(DELAY).await;
    let src = w.t.source("Acme pays net 30", None).await;
    // The extraction reply is missing: the group fails, three times, and is dead-lettered.
    w.e.queue
        .enqueue(Job::Ingest {
            tenant: w.t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    let before = w.head().await;
    w.worker.run_until_idle(at(0)).await;
    assert_eq!(w.e.queue.dead().await.len(), 1);
    // The refresh was scheduled before the first write, so it covers what a failed attempt
    // committed, which a retry would not start from.
    let jobs = w.refresh_jobs().await;
    assert_eq!(jobs.len(), 1);
    let Job::PackRefresh { after, .. } = &jobs[0].job else {
        unreachable!()
    };
    assert_eq!(*after, before);
}

#[tokio::test]
async fn saves_while_a_refresh_runs_get_a_refresh_of_their_own_after_it() {
    let w = world(DELAY).await;
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    w.model.hold();
    // The refresh starts and waits in its first summary.
    let refresher = w.worker_over_another_runtime();
    let running = tokio::spawn({
        let refresher = refresher.clone();
        async move { refresher.run_until_idle(at(DELAY as i64)).await }
    });
    until("the refresh asks the model", || w.model.in_flight() > 0).await;
    assert_eq!(w.e.queue.pending().await, 0, "it is leased, not waiting");
    assert_eq!(w.refresh_jobs().await.len(), 1, "but unfinished");

    // Another process saves meanwhile: the leased job does not count, so a new one is queued.
    w.save("renewal", "Acme renews in May", at(DELAY as i64 + 1))
        .await;
    let before = w.before(1);
    let waiting: Vec<_> = w
        .refresh_jobs()
        .await
        .into_iter()
        .filter(
            |q| matches!(&q.job, Job::PackRefresh { due, .. } if *due == at(2 * DELAY as i64 + 1)),
        )
        .collect();
    assert_eq!(waiting.len(), 1);
    let Job::PackRefresh { after, .. } = &waiting[0].job else {
        unreachable!()
    };
    assert_eq!(*after, before);
    assert_eq!(w.e.queue.pending().await, 1);

    w.model.release();
    assert_eq!(running.await.unwrap(), 1);
    // The first refresh read the log up to the head it saw: the claim saved meanwhile is not
    // in its packs unless it was committed before it planned; the second refresh settles it.
    w.worker.run_until_idle(at(2 * DELAY as i64 + 1)).await;
    w.dead_is_empty().await;
    assert!(w.refresh_jobs().await.is_empty());
    let packs = w.packs().await;
    assert!(packs.iter().all(|p| p.contains("Acme renews in May")));
}

impl World {
    /// A second runtime over the same store, queue and models: another process.
    fn worker_over_another_runtime(&self) -> Arc<Worker> {
        let rt = self
            .e
            .runtime(Setup::default())
            .with_job_retry(no_waiting())
            .with_pack_refresh_delay(Duration::from_secs(DELAY));
        Arc::new(Worker::new(rt))
    }
}

#[tokio::test]
async fn a_restart_between_the_group_and_the_due_time_still_runs_the_refresh() {
    let w = world(DELAY).await;
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    assert_eq!(w.refresh_jobs().await.len(), 1);
    // The process goes away: a new runtime over the same store and queue.
    let second = w.worker_over_another_runtime();
    assert_eq!(second.run_until_idle(at(DELAY as i64 - 1)).await, 0);
    assert_eq!(second.run_until_idle(at(DELAY as i64)).await, 1);
    assert!(!w.t.all::<Pack>().await.is_empty());
    assert!(w.refresh_jobs().await.is_empty());
}

#[tokio::test]
async fn a_failing_refresh_is_retried_and_the_packs_end_up_built() {
    let w = world(DELAY).await;
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    w.model.set_down(true);
    // First attempt: the model gives no summary, the job fails, the queue offers it again.
    assert!(w.worker.run_once(at(DELAY as i64)).await);
    assert!(w.t.all::<Pack>().await.is_empty());
    let jobs = w.refresh_jobs().await;
    assert_eq!(jobs.len(), 1, "the fact that packs are due is kept");
    assert_eq!(jobs[0].attempts, 1);
    w.model.set_down(false);
    assert!(w.worker.run_once(at(DELAY as i64)).await);
    w.dead_is_empty().await;
    assert!(w.refresh_jobs().await.is_empty());
    assert!(!w.t.all::<Pack>().await.is_empty());
}

#[tokio::test]
async fn a_refresh_that_keeps_failing_is_never_lost() {
    let w = world(DELAY).await;
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    let before = w.before(0);
    w.model.set_down(true);
    // Three failures in a row would dead-letter an ordinary job.
    assert_eq!(w.worker.run_until_idle(at(DELAY as i64)).await, 3);
    w.dead_is_empty().await;
    let jobs = w.refresh_jobs().await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0].job,
        Job::PackRefresh {
            tenant: w.t.id(),
            after: before,
            due: at(2 * DELAY as i64),
            generation: 1,
        }
    );
    assert_eq!(jobs[0].attempts, 0);
    assert!(w.t.all::<Pack>().await.is_empty());
    // The model comes back: the successor builds them.
    w.model.set_down(false);
    assert_eq!(w.worker.run_until_idle(at(DELAY as i64 + 1)).await, 0);
    assert_eq!(w.worker.run_until_idle(at(2 * DELAY as i64)).await, 1);
    assert!(!w.t.all::<Pack>().await.is_empty());
    assert!(w.refresh_jobs().await.is_empty());
}

#[tokio::test]
async fn a_refresh_that_lost_its_starting_commit_checks_every_pack() {
    let w = world(DELAY).await;
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    w.worker.run_until_idle(at(DELAY as i64)).await;
    let built = w.model.calls();
    assert!(built > 0);
    w.save("renewal", "Acme renews in May", at(40)).await;
    // The job's `after` names a commit that is not in this history at all.
    let leased = w.e.queue.next_for_at(&[w.t.id()], at(1_000)).await.unwrap();
    w.e.queue.done(leased.id).await;
    w.e.queue
        .enqueue(Job::PackRefresh {
            tenant: w.t.id(),
            after: CommitId::new("00"),
            due: at(41),
            generation: 0,
        })
        .await
        .unwrap();
    w.worker.run_until_idle(at(50)).await;
    w.dead_is_empty().await;
    // Every pack that exists is now current with both claims, and the ones that already were
    // cost no model call.
    for p in w.packs().await {
        assert!(p.contains("Acme renews in May"), "{p}");
    }
    assert_eq!(w.model.calls(), built + w.t.all::<Pack>().await.len());
}

// ---- erasure and retraction are never delayed ------------------------------------------------

async fn secret_world(pending_refresh: bool) -> (World, SourceId) {
    let w = world(DELAY).await;
    let statement = format!("Acme pays net 30 {SECRET}");
    let src = w.save("payment_terms", &statement, at(0)).await;
    w.worker.run_until_idle(at(DELAY as i64)).await;
    w.dead_is_empty().await;
    // The packs now hold the text.
    assert!(w.packs().await.iter().any(|p| p.contains(SECRET)));
    if pending_refresh {
        w.save("renewal", "Acme renews in May", at(40)).await;
        assert_eq!(w.refresh_jobs().await.len(), 1);
    }
    (w, src)
}

async fn assert_no_pack_has_the_secret(w: &World) {
    let packs = w.t.all::<Pack>().await;
    assert!(!packs.is_empty());
    for p in &packs {
        let json = serde_json::to_string(&p.value).unwrap();
        assert!(!json.contains(SECRET), "{json}");
    }
}

#[tokio::test]
async fn an_erased_source_leaves_no_pack_at_once_with_a_refresh_outstanding() {
    let (w, src) = secret_world(true).await;
    let requests = w.e.chat.requests().len();
    let erasure =
        w.t.rt
            .erase_source(&w.t.admin_ctx(), src, at(41))
            .await
            .unwrap();
    assert_eq!(erasure.retracted_claims.len(), 1);
    // Before the delayed refresh is due: the settle of the erasure rebuilds the packs.
    w.worker.run_until_idle(at(41)).await;
    w.dead_is_empty().await;
    assert_no_pack_has_the_secret(&w).await;
    for req in &w.e.chat.requests()[requests..] {
        let text = serde_json::to_string(&req.messages).unwrap();
        assert!(!text.contains(SECRET), "{text}");
    }
    // The delayed refresh is still waiting, and when it runs it does not bring the text back.
    assert_eq!(w.refresh_jobs().await.len(), 1);
    w.worker.run_until_idle(at(40 + DELAY as i64)).await;
    assert_no_pack_has_the_secret(&w).await;
    assert!(w.refresh_jobs().await.is_empty());
}

#[tokio::test]
async fn an_erased_source_leaves_no_pack_at_once_without_a_refresh_outstanding() {
    let (w, src) = secret_world(false).await;
    assert!(w.refresh_jobs().await.is_empty());
    w.t.rt
        .erase_source(&w.t.admin_ctx(), src, at(41))
        .await
        .unwrap();
    w.worker.run_until_idle(at(41)).await;
    w.dead_is_empty().await;
    // The only claim is gone: its packs are gone with it, and nothing keeps the text.
    for p in w.t.all::<Pack>().await {
        let json = serde_json::to_string(&p.value).unwrap();
        assert!(!json.contains(SECRET), "{json}");
    }
    assert!(w.refresh_jobs().await.is_empty());
}

#[tokio::test]
async fn text_erased_before_its_refresh_ran_never_reaches_a_pack() {
    let w = world(DELAY).await;
    let statement = format!("Acme pays net 30 {SECRET}");
    let src = w.save("payment_terms", &statement, at(0)).await;
    w.save("renewal", "Acme renews in May", at(1)).await;
    assert!(w.t.all::<Pack>().await.is_empty());
    w.t.rt
        .erase_source(&w.t.admin_ctx(), src, at(2))
        .await
        .unwrap();
    w.worker.run_until_idle(at(2)).await;
    w.dead_is_empty().await;
    assert_no_pack_has_the_secret(&w).await;
    w.worker.run_until_idle(at(DELAY as i64)).await;
    assert_no_pack_has_the_secret(&w).await;
    for p in w.model.prompts() {
        assert!(!p.contains(SECRET), "{p}");
    }
}

#[tokio::test]
async fn erasing_a_person_leaves_no_pack_at_once_with_a_refresh_outstanding() {
    let w = world(DELAY).await;
    let person = w.t.add_person("Bo", &["member"]).await;
    let statement = format!("Acme pays net 30 {SECRET}");
    let src = w.t.source(&statement, Some(person)).await;
    w.e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        &statement,
        &statement,
        1,
    )]));
    w.e.queue
        .enqueue(Job::Ingest {
            tenant: w.t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    w.worker.run_until_idle(at(0)).await;
    w.worker.run_until_idle(at(DELAY as i64)).await;
    assert!(w.packs().await.iter().any(|p| p.contains(SECRET)));
    w.save("renewal", "Acme renews in May", at(40)).await;
    assert_eq!(w.refresh_jobs().await.len(), 1);

    w.t.rt
        .erase_person(&w.t.admin_ctx(), person, at(41))
        .await
        .unwrap();
    w.worker.run_until_idle(at(41)).await;
    w.dead_is_empty().await;
    assert_no_pack_has_the_secret(&w).await;
    assert_eq!(w.refresh_jobs().await.len(), 1);
}

// ---- the queue ------------------------------------------------------------------------------

fn refresh(tenant: TenantId, due: DateTime<Utc>) -> Job {
    Job::PackRefresh {
        tenant,
        after: CommitId::new("ab"),
        due,
        generation: 0,
    }
}

#[tokio::test]
async fn the_memory_queue_holds_a_job_until_its_time_and_the_jobs_behind_it_run() {
    let q = ko_worker::MemoryQueue::new();
    let tenant = TenantId::new();
    let held = q.enqueue(refresh(tenant, at(30))).await.unwrap();
    let other = q.enqueue(Job::FindGaps { tenant }).await.unwrap();
    // The held job is first in line and does not block the one behind it.
    let first = q.next_for_at(&[tenant], at(0)).await.unwrap();
    assert_eq!(first.id, other);
    q.done(first.id).await;
    assert!(q.next_for_at(&[tenant], at(29)).await.is_none());
    assert_eq!(q.pending().await, 1);
    // It counts as unfinished, but not as work to wait for before its time.
    assert!(q.has_unfinished(tenant).await);
    assert!(!q.has_unfinished_due(tenant, at(29)).await);
    assert!(q.has_unfinished_due(tenant, at(30)).await);
    let late = q.next_for_at(&[tenant], at(30)).await.unwrap();
    assert_eq!(late.id, held);
    // Leased, it is work in progress at any time.
    assert!(q.has_unfinished_due(tenant, at(0)).await);
    // `next` and `next_for` judge by the real clock, which is past 2023: it is ready there.
    q.abandon(late.id);
    assert_eq!(q.next().await.unwrap().id, held);
}

#[tokio::test]
async fn enqueue_once_adds_one_waiting_job_per_tenant_and_kind_and_ignores_a_leased_one() {
    let q = ko_worker::MemoryQueue::new();
    let (a, b) = (TenantId::new(), TenantId::new());
    let first = q.enqueue_once(refresh(a, at(30))).await.unwrap();
    assert!(matches!(first, Enqueued::Added(_)));
    // A later job of the same tenant does not move the time and adds nothing.
    let again = q.enqueue_once(refresh(a, at(90))).await.unwrap();
    assert_eq!(again, Enqueued::AlreadyWaiting(first.id()));
    assert_eq!(q.pending().await, 1);
    match &q.unfinished().await[0].job {
        Job::PackRefresh { due, .. } => assert_eq!(*due, at(30)),
        other => panic!("{other:?}"),
    }
    // Another tenant has its own.
    assert!(matches!(
        q.enqueue_once(refresh(b, at(30))).await.unwrap(),
        Enqueued::Added(_)
    ));
    // While the first runs, the next save adds the next one.
    let leased = q.next_for_at(&[a], at(30)).await.unwrap();
    assert_eq!(leased.id, first.id());
    let next = q.enqueue_once(refresh(a, at(60))).await.unwrap();
    assert!(matches!(next, Enqueued::Added(id) if id != first.id()));
    assert_eq!(q.pending().await, 2);
}

// ---- A pack the model keeps refusing backs off and is given up on (review of 0164) ----

/// The pack of the whole organisation: its prompt starts with this.
/// The summary step asks the model twice for a pack it refuses (one try and one retry).
const CALLS_PER_ATTEMPT: usize = 2;

const TENANT_PACK: &str = "Summarise what is known about the whole organisation";

fn waiting_refresh(jobs: &[QueuedJob]) -> (DateTime<Utc>, u32) {
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    match &jobs[0].job {
        Job::PackRefresh {
            due, generation, ..
        } => (*due, *generation),
        other => panic!("not a refresh: {other:?}"),
    }
}

async fn tenant_pack_is_missing(w: &World) -> bool {
    w.t.all::<Pack>()
        .await
        .iter()
        .all(|p| p.value.target != PackTarget::Tenant)
}

#[tokio::test]
async fn a_pack_the_model_always_refuses_backs_off_doubling_and_is_given_up_on_once() {
    let w = world(DELAY).await;
    w.model.refuse_prompts_starting(TENANT_PACK);
    w.save("payment_terms", "Acme pays net 30", at(0)).await;

    // Generation 0 runs at its time: the other packs are built by it, the refused one is not,
    // the job fails three times (the queue's attempts) and a successor waits, one back-off on.
    let mut now = DELAY as i64;
    assert_eq!(w.worker.run_until_idle(at(now)).await, 3);
    let built = w.t.all::<Pack>().await.len();
    assert!(built > 0 && tenant_pack_is_missing(&w).await);
    assert_eq!(w.model.refused(), CALLS_PER_ATTEMPT * 3);
    assert_eq!(
        w.model.calls(),
        built + CALLS_PER_ATTEMPT * 3,
        "each other pack was built once"
    );

    // The successors: generation g is due `30 * 2^(g-1)` after the one before it failed.
    let mut dues = Vec::new();
    for g in 1..=5u32 {
        let (due, generation) = waiting_refresh(&w.refresh_jobs().await);
        assert_eq!(generation, g);
        dues.push(due - at(now));
        assert_eq!(
            w.worker
                .run_until_idle(due - chrono::Duration::seconds(1))
                .await,
            0
        );
        now = (due - at(0)).num_seconds();
        assert_eq!(w.worker.run_until_idle(at(now)).await, 3);
    }
    let secs: Vec<i64> = dues.iter().map(|d| d.num_seconds()).collect();
    assert_eq!(secs, vec![30, 60, 120, 240, 480]);

    // Generation 5 used its attempts: nothing waits, the job is dead-lettered, once.
    assert!(w.refresh_jobs().await.is_empty());
    let dead = w.e.queue.dead().await;
    assert_eq!(dead.len(), 1, "{dead:?}");
    assert!(matches!(
        dead[0].0.job,
        Job::PackRefresh { generation: 5, .. }
    ));
    // 6 generations of 3 attempts, `CALLS_PER_ATTEMPT` model calls each for the refused pack:
    // 36 in all, not 8,600 a day.
    assert_eq!(w.model.refused(), CALLS_PER_ATTEMPT * 18);
    assert_eq!(w.model.calls(), built + CALLS_PER_ATTEMPT * 18);
    // And it stays given up on, however much later.
    assert_eq!(w.worker.run_until_idle(at(now + 100_000)).await, 0);
    assert_eq!(w.model.refused(), CALLS_PER_ATTEMPT * 18);
    assert!(tenant_pack_is_missing(&w).await);
}

#[tokio::test]
async fn the_back_off_is_floored_at_thirty_seconds_and_capped_at_an_hour() {
    // A one-second delay still backs off by 30 s.
    let w = world(1).await;
    w.model.refuse_prompts_starting(TENANT_PACK);
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    assert_eq!(w.worker.run_until_idle(at(1)).await, 3);
    assert_eq!(waiting_refresh(&w.refresh_jobs().await), (at(31), 1));

    // An hour's delay never waits longer than an hour between tries.
    let w = world(3600).await;
    w.model.refuse_prompts_starting(TENANT_PACK);
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    assert_eq!(w.worker.run_until_idle(at(3600)).await, 3);
    assert_eq!(waiting_refresh(&w.refresh_jobs().await), (at(7200), 1));
    assert_eq!(w.worker.run_until_idle(at(7200)).await, 3);
    assert_eq!(waiting_refresh(&w.refresh_jobs().await), (at(10800), 2));
}

#[tokio::test]
async fn a_save_during_a_back_off_is_built_by_its_own_due_time() {
    let w = world(DELAY).await;
    w.model.refuse_prompts_starting(TENANT_PACK);
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    // Generations 0, 1 and 2 have run: the next retry is due at 240.
    for now in [30, 60, 120] {
        assert_eq!(w.worker.run_until_idle(at(now)).await, 3);
    }
    assert_eq!(waiting_refresh(&w.refresh_jobs().await), (at(240), 3));

    // A save at 150 asks for a refresh at 180. The waiting retry does not stand in for it.
    w.save("renewal", "Acme renews in May", at(150)).await;
    let jobs = w.refresh_jobs().await;
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    assert!(jobs.iter().any(|q| matches!(
        q.job,
        Job::PackRefresh { generation: 0, due, .. } if due == at(180)
    )));
    assert_eq!(w.worker.run_until_idle(at(179)).await, 0);
    w.worker.run_until_idle(at(180)).await;
    let packs = w.packs().await;
    assert!(
        packs.iter().any(|p| p.contains("Acme renews in May")),
        "the new save's packs are built at its own due time: {packs:?}"
    );
    // The retry was not pulled forward or reset.
    assert!(w.refresh_jobs().await.iter().any(|q| matches!(
        q.job,
        Job::PackRefresh { generation: 3, due, .. } if due == at(240)
    )));
}

#[tokio::test]
async fn store_trouble_keeps_a_refresh_retried_without_backing_off_or_giving_up() {
    let base = env();
    let chat = base.chat.clone();
    let (mut e, counting) = base.counted(chat);
    let model = Summaries::new(e.chat.clone());
    e.models = ModelSet::offline(model.clone());
    e.rt = e
        .runtime_over(counting.clone(), Setup::default())
        .with_job_retry(no_waiting())
        .with_pack_refresh_delay(Duration::from_secs(DELAY));
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone());
    let w = World {
        e,
        t,
        model,
        worker,
        befores: Mutex::default(),
    };
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    counting
        .fail_pack_commits
        .store(true, std::sync::atomic::Ordering::SeqCst);

    // Far more rounds than the model case allows: each fails three times and is queued again,
    // one delay on, still generation 0.
    let mut now = DELAY as i64;
    for _ in 0..9 {
        assert_eq!(w.worker.run_until_idle(at(now)).await, 3);
        w.dead_is_empty().await;
        assert_eq!(
            waiting_refresh(&w.refresh_jobs().await),
            (at(now + DELAY as i64), 0)
        );
        assert!(w.t.all::<Pack>().await.is_empty());
        now += DELAY as i64;
    }
    // The store comes back: the next one builds the packs and ends.
    counting
        .fail_pack_commits
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(w.worker.run_until_idle(at(now)).await, 1);
    assert!(!w.t.all::<Pack>().await.is_empty());
    assert!(w.refresh_jobs().await.is_empty());
    w.dead_is_empty().await;
}

// ---- a refresh that finishes while saves keep arriving (spec 0170) ----------------------------

/// [`world`] over a store that runs a writer before each commit the pack builder makes.
async fn raced_world(delay: u64) -> (World, Arc<CountingStore>) {
    let mut e = env();
    let model = Summaries::new(e.chat.clone());
    e.models = ModelSet::offline(model.clone());
    let counting = CountingStore::new(e.store.clone());
    e.rt = e
        .runtime_over(counting.clone(), Setup::default())
        .with_job_retry(no_waiting())
        .with_pack_refresh_delay(Duration::from_secs(delay));
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone());
    let w = World {
        e,
        t,
        model,
        worker,
        befores: Mutex::default(),
    };
    (w, counting)
}

impl World {
    /// A save that arrives while a refresh runs: its source is captured (one commit, so the
    /// head moves) and its `Ingest` job queued behind the refresh. It says nothing.
    fn arriving_save(&self, n: usize) -> Racer {
        let graph = self.t.rt.graph.clone();
        let sys = self.t.sys();
        let queue = self.e.queue.clone();
        let script = self.e.script.clone();
        let tenant = self.t.id();
        Box::new(move || {
            Box::pin(async move {
                let scope = graph
                    .system_store(&sys)
                    .unwrap()
                    .nodes_by_type(&sys, &Ref::main(), &TypeName::new(Scope::TYPE))
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|n| Record::<Scope>::from_node(&n).unwrap())
                    .find(|s| matches!(s.value.kind, ScopeKind::Tenant))
                    .unwrap()
                    .value
                    .id;
                let source = Source {
                    id: SourceId::new(),
                    kind: SourceKind::InterviewTurn,
                    uri: None,
                    content: SourceContent::Inline {
                        text: format!("a note that says nothing, number {n}"),
                        language: "en".to_owned(),
                    },
                    author: None,
                    captured_at: ts(),
                };
                let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
                let id = tx
                    .add_source(Record::new(source).with_scope(scope))
                    .unwrap();
                tx.commit_at(Cause::Human, "source", Vec::new(), ts())
                    .await
                    .unwrap();
                script.lock().unwrap().push_back(Ok(empty_extraction()));
                queue
                    .enqueue(Job::Ingest {
                        tenant,
                        sources: vec![id],
                        cause: Cause::Human,
                    })
                    .await
                    .unwrap();
            })
        })
    }

    /// A save through the real ingest path that arrives while a refresh runs: a source with a
    /// claim about Acme, captured (the head moves) and ingested at once by `other`, a worker of
    /// another runtime (its own lane), as another process would. The ingest queues the refresh
    /// that covers its claim.
    fn ingested_save(&self, n: usize, other: Arc<Worker>) -> Racer {
        let capture = self.arriving_save(n);
        let script = self.e.script.clone();
        Box::new(move || {
            Box::pin(async move {
                capture().await;
                // `arriving_save` scripted an empty extraction; this save has a claim.
                {
                    let mut script = script.lock().unwrap();
                    script.pop_back();
                    let statement = format!("Acme arriving fact {n}");
                    script.push_back(Ok(extraction(vec![acme_claim(
                        &format!("arriving_{n}"),
                        &statement,
                        &statement,
                        1,
                    )])));
                }
                assert!(other.run_once(at(DELAY as i64)).await);
            })
        })
    }

    /// A writer that changes one claim's text.
    fn editing(&self, claim: ClaimId, text: String) -> Racer {
        let graph = self.t.rt.graph.clone();
        let sys = self.t.sys();
        Box::new(move || {
            Box::pin(async move {
                let store = graph.system_store(&sys).unwrap();
                let mut rec =
                    ko_store::get_record::<Claim>(&*store, &sys, &Ref::main(), claim.into())
                        .await
                        .unwrap()
                        .unwrap();
                rec.value.statement = text;
                let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
                tx.put(rec).unwrap();
                tx.commit_at(Cause::Human, "edit claim", Vec::new(), ts())
                    .await
                    .unwrap();
            })
        })
    }

    fn summary_requests_so_far(&self) -> usize {
        self.e
            .chat
            .requests()
            .iter()
            .filter(|r| r.purpose == Purpose::Summary)
            .count()
    }
}

#[tokio::test]
async fn saves_that_keep_arriving_while_a_refresh_runs_cost_it_no_second_summary() {
    // The same refresh, with no save arriving: what it builds, and what it asks.
    let (quiet, _) = raced_world(DELAY).await;
    quiet.save("payment_terms", "Acme pays net 30", at(0)).await;
    quiet.worker.run_until_idle(at(DELAY as i64)).await;
    let stale = quiet.t.all::<Pack>().await.len();
    assert!(stale > 0);
    assert_eq!(quiet.model.calls(), stale);

    for arriving in [1usize, 6, 25] {
        let (w, counting) = raced_world(DELAY).await;
        w.save("payment_terms", "Acme pays net 30", at(0)).await;
        for n in 0..arriving {
            counting
                .racers
                .lock()
                .unwrap()
                .push_back(w.arriving_save(n));
        }
        counting.reset();

        // One run: the refresh, then the saves' own jobs queued behind it.
        let ran = w.worker.run_until_idle(at(DELAY as i64)).await;
        assert_eq!(ran, 1 + arriving, "{arriving} saves");
        w.dead_is_empty().await;
        assert!(
            counting.racers.lock().unwrap().is_empty(),
            "every save landed"
        );

        // The refresh asked once for each stale pack, however many saves landed, wrote them
        // in one commit, and gave the same packs as the quiet one.
        assert_eq!(w.model.calls(), stale, "{arriving} saves");
        assert_eq!(counting.commits_by_step().get("build"), Some(&1));
        assert_eq!(w.packs().await, quiet.packs().await);
        // The saves' jobs ran behind it: nothing but the refresh they asked for is left, and
        // that one is waiting for its time.
        let left = w.e.queue.unfinished().await;
        assert!(
            left.iter()
                .all(|q| matches!(&q.job, Job::PackRefresh { due, .. } if *due > at(DELAY as i64))),
            "{left:?}"
        );
    }
}

#[tokio::test]
async fn a_refresh_that_a_writer_keeps_conflicting_with_ends_its_lease_and_is_retried_later() {
    let (w, counting) = raced_world(DELAY).await;
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    let claim = w.t.claims().await[0].value.id;
    for i in 0..20 {
        counting
            .racers
            .lock()
            .unwrap()
            .push_back(w.editing(claim, format!("Acme pays net {i}")));
    }

    // One lease: the refresh gives up after its bound of attempts, writes nothing, and goes
    // back to the queue as a failure (the queue's back-off runs it again); it did not run
    // again inside the lease.
    assert!(w.worker.run_once(at(DELAY as i64)).await);
    assert_eq!(
        counting.racers.lock().unwrap().len(),
        20 - ko_packs::MAX_COMMIT_ATTEMPTS
    );
    assert!(w.t.all::<Pack>().await.is_empty());
    let jobs = w.refresh_jobs().await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].attempts, 1);
    // Each pass asks for the packs the writer's claim is in, no more.
    let stale_per_pass = w.model.calls() / ko_packs::MAX_COMMIT_ATTEMPTS;
    assert!(stale_per_pass > 0);
    assert_eq!(
        w.model.calls(),
        stale_per_pass * ko_packs::MAX_COMMIT_ATTEMPTS
    );

    // The writer stops; the retry builds the packs, from the claim as it is now.
    counting.racers.lock().unwrap().clear();
    w.worker.run_until_idle(at(DELAY as i64)).await;
    w.dead_is_empty().await;
    assert!(w.refresh_jobs().await.is_empty());
    assert!(!w.t.all::<Pack>().await.is_empty());
    assert_eq!(w.summary_requests_so_far(), w.model.calls());
}

/// A pass clock that moves `step` seconds each time it is read.
fn stepping_clock(step: u64) -> ko_worker::PassClock {
    let ticks = Arc::new(AtomicUsize::new(0));
    Arc::new(move || Duration::from_secs(step * ticks.fetch_add(1, Ordering::SeqCst) as u64))
}

/// A backlog of `jobs` saves, each with a claim, drained in one pass: the jobs the pass ran, and
/// the number of saves extracted before the first summary was asked for (the jobs that ran
/// before the refresh), or `None` when the refresh did not run in the pass.
async fn one_pass_over_a_backlog(
    clock: Option<ko_worker::PassClock>,
    jobs: usize,
) -> (usize, Option<usize>) {
    let w = world(DELAY).await;
    // One job at a time: the lease order is what is counted. (With the model phase beside the
    // lane (spec 0192) the pass loop also reads the clock while a tenant waits at its cap, so
    // the stepping clock reaches the refresh a lease earlier; see `model_phase.rs`.)
    let rt = w.e.rt.clone().with_model_phase_in_flight(1);
    let worker = match clock {
        Some(clock) => Worker::new(rt).with_pass_clock(clock),
        None => Worker::new(rt),
    };
    for i in 0..jobs {
        let statement = format!("Acme fact number {i}");
        let src = w.t.source(&statement, None).await;
        w.e.script_ok(extraction(vec![acme_claim(
            &format!("fact_{i}"),
            &statement,
            &statement,
            1,
        )]));
        w.e.queue
            .enqueue(Job::Ingest {
                tenant: w.t.id(),
                sources: vec![src],
                cause: Cause::Human,
            })
            .await
            .unwrap();
    }
    let ran = worker.run_until_idle(at(0)).await;
    w.dead_is_empty().await;
    let requests = w.e.chat.requests();
    let before = requests
        .iter()
        .position(|r| r.purpose == Purpose::Summary)
        .map(|first| {
            requests[..first]
                .iter()
                .filter(|r| r.purpose == Purpose::Extraction)
                .count()
        });
    (ran, before)
}

#[tokio::test]
async fn a_refresh_that_falls_due_during_a_backlog_is_leased_next_not_after_it() {
    // With the one `now` of the pass the refresh the first job queued (due one delay after it)
    // is never due in that pass, however long the backlog takes. This is how the worker ran.
    assert_eq!(one_pass_over_a_backlog(None, 12).await, (12, None));
    // A clock that stands still is the same.
    assert_eq!(
        one_pass_over_a_backlog(Some(stepping_clock(0)), 12).await,
        (12, None)
    );

    // With a clock that moves 10 seconds a job, the first job is leased at 10 s and queues a
    // refresh due at 40 s; the clock reaches 40 s when the fourth job is leased, and that
    // lease takes the refresh: three jobs ran before it, not the twelve of the backlog, and
    // the rest of the backlog ran after it.
    // (Later jobs of the backlog queue refreshes of their own, which fall due as the clock
    // moves, so the pass runs more than one refresh.)
    let (ran, before) = one_pass_over_a_backlog(Some(stepping_clock(10)), 12).await;
    assert_eq!(before, Some(3));
    assert!(ran > 12, "{ran}");
}

#[tokio::test]
async fn the_real_clock_of_a_pass_never_runs_backwards_and_starts_at_the_given_now() {
    // `run_until_idle(now)` with the monotonic clock of the server: a job that is due at `now`
    // runs, one due a minute later does not (a pass of a few milliseconds is not a minute).
    let w = world(DELAY).await;
    let worker = Worker::new(w.e.rt.clone()).with_pass_clock(ko_worker::monotonic_clock());
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    assert_eq!(worker.run_until_idle(at(DELAY as i64 - 1)).await, 0);
    assert_eq!(worker.run_until_idle(at(DELAY as i64)).await, 1);
}

#[tokio::test]
async fn real_saves_landing_while_a_refresh_runs_leave_it_one_lease_and_the_next_refresh_catches_up()
 {
    for arriving in [1usize, 6] {
        let (w, counting) = raced_world(DELAY).await;
        w.save("payment_terms", "Acme pays net 30", at(0)).await;
        let other = w.worker_over_another_runtime();
        for n in 0..arriving {
            counting
                .racers
                .lock()
                .unwrap()
                .push_back(w.ingested_save(n, other.clone()));
        }
        counting.reset();

        // One lease builds the packs of the first save, whatever lands meanwhile.
        assert!(w.worker.run_once(at(DELAY as i64)).await);
        w.dead_is_empty().await;
        assert!(counting.racers.lock().unwrap().is_empty());
        let stale = w.t.all::<Pack>().await.len();
        assert!(stale > 0);
        assert_eq!(
            w.model.calls(),
            stale,
            "{arriving} saves: one summary a pack"
        );
        assert_eq!(counting.commits_by_step().get("build"), Some(&1));
        assert_eq!(
            w.t.claims().await.len(),
            1 + arriving,
            "the saves are stored"
        );
        // The packs are behind: none cites a claim that arrived meanwhile.
        for p in w.t.all::<Pack>().await {
            assert_eq!(p.value.citations.len(), 1);
        }
        // The saves queued the refresh that covers them, and it is not due yet.
        let jobs = w.refresh_jobs().await;
        assert_eq!(jobs.len(), 1);
        assert!(matches!(&jobs[0].job, Job::PackRefresh { due, .. } if *due > at(DELAY as i64)));

        // That refresh brings the Tenant pack (and the others) up to date.
        let later = at(3 * DELAY as i64);
        w.worker.run_until_idle(later).await;
        w.dead_is_empty().await;
        assert!(w.refresh_jobs().await.is_empty());
        let packs = w.t.all::<Pack>().await;
        let tenant: Vec<_> = packs
            .iter()
            .filter(|p| matches!(p.value.target, PackTarget::Tenant))
            .collect();
        assert!(!tenant.is_empty());
        for p in &tenant {
            assert_eq!(p.value.citations.len(), 1 + arriving, "{arriving} saves");
        }
        for p in &packs {
            assert_eq!(
                p.value.citations.len(),
                1 + arriving,
                "{:?}",
                p.value.target
            );
        }
    }
}
