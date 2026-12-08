#![allow(clippy::unwrap_used)]
//! Spec 0168: a pack refresh whose time has come is the next job leased for its tenant, ahead
//! of the jobs queued before it, except for an erasure job queued before it.

mod common;
use common::TestDb;

use chrono::{DateTime, Duration, Utc};
use ko_control_pg::{JsonJobQueue, PgQueue};
use ko_kernel::TenantId;
use serde_json::{Value, json};

fn job(n: u32) -> Value {
    json!({ "Tick": { "n": n } })
}

fn refresh() -> Value {
    json!({ "PackRefresh": { "n": 0 } })
}

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap() + Duration::seconds(secs)
}

async fn lease(q: &PgQueue, t: &[TenantId], secs: i64) -> Option<u64> {
    q.next_for_at(t, at(secs)).await.unwrap().map(|j| j.id)
}

#[tokio::test]
async fn a_due_refresh_is_leased_before_the_older_jobs_of_its_tenant_and_not_before_it_is_due() {
    let Some(db) = TestDb::migrated("due_first_basic").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let (a, b) = (TenantId::new(), TenantId::new());
    let mut older = Vec::new();
    for n in 0..5 {
        older.push(q.enqueue(a, job(n)).await.unwrap());
    }
    let b1 = q.enqueue(b, job(100)).await.unwrap();
    let r = q
        .enqueue_at(a, "pack_refresh", refresh(), Some(at(30)))
        .await
        .unwrap();
    let later = q.enqueue(a, job(9)).await.unwrap();

    // Before its time it is not taken, and the others run in queue order.
    assert_eq!(lease(&q, &[a, b], 29).await, Some(older[0]));
    q.done(older[0]).await.unwrap();
    // At its time it is the next job of tenant `a`.
    assert_eq!(lease(&q, &[a, b], 30).await, Some(r));
    q.done(r).await.unwrap();
    // The rest of both tenants in their own order; `b`'s job was never moved.
    assert_eq!(lease(&q, &[a, b], 30).await, Some(older[1]));
    assert_eq!(lease(&q, &[a, b], 30).await, Some(older[2]));
    assert_eq!(lease(&q, &[a, b], 30).await, Some(older[3]));
    assert_eq!(lease(&q, &[a, b], 30).await, Some(older[4]));
    assert_eq!(lease(&q, &[a, b], 30).await, Some(b1));
    assert_eq!(lease(&q, &[a, b], 30).await, Some(later));
    assert_eq!(lease(&q, &[a, b], 30).await, None);
    db.cleanup().await;
}

#[tokio::test]
async fn another_tenants_job_that_is_next_in_line_is_not_passed_by_a_due_refresh() {
    let Some(db) = TestDb::migrated("due_first_tenants").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let (a, b) = (TenantId::new(), TenantId::new());
    let b1 = q.enqueue(b, job(1)).await.unwrap();
    let a1 = q.enqueue(a, job(2)).await.unwrap();
    let r = q
        .enqueue_at(a, "pack_refresh", refresh(), Some(at(0)))
        .await
        .unwrap();
    // `b`'s job is first in line: it goes first; then `a`'s refresh before `a`'s older job.
    assert_eq!(lease(&q, &[a, b], 5).await, Some(b1));
    assert_eq!(lease(&q, &[a, b], 5).await, Some(r));
    assert_eq!(lease(&q, &[a, b], 5).await, Some(a1));
    // A process that serves only `b` never takes `a`'s refresh.
    let r2 = q
        .enqueue_at(a, "pack_refresh", refresh(), Some(at(0)))
        .await
        .unwrap();
    let b2 = q.enqueue(b, job(3)).await.unwrap();
    assert_eq!(lease(&q, &[b], 5).await, Some(b2));
    assert_eq!(lease(&q, &[b], 5).await, None);
    assert_eq!(lease(&q, &[a], 5).await, Some(r2));
    db.cleanup().await;
}

#[tokio::test]
async fn a_back_off_successor_goes_first_too_and_a_failed_refresh_still_does() {
    let Some(db) = TestDb::migrated("due_first_retry").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let a = TenantId::new();
    let old = q.enqueue(a, job(1)).await.unwrap();
    let r = q
        .enqueue_at(a, "pack_refresh_retry", refresh(), Some(at(0)))
        .await
        .unwrap();
    assert_eq!(lease(&q, &[a], 1).await, Some(r));
    q.failed(r, "boom".into()).await.unwrap();
    // Requeued at the back, due still: first again.
    assert_eq!(lease(&q, &[a], 1).await, Some(r));
    q.done(r).await.unwrap();
    assert_eq!(lease(&q, &[a], 1).await, Some(old));
    db.cleanup().await;
}

#[tokio::test]
async fn a_refresh_does_not_pass_an_erasure_job_queued_before_it() {
    let Some(db) = TestDb::migrated("due_first_erasure").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let a = TenantId::new();
    let i1 = q.enqueue(a, job(1)).await.unwrap();
    let settle = q
        .enqueue(a, json!({ "Settle": { "commit": "ab" } }))
        .await
        .unwrap();
    let i2 = q.enqueue(a, job(2)).await.unwrap();
    let purge = q
        .enqueue(a, json!({ "PurgeErased": { "tenant": "x" } }))
        .await
        .unwrap();
    let r = q
        .enqueue_at(a, "pack_refresh", refresh(), Some(at(0)))
        .await
        .unwrap();
    // Plain queue order up to and including the erasure jobs.
    assert_eq!(lease(&q, &[a], 5).await, Some(i1));
    assert_eq!(lease(&q, &[a], 5).await, Some(settle));
    // Past the first erasure job the refresh still stands behind the second one.
    assert_eq!(lease(&q, &[a], 5).await, Some(i2));
    assert_eq!(lease(&q, &[a], 5).await, Some(purge));
    assert_eq!(lease(&q, &[a], 5).await, Some(r));
    // An erasure job queued after the refresh does not hold it back.
    let c = q.enqueue(a, job(3)).await.unwrap();
    let r2 = q
        .enqueue_at(a, "pack_refresh", refresh(), Some(at(0)))
        .await
        .unwrap();
    let late = q
        .enqueue(a, json!({ "Settle": { "commit": "cd" } }))
        .await
        .unwrap();
    assert_eq!(lease(&q, &[a], 5).await, Some(r2));
    assert_eq!(lease(&q, &[a], 5).await, Some(c));
    assert_eq!(lease(&q, &[a], 5).await, Some(late));
    db.cleanup().await;
}

#[tokio::test]
async fn concurrent_leases_never_give_one_job_twice_with_refreshes_waiting() {
    let Some(db) = TestDb::migrated("due_first_concurrent").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let a = TenantId::new();
    for n in 0..20 {
        q.enqueue(a, job(n)).await.unwrap();
        if n % 5 == 0 {
            q.enqueue_at(a, "pack_refresh_retry", refresh(), Some(at(0)))
                .await
                .unwrap();
        }
    }
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let q = q.clone();
        tasks.push(tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(j) = q.next_for_at(&[a], at(10)).await.unwrap() {
                got.push(j.id);
            }
            got
        }));
    }
    let mut all = Vec::new();
    for t in tasks {
        all.extend(t.await.unwrap());
    }
    let n = all.len();
    all.sort_unstable();
    all.dedup();
    assert_eq!(n, 24);
    assert_eq!(all.len(), 24);
    db.cleanup().await;
}
