#![allow(clippy::unwrap_used)]
//! Spec 0093: per-tenant lanes, head-moved reruns and delayed retries of failing jobs.
mod common;

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use common::*;
use ko_kernel::*;
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
    SearchHit, Store, StoreError,
};
use ko_worker::{Job, JobQueue, JobRetry, MAX_ATTEMPTS, Worker};
use tokio::sync::Barrier;

/// A store over the env's own `MemoryStore` that can move the head under pinned commits,
/// hold extraction commits at a rendezvous, and measure how many of them overlap.
struct Spy {
    inner: Arc<MemoryStore>,
    /// Pinned commits that still fail with `HeadMoved`.
    moves_left: AtomicU32,
    /// `HeadMoved` errors returned.
    moved: AtomicU32,
    barrier: Option<Barrier>,
    inflight: AtomicUsize,
    max_inflight: AtomicUsize,
    /// While true, the commits that write an interview's `work` flags never lose.
    spare_work_flags: std::sync::atomic::AtomicBool,
    /// While true, only the commit that completes an interview loses races.
    only_completion: std::sync::atomic::AtomicBool,
}

impl Spy {
    /// Uses up one of the moves left, if any is.
    fn take_move(&self) -> bool {
        let mut left = self.moves_left.load(Ordering::SeqCst);
        while left > 0 {
            match self.moves_left.compare_exchange(
                left,
                left - 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return true,
                Err(now) => left = now,
            }
        }
        false
    }

    fn new(inner: Arc<MemoryStore>, moves: u32, barrier: Option<Barrier>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            moves_left: AtomicU32::new(moves),
            moved: AtomicU32::new(0),
            barrier,
            inflight: AtomicUsize::new(0),
            max_inflight: AtomicUsize::new(0),
            spare_work_flags: std::sync::atomic::AtomicBool::new(false),
            only_completion: std::sync::atomic::AtomicBool::new(false),
        })
    }
}

#[async_trait::async_trait]
impl Store for Spy {
    async fn create_graph(&self, c: &TenantCtx, m: CommitMeta) -> Result<Commit, StoreError> {
        self.inner.create_graph(c, m).await
    }
    async fn graph_exists(&self, c: &TenantCtx) -> Result<bool, StoreError> {
        self.inner.graph_exists(c).await
    }
    async fn branches(&self, c: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        self.inner.branches(c).await
    }
    async fn create_branch(
        &self,
        c: &TenantCtx,
        n: &BranchName,
        f: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        self.inner.create_branch(c, n, f).await
    }
    async fn delete_branch(&self, c: &TenantCtx, n: &BranchName) -> Result<(), StoreError> {
        self.inner.delete_branch(c, n).await
    }
    async fn resolve(&self, c: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        self.inner.resolve(c, at).await
    }
    async fn commit(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        h: Option<&CommitId>,
        ch: ChangeSet,
        m: CommitMeta,
    ) -> Result<Commit, StoreError> {
        let extraction = m.message.starts_with("extract knowledge");
        if extraction {
            if let Some(barrier) = &self.barrier {
                barrier.wait().await;
            }
            let n = self.inflight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_inflight.fetch_max(n, Ordering::SeqCst);
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
        }
        let spared = self.spare_work_flags.load(Ordering::SeqCst) && m.message == "interview work";
        let skipped = self.only_completion.load(Ordering::SeqCst)
            && !m.message.starts_with("complete interview");
        let moved = h.is_some() && !spared && !skipped && self.take_move();
        let result = if moved {
            self.moved.fetch_add(1, Ordering::SeqCst);
            Err(StoreError::HeadMoved {
                expected: "the head read".to_owned(),
                actual: "a newer head".to_owned(),
            })
        } else {
            self.inner.commit(c, b, h, ch, m).await
        };
        if extraction {
            self.inflight.fetch_sub(1, Ordering::SeqCst);
        }
        result
    }
    async fn merge(
        &self,
        c: &TenantCtx,
        s: &BranchName,
        t: &BranchName,
        r: &[MergeResolution],
        m: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        self.inner.merge(c, s, t, r, m).await
    }
    async fn get_commit(&self, c: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        self.inner.get_commit(c, id).await
    }
    async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
        self.inner.log(c, at, l).await
    }
    async fn commit_at(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        self.inner.commit_at(c, b, at).await
    }
    async fn diff(&self, c: &TenantCtx, f: &Ref, t: &Ref) -> Result<Diff, StoreError> {
        self.inner.diff(c, f, t).await
    }
    async fn get_node(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        self.inner.get_node(c, at, id).await
    }
    async fn get_edge(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        self.inner.get_edge(c, at, id).await
    }
    async fn nodes_by_type(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        self.inner.nodes_by_type(c, at, ty).await
    }
    async fn edges_from(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.inner.edges_from(c, at, n, ty).await
    }
    async fn edges_to(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.inner.edges_to(c, at, n, ty).await
    }
    async fn search_text(
        &self,
        c: &TenantCtx,
        at: &Ref,
        q: &str,
        t: Option<&[TypeName]>,
        l: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        self.inner.search_text(c, at, q, t, l).await
    }
    async fn purge_history(
        &self,
        c: &TenantCtx,
        p: &ko_store::Purge,
    ) -> Result<ko_store::Purged, StoreError> {
        self.inner.purge_history(c, p).await
    }
    async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.inner.redacted_commits(c).await
    }
    async fn purge_blocked(
        &self,
        c: &TenantCtx,
    ) -> Result<Option<ko_store::PurgeBlock>, StoreError> {
        self.inner.purge_blocked(c).await
    }
}

/// Waits are recorded, never slept.
fn recording_retry(waits: &Arc<Mutex<Vec<Duration>>>, head_moved_retries: u32) -> JobRetry {
    let waits = waits.clone();
    JobRetry {
        head_moved_retries,
        sleeper: Some(Arc::new(move |d| {
            waits.lock().unwrap().push(d);
            Box::pin(async {})
        })),
        ..JobRetry::default()
    }
}

async fn ingest(e: &Env, t: &T, text: &str) -> u64 {
    let src = t.source(text, Some(t.admin)).await;
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap()
}

fn claim_reply(predicate: &str) -> serde_json::Value {
    extraction(vec![acme_claim(predicate, "x", "Acme fact.", 1)])
}

#[tokio::test]
async fn a_job_that_meets_head_moved_many_times_still_completes() {
    const MOVES: u32 = 30;
    let e = env();
    let t = e.tenant("acme-co").await;
    let spy = Spy::new(e.store.clone(), MOVES, None);
    let waits = Arc::default();
    let rt = e
        .runtime_over(spy.clone(), Setup::default())
        .with_job_retry(recording_retry(&waits, 100));
    let id = ingest(&e, &t, "Acme pays net 30").await;
    // One extraction reply per run: the job is run again after every lost race.
    for _ in 0..=MOVES + 2 {
        e.script_ok(claim_reply("payment_terms"));
    }

    let worker = Worker::new(rt);
    worker.run_until_idle(ts()).await;

    assert_eq!(spy.moved.load(Ordering::SeqCst), MOVES, "the head moved");
    assert_eq!(t.claims().await.len(), 1, "the job's work is stored once");
    assert!(e.queue.dead().await.is_empty());
    assert!(e.queue.unfinished().await.is_empty());
    // It never went back to the queue: no failure was recorded and nothing waited.
    assert!(waits.lock().unwrap().is_empty());
    let _ = id;
}

#[tokio::test]
async fn head_moved_without_end_is_counted_as_a_failure_after_the_stated_bound() {
    const BOUND: u32 = 5;
    let e = env();
    let t = e.tenant("acme-co").await;
    // Every pinned commit loses its race, for ever.
    let spy = Spy::new(e.store.clone(), u32::MAX, None);
    let waits = Arc::default();
    let rt = e
        .runtime_over(spy.clone(), Setup::default())
        .with_job_retry(recording_retry(&waits, BOUND));
    ingest(&e, &t, "Acme pays net 30").await;
    for _ in 0..40 {
        e.script_ok(claim_reply("payment_terms"));
    }

    let worker = Worker::new(rt);
    worker.run_until_idle(ts()).await;

    // Three failures of BOUND + 1 runs each, then the dead list: nothing is dropped silently.
    assert_eq!(spy.moved.load(Ordering::SeqCst), MAX_ATTEMPTS * (BOUND + 1));
    let dead = e.queue.dead().await;
    assert_eq!(dead.len(), 1, "{dead:?}");
    assert_eq!(dead[0].0.attempts, MAX_ATTEMPTS);
    assert!(dead[0].1.contains("head moved"), "{}", dead[0].1);
    assert!(t.claims().await.is_empty());
}

#[tokio::test]
async fn a_real_error_is_retried_after_a_growing_delay_then_dead_lettered_and_reported() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let waits = Arc::default();
    let rt = e
        .runtime(Setup::default())
        .with_job_retry(recording_retry(&waits, 100));
    let src = t.source("SECRET-TEXT-OF-THE-SOURCE", Some(t.admin)).await;
    let id = e
        .queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    for _ in 0..3 {
        e.script_err("model down");
    }

    let log = capture::Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let ran = Worker::new(rt).run_until_idle(ts()).await;
    drop(_guard);

    assert_eq!(ran, 3, "the attempts rule is unchanged");
    let dead = e.queue.dead().await;
    assert_eq!(dead.len(), 1);
    assert_eq!((dead[0].0.id, dead[0].0.attempts), (id, MAX_ATTEMPTS));
    // A wait after the first and second failure (doubling), none after the last: no sleeping
    // happened, the waits were handed to the injected sleeper.
    assert_eq!(
        *waits.lock().unwrap(),
        vec![Duration::from_millis(250), Duration::from_millis(500)]
    );
    // Reported at error level with the tenant and the job's kind, and no content.
    let errors = log.errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("dead-lettered"), "{errors:?}");
    assert!(errors[0].contains("kind=\"ingest\""), "{errors:?}");
    assert!(errors[0].contains(&t.id().to_string()), "{errors:?}");
    assert!(!errors[0].contains("SECRET-TEXT"), "{errors:?}");
}

#[tokio::test]
async fn concurrent_drains_run_one_job_of_a_tenant_at_a_time_and_do_not_multiply_work() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let spy = Spy::new(e.store.clone(), 0, None);
    let rt = e.runtime_over(spy.clone(), Setup::default());
    for n in 0..6 {
        ingest(&e, &t, &format!("Acme fact {n}")).await;
        e.script_ok(claim_reply(&format!("fact_{n}")));
    }

    let worker = Worker::new(rt);
    let (a, b, c) = tokio::join!(
        worker.run_until_idle(ts()),
        worker.run_until_idle(ts()),
        worker.run_until_idle(ts())
    );

    // Every job ran exactly once, though three drains were running, and never two at a time.
    assert_eq!(a + b + c, 6);
    assert_eq!(spy.max_inflight.load(Ordering::SeqCst), 1);
    assert_eq!(t.claims().await.len(), 6);
    assert!(e.queue.dead().await.is_empty());
    assert!(e.queue.unfinished().await.is_empty());
}

#[tokio::test]
async fn jobs_of_different_tenants_run_in_parallel() {
    let e = env();
    let a = e.tenant("acme-co").await;
    let b = e.tenant("beta-co").await;
    // Each tenant's extraction commit waits for the other's: it can only finish if both jobs
    // are running at the same time (a single lane for both would never get past it).
    let spy = Spy::new(e.store.clone(), 0, Some(Barrier::new(2)));
    let rt = e.runtime_over(spy.clone(), Setup::default());
    for (t, text) in [(&a, "Acme fact"), (&b, "Beta fact")] {
        ingest(&e, t, text).await;
        e.script_ok(claim_reply("p"));
    }

    let worker = Worker::new(rt);
    let (x, y) = tokio::join!(worker.run_until_idle(ts()), worker.run_until_idle(ts()));

    // Each job ran once. Which drain ran which is not the point: since spec 0225 a group's
    // extraction runs beside the lane, so one drain may start both and run them side by side.
    assert_eq!(x + y, 2);
    assert_eq!(spy.max_inflight.load(Ordering::SeqCst), 2);
    assert_eq!(a.claims().await.len(), 1);
    assert_eq!(b.claims().await.len(), 1);
}

#[tokio::test]
async fn a_job_future_dropped_mid_run_is_leased_again_with_its_attempts_unchanged() {
    let e = env();
    let t = e.tenant("acme-co").await;
    // The extraction commit waits for a second party that never comes: the job hangs.
    let spy = Spy::new(e.store.clone(), 0, Some(Barrier::new(2)));
    let hung = Worker::new(e.runtime_over(spy.clone(), Setup::default()));
    let id = ingest(&e, &t, "Acme pays net 30").await;
    e.script_ok(claim_reply("payment_terms"));

    let runner = tokio::spawn(async move { hung.run_once(ts()).await });
    // Leased: neither waiting nor finished.
    while e.queue.pending().await > 0 {
        tokio::task::yield_now().await;
    }
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(!runner.is_finished(), "the job is hanging");
    assert_eq!(e.queue.unfinished().await.len(), 1);

    // The request that was running the job went away.
    runner.abort();
    assert!(runner.await.unwrap_err().is_cancelled());

    assert_eq!(e.queue.pending().await, 1, "the job can be leased again");
    let unfinished = e.queue.unfinished().await;
    assert_eq!(unfinished.len(), 1, "and is still counted once");
    assert_eq!(unfinished[0].id, id);
    assert_eq!(
        unfinished[0].attempts, 0,
        "a dropped runner is not a failure"
    );
    assert!(e.queue.dead().await.is_empty());

    // The next drain runs it.
    e.script_ok(claim_reply("payment_terms"));
    let worker = Worker::new(e.runtime(Setup::default()));
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    assert_eq!(t.claims().await.len(), 1);
    assert!(e.queue.unfinished().await.is_empty());
    assert!(e.queue.dead().await.is_empty());
}

/// A started interview of a new person with `n` replies stored and a finish asked for.
async fn finishing_interview(t: &T, n: usize) -> (TenantCtx, InterviewId) {
    let person = t.add_person("Ann", &["member"]).await;
    let ctx = t.rt_ctx(person);
    let id =
        t.rt.sessions
            .self_start(&ctx, "Payment terms", InterviewMode::Text, "en", ts())
            .await
            .unwrap()
            .value
            .id;
    t.rt.sessions.start(&ctx, id, false, ts()).await.unwrap();
    for k in 0..n {
        t.rt.queue_interview_reply(&ctx, id, &format!("Reply {k}."), "en", false, ts())
            .await
            .unwrap();
    }
    t.rt.queue_interview_complete(&ctx, id, ts()).await.unwrap();
    (ctx, id)
}

#[tokio::test]
async fn interview_work_that_loses_head_races_is_run_again_not_dropped() {
    const MOVES: u32 = 30;
    let e = env();
    let t = e.tenant("acme-co").await;
    let (ctx, id) = finishing_interview(&t, 3).await;
    // One job does all the work (the spike's case): no later job can make up for a lost race.
    while e.queue.pending().await > 1 {
        let extra = e.queue.next().await.unwrap();
        e.queue.done(extra.id).await;
    }
    for _ in 0..40 {
        e.script_ok(claim_reply("payment_terms"));
    }
    // The commit that completes the interview loses races (a lost race the interview crate
    // does not retry, so it reaches the job).
    let spy = Spy::new(e.store.clone(), MOVES, None);
    spy.only_completion.store(true, Ordering::SeqCst);
    let waits = Arc::default();
    let rt = e
        .runtime_over(spy.clone(), Setup::default())
        .with_job_retry(recording_retry(&waits, 100));

    Worker::new(rt).run_until_idle(ts()).await;

    assert_eq!(spy.moved.load(Ordering::SeqCst), MOVES, "the head moved");
    let work = t.rt.interview_work(&ctx, id).await.unwrap();
    assert_eq!(work.state, ko_worker::WorkState::Done, "{work:?}");
    assert_eq!(work.error, None);
    assert!(e.queue.dead().await.is_empty());
    assert!(e.queue.unfinished().await.is_empty());
    assert!(
        waits.lock().unwrap().is_empty(),
        "lost races are not job failures"
    );
}

#[tokio::test]
async fn interview_work_that_never_wins_is_dead_lettered_and_shown_failed() {
    const BOUND: u32 = 3;
    let e = env();
    let t = e.tenant("acme-co").await;
    let (ctx, id) = finishing_interview(&t, 2).await;
    for _ in 0..40 {
        e.script_ok(empty_extraction());
    }
    // Every pinned commit of the worker loses, for ever, except the one that records the
    // failure on the interview.
    let spy = Spy::new(e.store.clone(), u32::MAX, None);
    spy.spare_work_flags.store(true, Ordering::SeqCst);
    let waits = Arc::default();
    let rt = e
        .runtime_over(spy.clone(), Setup::default())
        .with_job_retry(recording_retry(&waits, BOUND));

    Worker::new(rt).run_until_idle(ts()).await;

    let dead = e.queue.dead().await;
    // Three jobs were queued (two replies, the finish); the first fails and the others
    // find the same head races.
    assert!(!dead.is_empty(), "never dropped with Ok: {dead:?}");
    assert!(dead.iter().all(|(job, _)| job.attempts == MAX_ATTEMPTS));
    assert!(
        dead.iter().all(|(_, why)| why.contains("head moved")),
        "{dead:?}"
    );
    assert!(e.queue.unfinished().await.is_empty());
    // The person is told, and can ask for the work again.
    let work = t.rt.interview_work(&ctx, id).await.unwrap();
    assert_eq!(work.state, ko_worker::WorkState::Failed, "{work:?}");
}

mod capture {
    use std::fmt::Write;
    use std::sync::{Arc, Mutex};

    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Metadata, Subscriber};

    /// Collects events: the level and the fields as text.
    #[derive(Clone, Default)]
    pub struct Log(Arc<Mutex<Vec<(Level, String)>>>);

    impl Log {
        pub fn errors(&self) -> Vec<String> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .filter(|(l, _)| *l == Level::ERROR)
                .map(|(_, m)| m.clone())
                .collect()
        }
    }

    struct Fields(String);

    impl Visit for Fields {
        fn record_debug(&mut self, f: &Field, v: &dyn std::fmt::Debug) {
            let _ = write!(self.0, "{}={:?} ", f.name(), v);
        }
    }

    impl Subscriber for Log {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, e: &Event<'_>) {
            let mut fields = Fields(String::new());
            e.record(&mut fields);
            self.0
                .lock()
                .unwrap()
                .push((*e.metadata().level(), fields.0));
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }
}
