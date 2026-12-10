#![allow(clippy::unwrap_used)]
//! Spec 0111: `take_waiting`, `abandon` and the lease heartbeat of the Postgres queue.
//! Skipped (with a message) when `KO_TEST_DATABASE_URL` is not set, like the other queue tests.
//! Time is the database's: a test moves a lease into the past with SQL instead of waiting.

mod common;
use common::TestDb;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ko_control_pg::{DEFAULT_LEASE, JsonJobQueue, PgQueue};
use ko_kernel::TenantId;
use serde_json::{Value, json};

fn job(kind: &str, n: u32) -> Value {
    json!({ kind: { "n": n } })
}

fn is_ingest(v: &Value) -> bool {
    v.get("Ingest").is_some()
}

/// Moves every lease `secs` seconds closer to its end (as if that much time had passed).
async fn age_leases(db: &TestDb, secs: i64) {
    sqlx::query(
        "UPDATE jobs SET lease_expires_at = lease_expires_at - ($1::float8 * interval '1 second')
         WHERE state = 'leased'",
    )
    .bind(secs as f64)
    .execute(&db.pool)
    .await
    .unwrap();
}

#[test]
fn the_default_lease_is_short_and_the_heartbeat_a_third_of_it() {
    assert_eq!(DEFAULT_LEASE, Duration::from_secs(30));
}

#[tokio::test]
async fn take_waiting_leases_the_picked_tenants_matching_jobs_in_order() {
    let Some(db) =
        TestDb::migrated("take_waiting_leases_the_picked_tenants_matching_jobs_in_order").await
    else {
        return;
    };
    let q = PgQueue::with_lease(db.pool.clone(), Duration::from_secs(3600));
    let (a, b) = (TenantId::new(), TenantId::new());
    let lead = q.enqueue(a, job("Ingest", 0)).await.unwrap();
    let other_tenant = q.enqueue(b, job("Ingest", 1)).await.unwrap();
    let gaps = q.enqueue(a, job("FindGaps", 2)).await.unwrap();
    let i3 = q.enqueue(a, job("Ingest", 3)).await.unwrap();
    let i4 = q.enqueue(a, job("Ingest", 4)).await.unwrap();
    let i5 = q.enqueue(a, job("Ingest", 5)).await.unwrap();

    let leader = q.next_for(&[a]).await.unwrap().unwrap();
    assert_eq!(leader.id, lead);

    // Only tenant a, only what `pick` accepts, oldest first, at most `max`; `pick` looks at
    // each candidate once.
    let looked = AtomicUsize::new(0);
    let taken = q
        .take_waiting(a, 2, &|v| {
            looked.fetch_add(1, Ordering::SeqCst);
            is_ingest(v)
        })
        .await
        .unwrap();
    assert_eq!(
        taken.iter().map(|j| j.id).collect::<Vec<_>>(),
        vec![i3, i4],
        "in queue order, two of them"
    );
    assert!(taken.iter().all(|j| j.tenant == a && j.attempts == 0));
    assert_eq!(taken[0].job, job("Ingest", 3));
    // Stopped looking once it had two: the leader (leased) and the other tenant are not
    // candidates, the gap job was looked at and refused, 3 and 4 accepted.
    assert_eq!(looked.load(Ordering::SeqCst), 3);

    // Taken jobs are leases: invisible to others, and never taken again.
    assert!(q.take_waiting(a, 10, &|_| false).await.unwrap().is_empty());
    let rest = q.take_waiting(a, 10, &is_ingest).await.unwrap();
    assert_eq!(rest.iter().map(|j| j.id).collect::<Vec<_>>(), vec![i5]);
    // What was refused or belongs to someone else is untouched and still waiting.
    assert_eq!(q.pending().await.unwrap(), 2);
    let waiting: BTreeSet<u64> = q
        .unfinished()
        .await
        .unwrap()
        .into_iter()
        .map(|j| j.id)
        .collect();
    assert!(waiting.contains(&gaps) && waiting.contains(&other_tenant));
    assert_eq!(q.take_waiting(a, 0, &|_| true).await.unwrap().len(), 0);
    db.cleanup().await;
}

#[tokio::test]
async fn take_waiting_never_returns_a_job_another_process_holds() {
    let Some(db) = TestDb::migrated("take_waiting_never_returns_a_job_another_process_holds").await
    else {
        return;
    };
    let lease = Duration::from_secs(3600);
    let one = PgQueue::with_lease(db.pool.clone(), lease);
    let two = PgQueue::with_lease(db.reconnect().await, lease);
    let t = TenantId::new();
    let mut ids = Vec::new();
    for n in 0..12 {
        ids.push(one.enqueue(t, job("Ingest", n)).await.unwrap());
    }
    // Both processes take as much as they can at the same moment.
    let (x, y) = tokio::join!(
        one.take_waiting(t, 12, &is_ingest),
        two.take_waiting(t, 12, &is_ingest)
    );
    let (x, y) = (x.unwrap(), y.unwrap());
    let mut all: Vec<u64> = x.iter().chain(&y).map(|j| j.id).collect();
    all.sort();
    let unique: BTreeSet<u64> = all.iter().copied().collect();
    assert_eq!(all.len(), unique.len(), "no job leased twice");
    // What they got and what stays queued are the 12 jobs, none lost.
    assert_eq!(all.len() + one.pending().await.unwrap(), 12);
    for list in [&x, &y] {
        let order: Vec<u64> = list.iter().map(|j| j.id).collect();
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(order, sorted, "each answer is in queue order");
    }
    // A job leased by the other is not offered by next_for either.
    let held = two.next_for(&[t]).await.unwrap();
    assert!(held.is_none_or(|j| !unique.contains(&j.id)));
    db.cleanup().await;
}

#[tokio::test]
async fn abandon_makes_the_job_leasable_at_once_with_its_attempts_and_place() {
    let Some(db) =
        TestDb::migrated("abandon_makes_the_job_leasable_at_once_with_its_attempts_and_place")
            .await
    else {
        return;
    };
    let q = PgQueue::with_lease(db.pool.clone(), Duration::from_secs(3600));
    let t = TenantId::new();
    let first = q.enqueue(t, job("Ingest", 1)).await.unwrap();
    let second = q.enqueue(t, job("Ingest", 2)).await.unwrap();
    // One failure on the first, so attempts are not zero.
    assert_eq!(q.next().await.unwrap().unwrap().id, first);
    q.failed(first, "boom".to_owned()).await.unwrap();
    // Queue now: second, first (failed one went to the back).
    let leased = q.next().await.unwrap().unwrap();
    assert_eq!(leased.id, second);
    assert_eq!(q.pending().await.unwrap(), 1);

    q.abandon(second);
    q.flush().await;
    assert_eq!(q.pending().await.unwrap(), 2, "leasable at once");
    let again = q.next().await.unwrap().unwrap();
    assert_eq!(again.id, second, "in the place it had");
    assert_eq!(again.attempts, 0);

    // The one with a failure keeps its count when abandoned.
    let failed_one = q.next().await.unwrap().unwrap();
    assert_eq!((failed_one.id, failed_one.attempts), (first, 1));
    q.abandon(failed_one.id);
    q.flush().await;
    let back = q.next().await.unwrap().unwrap();
    assert_eq!((back.id, back.attempts), (first, 1), "attempts unchanged");

    // A job that is not leased, finished, or unknown is left alone.
    q.done(back.id).await.unwrap();
    q.abandon(back.id);
    q.abandon(999_999);
    q.flush().await;
    assert_eq!(q.pending().await.unwrap(), 0);
    assert_eq!(q.unfinished().await.unwrap().len(), 1, "only `second`");
    db.cleanup().await;
}

#[tokio::test]
async fn a_lease_without_heartbeat_expires_after_the_lease_and_one_with_it_does_not() {
    let Some(db) = TestDb::migrated(
        "a_lease_without_heartbeat_expires_after_the_lease_and_one_with_it_does_not",
    )
    .await
    else {
        return;
    };
    let lease = Duration::from_secs(30);
    let q = PgQueue::with_lease(db.pool.clone(), lease);
    assert_eq!(q.heartbeat_every(), Some(Duration::from_secs(10)));
    let t = TenantId::new();
    let silent = q.enqueue(t, job("Ingest", 1)).await.unwrap();
    let beating = q.enqueue(t, job("Ingest", 2)).await.unwrap();
    assert_eq!(q.next().await.unwrap().unwrap().id, silent);
    assert_eq!(q.next().await.unwrap().unwrap().id, beating);

    // 20 seconds pass: both leases still hold; the second job's holder beats.
    age_leases(&db, 20).await;
    assert_eq!(q.pending().await.unwrap(), 0);
    q.heartbeat(beating).await.unwrap();
    // 20 more (second 40): the silent job's 30 seconds are over; the beating one was renewed
    // to a full 30 at second 20, so it has 10 seconds left.
    age_leases(&db, 20).await;
    assert_eq!(q.pending().await.unwrap(), 1, "only the silent job expired");
    let retaken = q.next().await.unwrap().unwrap();
    assert_eq!(retaken.id, silent);
    assert_eq!(retaken.attempts, 1, "an expired lease is a failed attempt");
    assert!(q.next().await.unwrap().is_none(), "the beating job is held");
    // Beating after the job is gone does nothing and does not fail.
    q.done(beating).await.unwrap();
    q.heartbeat(beating).await.unwrap();
    q.heartbeat(999_999).await.unwrap();
    db.cleanup().await;
}
