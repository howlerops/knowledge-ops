#![allow(clippy::unwrap_used)]
//! Spec 0180 (ADR 0019): a pack refresh is leased beside the tenant's lane. Between
//! `next_refresh_for_at` and `next_lane_for_at`, across every handle on one table: at most one
//! refresh of a tenant is leased and alive; a refresh and an erasure job of a tenant are never
//! leased and alive together, either way round; and a refresh does not pass an erasure job
//! queued before it. Skipped (with a message) when `KO_TEST_DATABASE_URL` is not set. Time is
//! the database's for leases: a test moves a lease into the past with SQL instead of waiting.

mod common;
use common::TestDb;

use std::time::Duration;

use chrono::{DateTime, Utc};
use ko_control_pg::{JsonJobQueue, PgQueue};
use ko_kernel::TenantId;
use serde_json::{Value, json};

fn job(n: u32) -> Value {
    json!({ "Tick": { "n": n } })
}

fn refresh() -> Value {
    json!({ "PackRefresh": { "n": 0 } })
}

fn settle() -> Value {
    json!({ "Settle": { "commit": "ab" } })
}

fn purge() -> Value {
    json!({ "PurgeErased": { "tenant": "x" } })
}

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap() + chrono::Duration::seconds(secs)
}

async fn due(q: &PgQueue, t: &[TenantId]) -> Option<u64> {
    q.next_refresh_for_at(t, at(100))
        .await
        .unwrap()
        .map(|j| j.id)
}

async fn lane(q: &PgQueue, t: &[TenantId]) -> Option<u64> {
    q.next_lane_for_at(t, at(100)).await.unwrap().map(|j| j.id)
}

async fn queue_refresh(q: &PgQueue, t: TenantId, kind: &str) -> u64 {
    q.enqueue_at(t, kind, refresh(), Some(at(0))).await.unwrap()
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

#[tokio::test]
async fn a_refresh_is_leased_while_lane_jobs_are_and_never_by_the_lane() {
    let Some(db) = TestDb::migrated("beside_lane_basic").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let a = TenantId::new();
    let i1 = q.enqueue(a, job(1)).await.unwrap();
    let r = queue_refresh(&q, a, "pack_refresh").await;
    let i2 = q.enqueue(a, job(2)).await.unwrap();

    // The lane never hands out the refresh, whatever its place; the refresh path does, and not
    // before its time.
    assert_eq!(lane(&q, &[a]).await, Some(i1));
    assert_eq!(
        q.next_refresh_for_at(&[a], at(-1)).await.unwrap(),
        None,
        "not due"
    );
    assert_eq!(due(&q, &[a]).await, Some(r));
    // Both run: the refresh does not hold the lane, and the lane's next job is leased.
    assert_eq!(lane(&q, &[a]).await, Some(i2));
    assert_eq!(lane(&q, &[a]).await, None);
    // Only tenants asked for.
    let b = TenantId::new();
    let rb = queue_refresh(&q, b, "pack_refresh").await;
    assert_eq!(due(&q, &[a]).await, None);
    assert_eq!(due(&q, &[b]).await, Some(rb));
    db.cleanup().await;
}

#[tokio::test]
async fn one_refresh_of_a_tenant_at_a_time_across_handles_either_kind_word() {
    let Some(db) = TestDb::migrated("beside_lane_one_at_a_time").await else {
        return;
    };
    let q1 = PgQueue::new(db.pool.clone());
    let q2 = PgQueue::new(db.reconnect().await);
    let (a, b) = (TenantId::new(), TenantId::new());
    let r1 = queue_refresh(&q1, a, "pack_refresh").await;
    let r2 = queue_refresh(&q1, a, "pack_refresh_retry").await;
    let rb = queue_refresh(&q1, b, "pack_refresh").await;

    assert_eq!(due(&q1, &[a]).await, Some(r1));
    // The other handle gets none of tenant a's while the first is leased, whichever kind.
    assert_eq!(due(&q2, &[a]).await, None);
    // Another tenant's refresh is not held back.
    assert_eq!(due(&q2, &[a, b]).await, Some(rb));
    // When the first ends, the next one goes.
    q1.done(r1).await.unwrap();
    assert_eq!(due(&q2, &[a]).await, Some(r2));
    assert_eq!(due(&q1, &[a]).await, None);
    q2.done(r2).await.unwrap();
    db.cleanup().await;
}

#[tokio::test]
async fn racing_handles_never_lease_two_refreshes_of_one_tenant() {
    let Some(db) = TestDb::migrated("beside_lane_race").await else {
        return;
    };
    let a = TenantId::new();
    let q = PgQueue::new(db.pool.clone());
    for _ in 0..6 {
        queue_refresh(&q, a, "pack_refresh").await;
        queue_refresh(&q, a, "pack_refresh_retry").await;
    }
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let q = PgQueue::new(db.reconnect().await);
        tasks.push(tokio::spawn(async move {
            let mut got = Vec::new();
            for _ in 0..4 {
                if let Some(j) = q.next_refresh_for_at(&[a], at(100)).await.unwrap() {
                    got.push(j.id);
                }
            }
            got
        }));
    }
    let mut all = Vec::new();
    for t in tasks {
        all.extend(t.await.unwrap());
    }
    assert_eq!(all.len(), 1, "one lease, however many ask at once: {all:?}");
    let leased: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE state = 'leased'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(leased, 1);
    db.cleanup().await;
}

#[tokio::test]
async fn an_erasure_job_is_not_leased_while_a_refresh_is_and_the_lane_behind_it_waits() {
    let Some(db) = TestDb::migrated("beside_lane_erasure_waits").await else {
        return;
    };
    let q1 = PgQueue::new(db.pool.clone());
    let q2 = PgQueue::new(db.reconnect().await);
    let (a, b) = (TenantId::new(), TenantId::new());
    let r = queue_refresh(&q1, a, "pack_refresh").await;
    let i0 = q1.enqueue(a, job(0)).await.unwrap();
    let s = q1.enqueue(a, settle()).await.unwrap();
    let i1 = q1.enqueue(a, job(1)).await.unwrap();
    let p = q1.enqueue(a, purge()).await.unwrap();
    let ib = q1.enqueue(b, job(9)).await.unwrap();

    assert_eq!(due(&q1, &[a]).await, Some(r));
    // From the other handle: the jobs before the erasure job go, then it and what is behind it
    // wait; another tenant's jobs are not held.
    assert_eq!(lane(&q2, &[a, b]).await, Some(i0));
    assert_eq!(lane(&q2, &[a, b]).await, Some(ib));
    assert_eq!(lane(&q2, &[a, b]).await, None);
    // The refresh ends: the erasure jobs and the job between them go in order.
    q1.done(r).await.unwrap();
    assert_eq!(lane(&q2, &[a]).await, Some(s));
    assert_eq!(lane(&q2, &[a]).await, Some(i1));
    assert_eq!(lane(&q2, &[a]).await, Some(p));
    db.cleanup().await;
}

#[tokio::test]
async fn a_refresh_is_not_leased_while_an_erasure_job_is_or_waits_ahead_of_it() {
    let Some(db) = TestDb::migrated("beside_lane_refresh_waits").await else {
        return;
    };
    let q1 = PgQueue::new(db.pool.clone());
    let q2 = PgQueue::new(db.reconnect().await);
    let a = TenantId::new();
    let s = q1.enqueue(a, settle()).await.unwrap();
    let r = queue_refresh(&q1, a, "pack_refresh").await;

    // An erasure job queued before it holds it back, whoever asks.
    assert_eq!(due(&q2, &[a]).await, None);
    // Leased and alive: it still does.
    assert_eq!(lane(&q1, &[a]).await, Some(s));
    assert_eq!(due(&q2, &[a]).await, None);
    // Done: the refresh goes.
    q1.done(s).await.unwrap();
    assert_eq!(due(&q2, &[a]).await, Some(r));
    q2.done(r).await.unwrap();

    // An erasure job queued after the refresh does not hold it back, but it does not run beside
    // it either.
    let r2 = queue_refresh(&q1, a, "pack_refresh").await;
    let s2 = q1.enqueue(a, purge()).await.unwrap();
    assert_eq!(due(&q2, &[a]).await, Some(r2));
    assert_eq!(lane(&q1, &[a]).await, None);
    q2.done(r2).await.unwrap();
    assert_eq!(lane(&q1, &[a]).await, Some(s2));
    // And a refresh queued while an erasure job runs waits for it.
    let r3 = queue_refresh(&q1, a, "pack_refresh_retry").await;
    assert_eq!(due(&q2, &[a]).await, None);
    q1.done(s2).await.unwrap();
    assert_eq!(due(&q2, &[a]).await, Some(r3));
    db.cleanup().await;
}

#[tokio::test]
async fn an_expired_refresh_lease_can_be_taken_again_and_blocks_nothing() {
    let Some(db) = TestDb::migrated("beside_lane_expired").await else {
        return;
    };
    let q1 = PgQueue::with_lease(db.pool.clone(), Duration::from_secs(30));
    let q2 = PgQueue::with_lease(db.reconnect().await, Duration::from_secs(30));
    let a = TenantId::new();
    let r = queue_refresh(&q1, a, "pack_refresh").await;
    let s = q1.enqueue(a, settle()).await.unwrap();
    assert_eq!(due(&q1, &[a]).await, Some(r));
    // While the lease lives, the erasure job waits and no second refresh is leased.
    assert_eq!(lane(&q2, &[a]).await, None);
    assert_eq!(due(&q2, &[a]).await, None);
    // The holder died: the lease ends (a heartbeat would have kept it).
    age_leases(&db, 31).await;
    // The erasure job is not held back by a dead lease, and the refresh queue entry is back,
    // with the failed attempt counted, once the erasure job has run (it was queued after).
    assert_eq!(lane(&q2, &[a]).await, Some(s));
    q2.done(s).await.unwrap();
    assert_eq!(due(&q2, &[a]).await, Some(r));
    let attempts: i32 = sqlx::query_scalar("SELECT attempts FROM jobs WHERE id = $1")
        .bind(r as i64)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(attempts, 1, "a lease that ran out is a failed attempt");
    // A heartbeat keeps a lease alive and so keeps the rules in force.
    q2.heartbeat(r).await.unwrap();
    let r2 = queue_refresh(&q1, a, "pack_refresh_retry").await;
    assert_eq!(due(&q1, &[a]).await, None, "r is leased and alive: {r2}");
    db.cleanup().await;
}

#[tokio::test]
async fn the_older_leases_keep_their_order_and_apply_none_of_the_rules() {
    let Some(db) = TestDb::migrated("beside_lane_old_leases").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let a = TenantId::new();
    let s = q.enqueue(a, settle()).await.unwrap();
    let r = queue_refresh(&q, a, "pack_refresh").await;
    let r2 = queue_refresh(&q, a, "pack_refresh_retry").await;
    // `next_for_at` is the lease of specs 0164 and 0168 as ever: it leases the erasure job and
    // both refreshes one after the other, none held back by another leased job.
    let mut got = Vec::new();
    while let Some(j) = q.next_for_at(&[a], at(100)).await.unwrap() {
        got.push(j.id);
    }
    got.sort_unstable();
    assert_eq!(got, vec![s, r, r2]);
    db.cleanup().await;
}
