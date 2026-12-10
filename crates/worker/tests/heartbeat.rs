#![allow(clippy::unwrap_used)]
//! Spec 0111: a runner renews the lease of a job it is working on, and stops when the job ends
//! or the runner is dropped. Nothing sleeps: the job ends (`done`) only after the queue has seen
//! the beats, and the beat period is the queue's (a millisecond here), never waited for.
mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use ko_kernel::*;
use ko_worker::{Job, JobQueue, MemoryQueue, QueueError, QueuedJob, Worker};
use tokio::sync::Notify;

/// A `MemoryQueue` that asks for a heartbeat and counts them. `done` waits for `wait_for`
/// beats first, so the job is certainly still leased while they arrive.
struct BeatQueue {
    inner: MemoryQueue,
    beats: AtomicUsize,
    changed: Notify,
    wait_for: usize,
}

impl BeatQueue {
    fn new(wait_for: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: MemoryQueue::new(),
            beats: AtomicUsize::new(0),
            changed: Notify::new(),
            wait_for,
        })
    }
}

#[async_trait]
impl JobQueue for BeatQueue {
    async fn enqueue(&self, job: Job) -> Result<u64, QueueError> {
        self.inner.enqueue(job).await
    }
    async fn next(&self) -> Option<QueuedJob> {
        self.inner.next().await
    }
    async fn next_for(&self, tenants: &[TenantId]) -> Option<QueuedJob> {
        self.inner.next_for(tenants).await
    }
    async fn done(&self, id: u64) {
        while self.beats.load(Ordering::SeqCst) < self.wait_for {
            let seen = self.changed.notified();
            if self.beats.load(Ordering::SeqCst) >= self.wait_for {
                break;
            }
            seen.await;
        }
        self.inner.done(id).await;
    }
    async fn failed(&self, id: u64, error: String) {
        self.inner.failed(id, error).await;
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
    fn abandon(&self, id: u64) {
        self.inner.abandon(id);
    }
    async fn heartbeat(&self, _id: u64) {
        self.beats.fetch_add(1, Ordering::SeqCst);
        self.changed.notify_waiters();
    }
    fn heartbeat_every(&self) -> Option<Duration> {
        Some(Duration::from_millis(1))
    }
}

fn env_over(queue: Arc<BeatQueue>) -> Env {
    let mut e = env();
    e.rt = e.runtime_with_queue(queue.clone());
    e
}

#[tokio::test]
async fn a_running_job_renews_its_lease_and_stops_when_it_is_done() {
    let queue = BeatQueue::new(3);
    let e = env_over(queue.clone());
    let t = e.tenant("acme-co").await;
    queue
        .enqueue(Job::FindGaps { tenant: t.id() })
        .await
        .unwrap();
    assert!(Worker::new(e.rt.clone()).run_once(ts()).await);
    let at_done = queue.beats.load(Ordering::SeqCst);
    assert!(at_done >= 3, "the job was leased for at least three beats");
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        queue.beats.load(Ordering::SeqCst),
        at_done,
        "no beat after the job ended"
    );
}

#[tokio::test]
async fn a_dropped_runner_stops_beating_and_gives_the_job_back() {
    let queue = BeatQueue::new(usize::MAX);
    let e = env_over(queue.clone());
    let t = e.tenant("acme-co").await;
    let id = queue
        .enqueue(Job::FindGaps { tenant: t.id() })
        .await
        .unwrap();
    let worker = Worker::new(e.rt.clone());
    let runner = tokio::spawn(async move { worker.run_once(ts()).await });
    // Held: `done` waits for beats that stop being counted once we say so; wait for two.
    while queue.beats.load(Ordering::SeqCst) < 2 {
        let seen = queue.changed.notified();
        if queue.beats.load(Ordering::SeqCst) >= 2 {
            break;
        }
        seen.await;
    }
    runner.abort();
    assert!(runner.await.unwrap_err().is_cancelled());
    let after_drop = queue.beats.load(Ordering::SeqCst);
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert_eq!(queue.beats.load(Ordering::SeqCst), after_drop);
    let back = queue.unfinished().await;
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].id, id);
    assert_eq!(back[0].attempts, 0);
    assert_eq!(queue.pending().await, 1, "leasable again");
}
