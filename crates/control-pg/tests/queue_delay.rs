#![allow(clippy::unwrap_used)]
//! Spec 0164: the Postgres queue holds a job until its time, and keeps one waiting job per
//! tenant and kind.

mod common;
use common::TestDb;

use chrono::{DateTime, Duration, Utc};
use ko_control_pg::{JsonJobQueue, PgQueue};
use ko_kernel::TenantId;
use serde_json::{Value, json};

fn job(n: u32) -> Value {
    json!({ "Tick": { "n": n } })
}

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap() + Duration::seconds(secs)
}

#[tokio::test]
async fn a_job_is_held_until_its_time_and_does_not_block_the_ones_behind_it() {
    let Some(db) = TestDb::migrated("delay_held_until_due").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let t = TenantId::new();
    let held = q
        .enqueue_at(t, "pack_refresh", job(1), Some(at(30)))
        .await
        .unwrap();
    let behind = q.enqueue(t, job(2)).await.unwrap();
    assert!(held < behind);

    // Before its time: the job behind it is leased, the held one is not.
    let first = q.next_for_at(&[t], at(0)).await.unwrap().unwrap();
    assert_eq!(first.id, behind);
    assert!(q.next_for_at(&[t], at(29)).await.unwrap().is_none());
    // `next` judges by the database's clock: a job due in the far future is not taken.
    assert!(q.next().await.unwrap().is_none());
    // At its time it is leased.
    let due = q.next_for_at(&[t], at(30)).await.unwrap().unwrap();
    assert_eq!(due.id, held);
    assert_eq!(due.job, job(1));
    db.cleanup().await;
}

#[tokio::test]
async fn a_held_job_is_not_pending_work_until_due_but_stays_unfinished() {
    let Some(db) = TestDb::migrated("delay_unfinished_due").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let t = TenantId::new();
    let other = TenantId::new();
    q.enqueue_at(t, "pack_refresh", job(1), Some(at(30)))
        .await
        .unwrap();
    assert!(q.has_unfinished(t).await.unwrap());
    assert!(!q.has_unfinished_due(t, at(29)).await.unwrap());
    assert!(q.has_unfinished_due(t, at(30)).await.unwrap());
    assert!(!q.has_unfinished_due(other, at(99)).await.unwrap());
    // A leased job always counts.
    q.next_for_at(&[t], at(31)).await.unwrap().unwrap();
    assert!(q.has_unfinished_due(t, at(0)).await.unwrap());
    db.cleanup().await;
}

#[tokio::test]
async fn enqueue_once_keeps_one_waiting_job_and_its_time() {
    let Some(db) = TestDb::migrated("delay_enqueue_once").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let t = TenantId::new();
    let other = TenantId::new();
    let (a, added) = q
        .enqueue_once(t, "pack_refresh", job(1), Some(at(30)))
        .await
        .unwrap();
    assert!(added);
    // A second call changes nothing: not the id, not the time.
    let (b, added) = q
        .enqueue_once(t, "pack_refresh", job(2), Some(at(500)))
        .await
        .unwrap();
    assert!(!added);
    assert_eq!(a, b);
    assert!(q.next_for_at(&[t], at(29)).await.unwrap().is_none());
    // Another tenant, and another kind, are their own.
    let (c, added) = q
        .enqueue_once(other, "pack_refresh", job(3), Some(at(30)))
        .await
        .unwrap();
    assert!(added && c != a);
    let (d, added) = q.enqueue_once(t, "other_kind", job(4), None).await.unwrap();
    assert!(added && d != a);

    // Once leased the job is no longer waiting: what arrives meanwhile gets its own job.
    let leased = q.next_for_at(&[t], at(30)).await.unwrap().unwrap();
    assert_eq!(leased.id, a);
    let (e, added) = q
        .enqueue_once(t, "pack_refresh", job(5), Some(at(60)))
        .await
        .unwrap();
    assert!(added && e != a);
    // And after it is done, likewise.
    q.done(a).await.unwrap();
    let (_, added) = q
        .enqueue_once(t, "pack_refresh", job(6), Some(at(60)))
        .await
        .unwrap();
    assert!(!added, "the one queued at 60 is still waiting");
    db.cleanup().await;
}

#[tokio::test]
async fn concurrent_enqueue_once_makes_exactly_one_job() {
    let Some(db) = TestDb::migrated("delay_enqueue_once_race").await else {
        return;
    };
    let q = std::sync::Arc::new(PgQueue::new(db.pool.clone()));
    let t = TenantId::new();
    let mut tasks = Vec::new();
    for n in 0..16u32 {
        let q = q.clone();
        tasks.push(tokio::spawn(async move {
            q.enqueue_once(t, "pack_refresh", job(n), Some(at(30)))
                .await
                .unwrap()
        }));
    }
    let mut added = 0;
    let mut ids = std::collections::BTreeSet::new();
    for task in tasks {
        let (id, new) = task.await.unwrap();
        added += usize::from(new);
        ids.insert(id);
    }
    assert_eq!(added, 1);
    assert_eq!(ids.len(), 1);
    assert_eq!(q.unfinished().await.unwrap().len(), 1);
    db.cleanup().await;
}

#[tokio::test]
async fn a_failed_held_job_keeps_its_time() {
    let Some(db) = TestDb::migrated("delay_failed_keeps_time").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let t = TenantId::new();
    let id = q
        .enqueue_at(t, "pack_refresh", job(1), Some(at(30)))
        .await
        .unwrap();
    q.next_for_at(&[t], at(30)).await.unwrap().unwrap();
    q.failed(id, "boom".into()).await.unwrap();
    // Requeued: due already, so it is leased again at once.
    let again = q.next_for_at(&[t], at(30)).await.unwrap().unwrap();
    assert_eq!(again.id, id);
    assert_eq!(again.attempts, 1);
    db.cleanup().await;
}
