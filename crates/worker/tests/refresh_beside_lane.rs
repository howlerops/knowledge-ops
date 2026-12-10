#![allow(clippy::unwrap_used)]
//! Spec 0180 (ADR 0019): a pack refresh runs beside the tenant's lane. It is leased while the
//! lane is busy, lane jobs run meanwhile, at most one refresh of a tenant runs at a time, jobs
//! that erase or purge exclude a refresh both ways, and a drain pass is idle only when its
//! refreshes have ended. Nothing sleeps and the model is the test's: it echoes what it was asked
//! and waits at a gate the test opens.
//!
//! Every test runs against three queues: the memory queue with its rules (`Rules::Queue`), a
//! queue that has the two new leases but applies none of the rules, so the in-process refresh
//! slot alone must hold (`Rules::Naive`), and a queue that has neither new lease, as a queue
//! written before this spec (`Rules::Legacy`: refreshes come through the ordinary lease).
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
use ko_store::Ref;
use ko_worker::{Enqueued, Job, JobQueue, JobRetry, MemoryQueue, QueueError, QueuedJob, Worker};
use serde_json::json;
use tokio::sync::{Notify, Semaphore};

const DELAY: u64 = 30;
const MODES: [Rules; 3] = [Rules::Queue, Rules::Naive, Rules::Legacy];

static NEXT: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------- the model

/// Answers a summary with the prompt it was given; waits for a permit while `held`. Every other
/// purpose goes to the env's mock.
struct Summaries {
    inner: Arc<MockChat>,
    name: String,
    held: std::sync::atomic::AtomicBool,
    permits: Semaphore,
    calls: AtomicUsize,
    in_flight: AtomicUsize,
}

impl Summaries {
    fn new(inner: Arc<MockChat>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            // A name of its own: the model limiter is shared by name, and tests run side by side.
            name: format!("beside-{}", NEXT.fetch_add(1, Ordering::SeqCst)),
            held: std::sync::atomic::AtomicBool::new(false),
            permits: Semaphore::new(0),
            calls: AtomicUsize::new(0),
            in_flight: AtomicUsize::new(0),
        })
    }

    fn hold(&self) {
        self.held.store(true, Ordering::SeqCst);
    }

    fn release(&self) {
        self.held.store(false, Ordering::SeqCst);
        self.permits.add_permits(10_000);
    }

    fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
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
        let prompt = request.messages[0].content.clone();
        if self.held.load(Ordering::SeqCst) {
            self.in_flight.fetch_add(1, Ordering::SeqCst);
            self.permits.acquire().await.unwrap().forget();
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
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

// ---------------------------------------------------------------- the queue

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Rules {
    /// The memory queue as it is.
    Queue,
    /// The new leases without the rules: the memory queue's `next_for_at` for both.
    Naive,
    /// Neither new lease: the trait's defaults.
    Legacy,
}

#[derive(Default)]
struct Track {
    /// Leased now: id -> (kind, tenant).
    live: BTreeMap<u64, (&'static str, TenantId)>,
    /// Every lease and end, in order: `lease:kind`, `done:kind`, `failed:kind`, `abandon:kind`.
    events: Vec<String>,
    /// The kinds leased while a refresh of their tenant was leased.
    beside_refresh: Vec<&'static str>,
    /// The most refreshes of one tenant leased at once.
    peak_refreshes: usize,
    /// A refresh and an erasure job of one tenant leased at once, at any moment.
    refresh_with_erasure: bool,
    beats: BTreeMap<u64, usize>,
}

/// A memory queue that records what is leased and when it ends, and asks for heartbeats.
struct Tracked {
    inner: MemoryQueue,
    rules: Rules,
    track: Mutex<Track>,
    beat: Notify,
}

impl Tracked {
    fn new(rules: Rules) -> Arc<Self> {
        Arc::new(Self {
            inner: MemoryQueue::new(),
            rules,
            track: Mutex::default(),
            beat: Notify::new(),
        })
    }

    fn leased(&self, job: Option<QueuedJob>) -> Option<QueuedJob> {
        let job = job?;
        let mut t = self.track.lock().unwrap();
        let (kind, tenant) = (job.job.kind(), job.job.tenant());
        let refreshes = t
            .live
            .values()
            .filter(|(k, tn)| *tn == tenant && k.starts_with("pack_refresh"))
            .count();
        let erasing = t
            .live
            .values()
            .any(|(k, tn)| *tn == tenant && matches!(*k, "settle" | "purge_erased"));
        if refreshes > 0 && !job.job.is_pack_refresh() {
            t.beside_refresh.push(kind);
        }
        t.live.insert(job.id, (kind, tenant));
        let now = t
            .live
            .values()
            .filter(|(k, tn)| *tn == tenant && k.starts_with("pack_refresh"))
            .count();
        t.peak_refreshes = t.peak_refreshes.max(now);
        let erasing_now = erasing || job.job.is_erasure();
        if now > 0 && erasing_now {
            t.refresh_with_erasure = true;
        }
        t.events.push(format!("lease:{kind}"));
        Some(job)
    }

    fn ended(&self, id: u64, how: &str) {
        let mut t = self.track.lock().unwrap();
        if let Some((kind, _)) = t.live.remove(&id) {
            t.events.push(format!("{how}:{kind}"));
        }
    }

    fn events(&self) -> Vec<String> {
        self.track.lock().unwrap().events.clone()
    }

    fn has(&self, event: &str) -> bool {
        self.events().iter().any(|e| e == event)
    }

    fn position(&self, event: &str) -> usize {
        self.events()
            .iter()
            .position(|e| e == event)
            .unwrap_or_else(|| panic!("no {event} in {:?}", self.events()))
    }

    fn live_refreshes(&self) -> usize {
        self.track
            .lock()
            .unwrap()
            .live
            .values()
            .filter(|(k, _)| k.starts_with("pack_refresh"))
            .count()
    }

    fn beats_of_a_refresh(&self) -> usize {
        let t = self.track.lock().unwrap();
        t.live
            .iter()
            .filter(|(_, (k, _))| k.starts_with("pack_refresh"))
            .map(|(id, _)| t.beats.get(id).copied().unwrap_or(0))
            .max()
            .unwrap_or(0)
    }
}

#[async_trait]
impl JobQueue for Tracked {
    async fn enqueue(&self, job: Job) -> Result<u64, QueueError> {
        self.inner.enqueue(job).await
    }
    async fn enqueue_once(&self, job: Job) -> Result<Enqueued, QueueError> {
        self.inner.enqueue_once(job).await
    }
    async fn next(&self) -> Option<QueuedJob> {
        self.leased(self.inner.next().await)
    }
    async fn next_for(&self, tenants: &[TenantId]) -> Option<QueuedJob> {
        self.leased(self.inner.next_for(tenants).await)
    }
    async fn next_for_at(&self, tenants: &[TenantId], now: DateTime<Utc>) -> Option<QueuedJob> {
        self.leased(self.inner.next_for_at(tenants, now).await)
    }
    async fn next_lane_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        let job = match self.rules {
            Rules::Queue => self.inner.next_lane_for_at(tenants, now).await,
            Rules::Naive | Rules::Legacy => self.inner.next_for_at(tenants, now).await,
        };
        self.leased(job)
    }
    async fn next_refresh_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        let job = match self.rules {
            Rules::Queue => self.inner.next_refresh_for_at(tenants, now).await,
            Rules::Legacy => None,
            Rules::Naive => {
                let job = self.inner.next_for_at(tenants, now).await?;
                if !job.job.is_pack_refresh() {
                    self.inner.abandon(job.id);
                    return None;
                }
                Some(job)
            }
        };
        self.leased(job)
    }
    async fn done(&self, id: u64) {
        self.inner.done(id).await;
        self.ended(id, "done");
    }
    async fn failed(&self, id: u64, error: String) {
        self.inner.failed(id, error).await;
        self.ended(id, "failed");
    }
    async fn dead(&self) -> Vec<(QueuedJob, String)> {
        self.inner.dead().await
    }
    async fn pending(&self) -> usize {
        self.inner.pending().await
    }
    async fn unfinished(&self) -> Vec<QueuedJob> {
        self.inner.unfinished().await
    }
    async fn has_unfinished(&self, tenant: TenantId) -> bool {
        self.inner.has_unfinished(tenant).await
    }
    async fn has_unfinished_due(&self, tenant: TenantId, now: DateTime<Utc>) -> bool {
        self.inner.has_unfinished_due(tenant, now).await
    }
    async fn take_waiting(
        &self,
        tenant: TenantId,
        max: usize,
        pick: &(dyn for<'j> Fn(&'j Job) -> bool + Send + Sync),
    ) -> Vec<QueuedJob> {
        let taken = self.inner.take_waiting(tenant, max, pick).await;
        taken
            .into_iter()
            .filter_map(|j| self.leased(Some(j)))
            .collect()
    }
    fn abandon(&self, id: u64) {
        self.inner.abandon(id);
        self.ended(id, "abandon");
    }
    async fn heartbeat(&self, id: u64) {
        *self.track.lock().unwrap().beats.entry(id).or_default() += 1;
        self.beat.notify_waiters();
    }
    fn heartbeat_every(&self) -> Option<Duration> {
        Some(Duration::from_millis(1))
    }
}

// ---------------------------------------------------------------- the world

fn no_waiting() -> JobRetry {
    JobRetry {
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        ..JobRetry::default()
    }
}

fn at(seconds: i64) -> DateTime<Utc> {
    ts() + chrono::Duration::seconds(seconds)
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

/// Lets everything that can run, run: the task yields this many times.
async fn settle_down() {
    for _ in 0..300 {
        tokio::task::yield_now().await;
    }
}

/// Drain passes that are polled together, as a server's several drains would be. A pass that
/// ends is remembered; the others go on.
#[derive(Default)]
struct Drains<'a> {
    running: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = usize> + 'a>>>,
    ran: usize,
}

impl<'a> Drains<'a> {
    fn add(&mut self, drain: impl std::future::Future<Output = usize> + 'a) {
        self.running.push(Box::pin(drain));
    }

    fn poll(&mut self, cx: &mut std::task::Context<'_>) {
        let mut ran = 0;
        self.running.retain_mut(|d| match d.as_mut().poll(cx) {
            std::task::Poll::Ready(n) => {
                ran += n;
                false
            }
            std::task::Poll::Pending => true,
        });
        self.ran += ran;
    }

    /// Polls the passes until `cond` is ready.
    async fn until(&mut self, cond: impl std::future::Future<Output = ()>) {
        let mut cond = std::pin::pin!(cond);
        std::future::poll_fn(|cx| {
            self.poll(cx);
            cond.as_mut().poll(cx)
        })
        .await
    }

    /// Polls the passes while the task yields many times.
    async fn settle(&mut self) {
        self.until(settle_down()).await;
    }

    /// Polls the passes until each has ended; the jobs they ran in all.
    async fn finish(mut self) -> usize {
        std::future::poll_fn(|cx| {
            self.poll(cx);
            if self.running.is_empty() {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
        self.ran
    }
}

struct World {
    e: Env,
    t: T,
    model: Arc<Summaries>,
    queue: Arc<Tracked>,
    worker: Worker,
}

async fn world(rules: Rules) -> World {
    let mut e = env();
    let model = Summaries::new(e.chat.clone());
    e.models = ModelSet::offline(model.clone());
    let queue = Tracked::new(rules);
    e.rt = e
        .runtime_with_queue(queue.clone())
        .with_job_retry(no_waiting())
        .with_pack_refresh_delay(Duration::from_secs(DELAY));
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone());
    World {
        e,
        t,
        model,
        queue,
        worker,
    }
}

impl World {
    /// Queues an `Ingest` of one new source of `t` that says `statement` about Acme.
    async fn queue_save(&self, t: &T, predicate: &str, statement: &str) {
        let src = t.source(statement, None).await;
        self.e.script_ok(extraction(vec![acme_claim(
            predicate, statement, statement, 1,
        )]));
        self.queue
            .enqueue(Job::Ingest {
                tenant: t.id(),
                sources: vec![src],
                cause: Cause::Human,
            })
            .await
            .unwrap();
    }

    /// One save, run at `now`; it leaves one refresh due `DELAY` later.
    async fn save(&self, predicate: &str, statement: &str, now: DateTime<Utc>) {
        self.queue_save(&self.t, predicate, statement).await;
        self.worker.run_until_idle(now).await;
    }

    async fn head(&self) -> CommitId {
        self.t
            .store()
            .resolve(&self.t.sys(), &Ref::main())
            .await
            .unwrap()
    }

    async fn refresh_jobs(&self) -> Vec<QueuedJob> {
        self.queue
            .unfinished()
            .await
            .into_iter()
            .filter(|q| q.job.is_pack_refresh())
            .collect()
    }

    async fn dead_is_empty(&self) {
        assert!(
            self.queue.dead().await.is_empty(),
            "{:?}",
            self.queue.dead().await
        );
    }

    /// Whether any job but a refresh of `t` is still queued or leased.
    async fn lane_work_left(&self, t: &T) -> bool {
        self.queue
            .unfinished()
            .await
            .iter()
            .any(|q| q.job.tenant() == t.id() && !q.job.is_pack_refresh())
    }
}

// ---------------------------------------------------------------- tests

#[tokio::test]
async fn an_ingest_runs_to_its_end_while_the_refresh_waits_and_the_next_refresh_catches_up() {
    for rules in MODES {
        let w = world(rules).await;
        w.save("payment_terms", "Acme pays net 30", at(0)).await;
        assert_eq!(w.refresh_jobs().await.len(), 1);
        w.model.hold();
        w.queue_save(&w.t, "renewal", "Acme renews in May").await;

        let mut drain = Box::pin(w.worker.run_until_idle(at(DELAY as i64)));
        let ingested = async {
            loop {
                if w.model.in_flight() > 0
                    && w.t.claims().await.len() == 2
                    && !w.lane_work_left(&w.t).await
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        };
        tokio::select! {
            _ = &mut drain => panic!("{rules:?}: the drain ended while the model was held"),
            _ = ingested => {}
        }
        // The ingest is done and stored while the refresh still waits for its summaries,
        // leased and not in the lane.
        assert_eq!(w.queue.live_refreshes(), 1, "{rules:?}");
        assert!(w.queue.has("done:ingest"), "{rules:?}");
        assert!(!w.queue.has("done:pack_refresh"), "{rules:?}");
        assert!(
            w.queue
                .track
                .lock()
                .unwrap()
                .beside_refresh
                .contains(&"ingest"),
            "{rules:?}: the ingest was leased while the refresh was"
        );
        // The drain is not idle: the refresh it started has not ended.
        tokio::select! {
            biased;
            _ = &mut drain => panic!("{rules:?}: idle with a refresh running"),
            _ = settle_down() => {}
        }

        w.model.release();
        let ran = drain.await;
        assert_eq!(ran, 2, "{rules:?}: the refresh and the ingest");
        w.dead_is_empty().await;
        assert_eq!(w.queue.live_refreshes(), 0);
        // The refresh was planned before or after the ingest committed: a pack cites one claim
        // or both, never anything else; and the save queued the refresh that covers the rest.
        let packs = w.t.all::<Pack>().await;
        assert!(!packs.is_empty());
        assert!(
            packs
                .iter()
                .all(|p| (1..=2).contains(&p.value.citations.len())),
            "{rules:?}"
        );
        let jobs = w.refresh_jobs().await;
        assert_eq!(jobs.len(), 1, "{rules:?}");
        assert!(
            matches!(&jobs[0].job, Job::PackRefresh { due, .. } if *due == at(2 * DELAY as i64)),
            "{rules:?}: {:?}",
            jobs[0].job
        );

        // That refresh brings every pack up to date.
        w.worker.run_until_idle(at(2 * DELAY as i64)).await;
        w.dead_is_empty().await;
        assert!(w.refresh_jobs().await.is_empty());
        for p in w.t.all::<Pack>().await {
            assert_eq!(
                p.value.citations.len(),
                2,
                "{rules:?}: {:?}",
                p.value.target
            );
        }
        assert_eq!(w.queue.track.lock().unwrap().peak_refreshes, 1);
    }
}

#[tokio::test]
async fn two_due_refreshes_of_one_tenant_never_run_at_once() {
    for rules in MODES {
        let w = world(rules).await;
        w.save("payment_terms", "Acme pays net 30", at(0)).await;
        // A second refresh of the tenant, the other kind word, due now as well.
        w.queue
            .enqueue(Job::PackRefresh {
                tenant: w.t.id(),
                after: w.head().await,
                due: at(0),
                generation: 1,
            })
            .await
            .unwrap();
        assert_eq!(w.refresh_jobs().await.len(), 2);
        w.model.hold();

        // Three drains of one process.
        let (second, third) = (Worker::new(w.e.rt.clone()), Worker::new(w.e.rt.clone()));
        let mut drains = Drains::default();
        drains.add(w.worker.run_until_idle(at(DELAY as i64)));
        drains.add(second.run_until_idle(at(DELAY as i64)));
        drains.add(third.run_until_idle(at(DELAY as i64)));
        drains
            .until(until("a summary waits", || w.model.in_flight() > 0))
            .await;
        drains.settle().await;
        if rules == Rules::Queue {
            // The queue leases one. A queue without the rules may lease the second one too; it
            // then waits in this process for the first to end (the slot), which the summaries
            // asked for below show.
            assert_eq!(w.queue.live_refreshes(), 1, "{rules:?}");
        }
        assert!(!w.queue.has("done:pack_refresh"));
        w.model.release();
        assert_eq!(drains.finish().await, 2, "{rules:?}: each refresh ran once");
        w.dead_is_empty().await;
        assert!(w.refresh_jobs().await.is_empty());
        // One summary a pack in all: the second refresh found the packs current. Two that ran
        // together would each have asked for every pack.
        let packs = w.t.all::<Pack>().await;
        assert_eq!(w.model.calls(), packs.len(), "{rules:?}");
        if rules == Rules::Queue {
            assert_eq!(w.queue.track.lock().unwrap().peak_refreshes, 1);
        }
    }
}

#[tokio::test]
async fn an_erasing_job_queued_while_a_refresh_runs_starts_only_after_it() {
    for rules in MODES {
        let w = world(rules).await;
        w.save("payment_terms", "Acme pays net 30", at(0)).await;
        w.model.hold();
        let second = Worker::new(w.e.rt.clone());
        let mut drains = Drains::default();
        drains.add(w.worker.run_until_idle(at(DELAY as i64)));
        drains
            .until(until("the refresh waits for a summary", || {
                w.model.in_flight() > 0
            }))
            .await;
        assert_eq!(w.queue.live_refreshes(), 1);

        // A purge is queued now, and a second drain looks for work.
        w.queue
            .enqueue(Job::PurgeErased { tenant: w.t.id() })
            .await
            .unwrap();
        drains.add(second.run_until_idle(at(DELAY as i64)));
        drains.settle().await;
        assert!(
            !w.queue.has("done:purge_erased"),
            "{rules:?}: the purge ran beside the refresh"
        );
        if rules == Rules::Queue {
            // Without the rules the queue may lease the purge; it waits for the refresh in
            // this process.
            assert!(!w.queue.track.lock().unwrap().refresh_with_erasure);
        }

        w.model.release();
        assert!(drains.finish().await >= 2, "{rules:?}");
        w.dead_is_empty().await;
        assert!(
            w.queue.position("done:pack_refresh") < w.queue.position("done:purge_erased"),
            "{rules:?}: {:?}",
            w.queue.events()
        );
    }
}

#[tokio::test]
async fn a_refresh_does_not_start_while_an_erasing_job_runs() {
    for rules in MODES {
        let w = world(rules).await;
        w.save("payment_terms", "Acme pays net 30", at(0)).await;
        // The commit that wrote the claim.
        let claim: NodeId = w.t.claims().await[0].value.id.into();
        let store = w.t.store();
        let log = store.log(&w.t.sys(), &Ref::main(), 100).await.unwrap();
        let commit = log
            .iter()
            .find(|c| c.changed_nodes.contains(&claim))
            .unwrap()
            .id
            .clone();
        // An erasing job that is slow: settling that commit rebuilds the packs it made stale,
        // which asks the (held) model for summaries.
        w.model.hold();
        w.queue
            .enqueue(Job::Settle {
                tenant: w.t.id(),
                commit,
            })
            .await
            .unwrap();
        let mut d1 = Box::pin(w.worker.run_until_idle(at(0)));
        tokio::select! {
            _ = &mut d1 => panic!("{rules:?}: ended"),
            _ = until("the settle waits for a summary", || w.model.in_flight() > 0) => {}
        }
        assert!(w.queue.has("lease:settle"));
        let calls = w.model.calls();

        // The refresh is due now. A second drain does not start it.
        let second = Worker::new(w.e.rt.clone());
        let mut d2 = Box::pin(second.run_until_idle(at(DELAY as i64)));
        tokio::select! {
            biased;
            _ = &mut d1 => panic!("{rules:?}: d1 ended while the model was held"),
            n = &mut d2 => assert_eq!(n, 0, "{rules:?}"),
            _ = settle_down() => panic!("{rules:?}: the second drain should have found nothing"),
        }
        assert!(
            !w.queue.has("lease:pack_refresh"),
            "{rules:?}: a refresh started beside the settle"
        );
        assert_eq!(w.model.calls(), calls);
        assert_eq!(w.refresh_jobs().await.len(), 1);

        w.model.release();
        let n = d1.await;
        assert!(n >= 1);
        w.dead_is_empty().await;
        // Once the settle is over, the refresh runs.
        w.worker.run_until_idle(at(DELAY as i64)).await;
        assert!(w.queue.has("done:pack_refresh"), "{rules:?}");
        assert!(w.queue.position("done:settle") < w.queue.position("lease:pack_refresh"));
        assert!(!w.queue.track.lock().unwrap().refresh_with_erasure);
    }
}

#[tokio::test]
async fn another_tenants_jobs_are_unaffected() {
    for rules in MODES {
        let w = world(rules).await;
        let other = w.e.tenant("beta-co").await;
        w.save("payment_terms", "Acme pays net 30", at(0)).await;
        w.model.hold();
        w.queue_save(&other, "renewal", "Acme renews in May").await;
        w.queue
            .enqueue(Job::PurgeErased { tenant: other.id() })
            .await
            .unwrap();

        let mut drain = Box::pin(w.worker.run_until_idle(at(DELAY as i64)));
        let finished = async {
            loop {
                if w.model.in_flight() > 0
                    && other.claims().await.len() == 1
                    && !w.lane_work_left(&other).await
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        };
        tokio::select! {
            _ = &mut drain => panic!("{rules:?}: ended"),
            _ = finished => {}
        }
        // The other tenant's ingest and its purge are done while tenant A's refresh waits.
        assert!(w.queue.has("done:ingest"));
        assert!(w.queue.has("done:purge_erased"), "{rules:?}");
        assert_eq!(w.queue.live_refreshes(), 1);
        assert!(!w.queue.has("done:pack_refresh"));
        w.model.release();
        drain.await;
        w.dead_is_empty().await;
        assert!(!w.t.all::<Pack>().await.is_empty());
    }
}

#[tokio::test]
async fn run_until_idle_returns_only_after_the_refresh_it_started_has_ended() {
    for rules in MODES {
        let w = world(rules).await;
        w.save("payment_terms", "Acme pays net 30", at(0)).await;
        w.model.hold();
        let mut drain = Box::pin(w.worker.run_until_idle(at(DELAY as i64)));
        tokio::select! {
            _ = &mut drain => panic!("{rules:?}: ended"),
            _ = until("a summary waits", || w.model.in_flight() > 0) => {}
        }
        // No lane job is left, only the refresh runs: the drain is not idle.
        assert!(!w.lane_work_left(&w.t).await);
        tokio::select! {
            biased;
            _ = &mut drain => panic!("{rules:?}: idle while the refresh runs"),
            _ = settle_down() => {}
        }
        assert!(w.t.all::<Pack>().await.is_empty());
        w.model.release();
        assert_eq!(drain.await, 1);
        assert!(!w.t.all::<Pack>().await.is_empty());
        assert_eq!(w.queue.live_refreshes(), 0);
        assert!(w.refresh_jobs().await.is_empty());
        // `run_once` runs a due refresh to its end as well.
        w.save("renewal", "Acme renews in May", at(DELAY as i64))
            .await;
        assert!(w.worker.run_once(at(2 * DELAY as i64)).await);
        assert!(w.refresh_jobs().await.is_empty());
        for p in w.t.all::<Pack>().await {
            assert_eq!(p.value.citations.len(), 2);
        }
    }
}

#[tokio::test]
async fn a_dropped_drain_gives_a_running_refresh_back_to_the_queue() {
    for rules in MODES {
        let w = world(rules).await;
        w.save("payment_terms", "Acme pays net 30", at(0)).await;
        w.model.hold();
        let mut drain = Box::pin(w.worker.run_until_idle(at(DELAY as i64)));
        tokio::select! {
            _ = &mut drain => panic!("{rules:?}: ended"),
            _ = until("a summary waits", || w.model.in_flight() > 0) => {}
        }
        assert_eq!(w.queue.live_refreshes(), 1);
        drop(drain);
        // Back in the queue at once, not leased, attempts unchanged; the slot is free.
        assert_eq!(w.queue.live_refreshes(), 0, "{rules:?}");
        assert!(w.queue.has("abandon:pack_refresh"));
        let jobs = w.refresh_jobs().await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].attempts, 0);
        assert_eq!(w.queue.pending().await, 1);
        assert!(w.queue.dead().await.is_empty());

        // A new drain takes it up and finishes the work.
        w.model.release();
        assert_eq!(w.worker.run_until_idle(at(DELAY as i64)).await, 1);
        assert!(w.refresh_jobs().await.is_empty());
        assert!(!w.t.all::<Pack>().await.is_empty());
        w.dead_is_empty().await;
    }
}

#[tokio::test]
async fn a_refresh_outside_the_lane_keeps_its_lease_alive() {
    for rules in MODES {
        let w = world(rules).await;
        w.save("payment_terms", "Acme pays net 30", at(0)).await;
        w.model.hold();
        let mut drain = Box::pin(w.worker.run_until_idle(at(DELAY as i64)));
        let beating = async {
            loop {
                let seen = w.queue.beat.notified();
                if w.queue.beats_of_a_refresh() >= 2 {
                    break;
                }
                seen.await;
            }
        };
        tokio::select! {
            _ = &mut drain => panic!("{rules:?}: ended"),
            _ = beating => {}
        }
        assert!(w.queue.beats_of_a_refresh() >= 2, "{rules:?}");
        w.model.release();
        drain.await;
        w.dead_is_empty().await;
    }
}

#[tokio::test]
async fn a_refresh_commits_only_pack_nodes_and_no_edge_and_lane_jobs_may_pass_it() {
    use ko_conflict::repin::{PACK_TYPE, only_adds_unread};
    assert_eq!(PACK_TYPE, <Pack as KernelType>::TYPE);

    let w = world(Rules::Queue).await;
    w.save("payment_terms", "Acme pays net 30", at(0)).await;
    let before = w.head().await;
    w.worker.run_until_idle(at(DELAY as i64)).await;
    w.dead_is_empty().await;
    let after = w.head().await;
    assert_ne!(before, after);

    let store = w.t.store();
    let sys = w.t.sys();
    let log = store.log(&sys, &Ref::main(), 100).await.unwrap();
    let commits: Vec<_> = log.iter().take_while(|c| c.id != before).collect();
    assert!(!commits.is_empty());
    for commit in &commits {
        assert!(commit.changed_edges.is_empty(), "{:?}", commit.meta.message);
        for id in &commit.changed_nodes {
            let node = store
                .get_node(&sys, &Ref::Commit(commit.id.clone()), *id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(node.ty.as_str(), PACK_TYPE, "{:?}", commit.meta.message);
        }
    }
    // So an ingest that planned at `before` may write its result again on `after`.
    let claims: std::collections::BTreeSet<NodeId> =
        w.t.claims()
            .await
            .iter()
            .map(|c| c.value.id.into())
            .collect();
    assert!(
        only_adds_unread(&*store, &sys, &before, &after, &claims)
            .await
            .unwrap()
    );
}

// Keeps the helper imports honest when a mode is trimmed from `MODES`.
#[allow(dead_code)]
fn _uses(_: &QueueError, _: &Notify) {}
