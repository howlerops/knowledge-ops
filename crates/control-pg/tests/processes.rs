//! Spec 0070: what two server processes on one database rely on from the queue.
#![allow(clippy::unwrap_used)]

mod common;
use common::TestDb;

use std::collections::BTreeSet;
use std::time::Duration;

use ko_control_pg::{JsonJobQueue, PgQueue};
use ko_kernel::TenantId;
use serde_json::{Value, json};

fn job(n: u32) -> Value {
    json!({ "Tick": { "n": n } })
}

#[tokio::test]
async fn a_job_whose_worker_died_is_taken_again_after_its_lease() {
    let Some(db) = TestDb::migrated("a_job_whose_worker_died_is_taken_again_after_its_lease").await
    else {
        return;
    };
    let t = TenantId::new();
    // Process one leases a job; its lease has run out (zero) when it dies, with its
    // connections. Process two, on its own pool, never sees the job while a lease is live.
    let dying_pool = db.reconnect().await;
    let one = PgQueue::with_lease(dying_pool.clone(), Duration::ZERO);
    let id = one.enqueue(t, job(1)).await.unwrap();
    let live = PgQueue::with_lease(db.pool.clone(), Duration::from_secs(3600));
    let other = live.enqueue(t, job(2)).await.unwrap();
    let held = one.next().await.unwrap().unwrap();
    assert_eq!((held.id, held.attempts), (id, 0));
    // Process one dies without reporting done or failed.
    dying_pool.close().await;

    // Process two takes the job again after the lease: the lease expiry counts as an attempt.
    let two = PgQueue::with_lease(db.pool.clone(), Duration::from_secs(3600));
    let again = two.next().await.unwrap().unwrap();
    assert_eq!((again.id, again.attempts), (id, 1));
    assert_eq!(again.job, job(1));
    // Now its lease is live: nobody else gets it, the other job is still there.
    let next = two.next().await.unwrap().unwrap();
    assert_eq!(next.id, other);
    assert!(two.next().await.unwrap().is_none());
    two.done(id).await.unwrap();
    two.done(other).await.unwrap();
    assert!(two.unfinished().await.unwrap().is_empty());
    db.cleanup().await;
}

#[tokio::test]
async fn each_job_is_leased_by_exactly_one_of_two_processes() {
    let Some(db) = TestDb::migrated("each_job_is_leased_by_exactly_one_of_two_processes").await
    else {
        return;
    };
    let t = TenantId::new();
    let queues = [
        PgQueue::new(db.pool.clone()),
        PgQueue::new(db.reconnect().await),
    ];
    let mut queued = BTreeSet::new();
    for n in 0..40 {
        queued.insert(queues[0].enqueue(t, job(n)).await.unwrap());
    }
    let mut tasks = Vec::new();
    for n in 0..8 {
        let q = queues[n % 2].clone();
        tasks.push(tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(j) = q.next().await.unwrap() {
                got.push(j.id);
            }
            got
        }));
    }
    let mut seen = Vec::new();
    for t in tasks {
        seen.extend(t.await.unwrap());
    }
    assert_eq!(seen.len(), queued.len(), "no job leased twice");
    assert_eq!(seen.into_iter().collect::<BTreeSet<_>>(), queued);
    db.cleanup().await;
}

#[tokio::test]
async fn unfinished_lists_waiting_and_leased_jobs_but_not_done_or_dead_ones() {
    let Some(db) =
        TestDb::migrated("unfinished_lists_waiting_and_leased_jobs_but_not_done_or_dead_ones")
            .await
    else {
        return;
    };
    let t = TenantId::new();
    let q = PgQueue::with_lease(db.pool.clone(), Duration::from_secs(3600));
    assert!(q.unfinished().await.unwrap().is_empty());
    let a = q.enqueue(t, job(1)).await.unwrap();
    let b = q.enqueue(t, job(2)).await.unwrap();
    let c = q.enqueue(t, job(3)).await.unwrap();
    let ids = |v: Vec<ko_control_pg::QueuedValue>| v.into_iter().map(|j| j.id).collect::<Vec<_>>();
    assert_eq!(ids(q.unfinished().await.unwrap()), vec![a, b, c]);

    // Leased is still unfinished, and is not "pending".
    assert_eq!(q.next().await.unwrap().unwrap().id, a);
    assert_eq!(ids(q.unfinished().await.unwrap()), vec![a, b, c]);
    assert_eq!(q.pending().await.unwrap(), 2);
    // A job seen by one process is seen by another.
    let other = PgQueue::new(db.reconnect().await);
    assert_eq!(ids(other.unfinished().await.unwrap()), vec![a, b, c]);

    // Done leaves; dead (after its attempts) leaves; the payload and tenant survive.
    q.done(a).await.unwrap();
    let mut failures = 0;
    while failures < ko_control_pg::MAX_ATTEMPTS {
        // `c` is leased on the way (a live lease: it stays unfinished); `b` is failed.
        let leased = q.next().await.unwrap().unwrap();
        if leased.id == b {
            q.failed(b, "no".into()).await.unwrap();
            failures += 1;
        }
    }
    let left = q.unfinished().await.unwrap();
    assert_eq!(ids(left.clone()), vec![c]);
    assert_eq!((left[0].tenant, left[0].job.clone()), (t, job(3)));
    db.cleanup().await;
}

/// Spec 0075: a process leases only the jobs of tenants it serves; the others keep their place,
/// their state and their attempt count, and an expired lease on one is not taken over either.
#[tokio::test]
async fn a_lease_is_limited_to_the_tenants_the_caller_serves() {
    let Some(db) = TestDb::migrated("a_lease_is_limited_to_the_tenants_the_caller_serves").await
    else {
        return;
    };
    let (mine, theirs) = (TenantId::new(), TenantId::new());
    let q = PgQueue::with_lease(db.pool.clone(), Duration::ZERO);
    let first = q.enqueue(theirs, job(1)).await.unwrap();
    let second = q.enqueue(mine, job(2)).await.unwrap();
    let third = q.enqueue(theirs, job(3)).await.unwrap();

    // Nothing is served: nothing leased.
    assert!(q.next_for(&[]).await.unwrap().is_none());
    // The oldest job is theirs, but the caller gets its own.
    let got = q.next_for(&[mine]).await.unwrap().unwrap();
    assert_eq!((got.id, got.tenant, got.attempts), (second, mine, 0));
    assert!(q.next_for(&[]).await.unwrap().is_none());
    // The lease on `second` has already run out (zero), and taking it over counts an attempt;
    // while theirs are never touched, however often the caller asks.
    let again = q.next_for(&[mine]).await.unwrap().unwrap();
    assert_eq!((again.id, again.attempts), (second, 1));
    let waiting = q.waiting_outside(&[mine]).await.unwrap();
    assert_eq!(
        waiting
            .iter()
            .map(|j| (j.id, j.attempts))
            .collect::<Vec<_>>(),
        vec![(first, 0), (third, 0)]
    );
    // Waiting for others is not the same as dead.
    assert!(q.dead().await.unwrap().is_empty());
    // Unfiltered `next` still sees everything (the single-process path).
    let any = q.next().await.unwrap().unwrap();
    assert_eq!(any.id, first);
    db.cleanup().await;
}
