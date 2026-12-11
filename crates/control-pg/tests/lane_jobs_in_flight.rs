#![allow(clippy::unwrap_used)]
//! Spec 0192 (ADR 0020): the worker leases a tenant's next lane job while its earlier ingest
//! jobs are still running their model calls beside the lane. The queue must therefore hand out
//! several lane jobs of one tenant at once, in queue order, across handles, finish them in any
//! order, and give one back to another process when its lease lapses. Skipped (with a message)
//! when `KO_TEST_DATABASE_URL` is not set.

mod common;
use common::TestDb;

use chrono::{DateTime, Utc};
use ko_control_pg::{JsonJobQueue, PgQueue};
use ko_kernel::TenantId;
use serde_json::{Value, json};

fn job(n: u32) -> Value {
    json!({ "Tick": { "n": n } })
}

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap() + chrono::Duration::seconds(secs)
}

async fn lane(q: &PgQueue, t: &[TenantId]) -> Option<u64> {
    q.next_lane_for_at(t, at(100)).await.unwrap().map(|j| j.id)
}

#[tokio::test]
async fn several_lane_jobs_of_one_tenant_are_leased_at_once_in_queue_order() {
    let Some(db) = TestDb::migrated("lane_jobs_in_flight_order").await else {
        return;
    };
    let q1 = PgQueue::new(db.pool.clone());
    let q2 = PgQueue::new(db.reconnect().await);
    let (a, b) = (TenantId::new(), TenantId::new());
    let ids: Vec<u64> = {
        let mut v = Vec::new();
        for n in 0..4 {
            v.push(q1.enqueue(a, job(n)).await.unwrap());
        }
        v
    };
    let ib = q1.enqueue(b, job(9)).await.unwrap();

    // Two handles, nothing finished: tenant a's jobs go out in order, none twice.
    assert_eq!(lane(&q1, &[a]).await, Some(ids[0]));
    assert_eq!(lane(&q2, &[a]).await, Some(ids[1]));
    assert_eq!(lane(&q1, &[a]).await, Some(ids[2]));
    // Another tenant is not behind them.
    assert_eq!(lane(&q2, &[b]).await, Some(ib));
    // The second job ends first; the others are still leased and are not handed out again.
    q2.done(ids[1]).await.unwrap();
    assert_eq!(lane(&q2, &[a]).await, Some(ids[3]));
    assert_eq!(lane(&q1, &[a]).await, None);
    let leased: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE state = 'leased'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(leased, 4);
    db.cleanup().await;
}

#[tokio::test]
async fn a_lapsed_lease_of_one_of_several_in_flight_is_leased_again_and_the_rest_are_kept() {
    let Some(db) = TestDb::migrated("lane_jobs_in_flight_lapse").await else {
        return;
    };
    let q1 = PgQueue::new(db.pool.clone());
    let q2 = PgQueue::new(db.reconnect().await);
    let a = TenantId::new();
    let first = q1.enqueue(a, job(0)).await.unwrap();
    let second = q1.enqueue(a, job(1)).await.unwrap();
    assert_eq!(lane(&q1, &[a]).await, Some(first));
    assert_eq!(lane(&q1, &[a]).await, Some(second));

    // The process that held the first one stopped: its lease passes, the second's does not.
    sqlx::query("UPDATE jobs SET lease_expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(first as i64)
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(lane(&q2, &[a]).await, Some(first));
    assert_eq!(lane(&q2, &[a]).await, None);
    q1.done(second).await.unwrap();
    q2.done(first).await.unwrap();
    assert_eq!(lane(&q2, &[a]).await, None);
    assert!(q2.dead().await.unwrap().is_empty());
    db.cleanup().await;
}
