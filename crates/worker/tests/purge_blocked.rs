#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0082: a purge the storage refuses as unsafe is visible, tried once per tick, and the
//! erasure listing does not wait for a purge.

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration as StdDuration;

use chrono::Duration;
use common::*;
use ko_files::{Placement, Upload};
use ko_kernel::*;
use ko_store::PurgeBlock;
use ko_worker::{Job, JobQueue, NewTenant, PurgeState, PurgeTick, Worker};

async fn tenant_over(e: &Env, store: Arc<Refusing>) -> (ko_worker::Runtime, T) {
    let rt = e.runtime_over(store, Setup::default());
    let admin = admin_person("Ada");
    let admin_id = admin.id;
    let tenant = rt
        .provision(
            NewTenant {
                slug: "acme-co".to_owned(),
                name: "acme-co".to_owned(),
                region: Region::new("us-east"),
                domains: vec!["acme-co.example".to_owned()],
                regulated: false,
                admin,
            },
            ts(),
        )
        .await
        .unwrap();
    let t = T {
        rt: rt.tenant(tenant.id).await.unwrap(),
        admin: admin_id,
    };
    (rt, t)
}

/// Erases a file whose name is in the history, so the purge has something to rewrite. The
/// erasure's settle job is queued but not run.
async fn erase_a_file(t: &T, e: &Env) -> CommitId {
    let ctx = t.admin_ctx();
    let up =
        t.rt.upload_file(
            &ctx,
            Upload {
                name: "payroll-ZQX-BLOCKED.bin".to_owned(),
                declared_mime: None,
                bytes: vec![0, 1, 2, 3, 0, 255, 254],
                placement: Placement::Company,
                labels: LabelSet::empty(),
                now: ts(),
            },
        )
        .await
        .unwrap()
        .item;
    let _ = e;
    let erased = t.rt.erase_file(&ctx, up.id, ts()).await.unwrap();
    erased.commits[0].clone()
}

#[tokio::test]
async fn a_purge_the_store_refuses_as_unsafe_is_reported_blocked() {
    let e = env();
    let store = Refusing::new(true);
    let (rt, t) = tenant_over(&e, store.clone()).await;
    let commit = erase_a_file(&t, &e).await;
    Worker::new(rt.clone()).run_until_idle(ts()).await;
    // The refusal is not a failure: nothing is retried or dead-lettered.
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);

    let info = t.rt.purge_info(&[commit], ts()).await.unwrap().unwrap();
    assert_eq!(info.state, PurgeState::Pending);
    assert_eq!(info.blocked, Some(PurgeBlock::StorageCannotPurgeSafely));
    assert_eq!(
        PurgeBlock::StorageCannotPurgeSafely.as_str(),
        "storage_cannot_purge_safely"
    );
    assert_eq!(info.purged_at, None);

    // The listing shows it, and past the deadline it is overdue and still blocked.
    let entries =
        t.rt.erasure_entries(ts() + Duration::days(31))
            .await
            .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].purge.state, PurgeState::Overdue);
    assert_eq!(
        entries[0].purge.blocked,
        Some(PurgeBlock::StorageCannotPurgeSafely)
    );

    // Once the storage allows it the purge runs, and the field is gone.
    store.blocked.store(false, Ordering::SeqCst);
    t.rt.purge_erased(ts()).await.unwrap();
    let entries = t.rt.erasure_entries(ts()).await.unwrap();
    assert_eq!(entries[0].purge.state, PurgeState::Done);
    assert_eq!(entries[0].purge.blocked, None);
}

#[tokio::test]
async fn a_purge_that_merely_failed_is_not_reported_blocked() {
    let e = env();
    let store = Refusing::new(false);
    let (_rt, t) = tenant_over(&e, store.clone()).await;
    let src = t.source("some text ZQX-NOTBLOCKED", None).await;
    t.rt.graph
        .erase_source(&t.admin_ctx(), src, ts())
        .await
        .unwrap();
    let entries = t.rt.erasure_entries(ts()).await.unwrap();
    assert_eq!(entries[0].purge.state, PurgeState::Pending);
    assert_eq!(entries[0].purge.blocked, None);
}

#[tokio::test]
async fn a_blocked_purge_is_tried_once_per_tick() {
    let e = env();
    let store = Refusing::new(true);
    let (_rt, t) = tenant_over(&e, store.clone()).await;
    erase_a_file(&t, &e).await;
    // The settle job runs, and the purge job it queues is refused once, without failing.
    let worker = Worker::new(_rt.clone());
    worker.run_until_idle(ts()).await;
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    let (probes0, attempts0) = (store.probes(), store.purge_attempts());
    let later = ts() + Duration::minutes(61);
    for tick in 1..=3 {
        assert_eq!(t.rt.purge_tick(later).await.unwrap(), PurgeTick::Blocked);
        // One probe per tick, no purge job queued, no purge attempted.
        assert_eq!(store.probes(), probes0 + tick);
        assert_eq!(store.purge_attempts(), attempts0);
        assert_eq!(e.queue.pending().await, 0);
    }
    // An erasure that is not yet an hour old costs no probe at all.
    assert_eq!(t.rt.purge_tick(ts()).await.unwrap(), PurgeTick::Nothing);
    assert_eq!(store.probes(), probes0 + 3);

    // The Tick job of the worker does the same: no failing job, nothing dead.
    e.queue.enqueue(Job::Tick { tenant: t.id() }).await.unwrap();
    worker.run_until_idle(later).await;
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(store.probes(), probes0 + 4);
    assert_eq!(store.purge_attempts(), attempts0);
}

#[tokio::test]
async fn listing_erasures_does_not_wait_for_a_purge() {
    let e = env();
    let store = Refusing::new(false);
    store.hold.store(true, Ordering::SeqCst);
    let (rt, t) = tenant_over(&e, store.clone()).await;
    erase_a_file(&t, &e).await;

    // The purge starts and stays inside the store.
    let worker = Worker::new(rt.clone());
    let running = tokio::spawn(async move { worker.run_until_idle(ts()).await });
    store.entered.notified().await;

    let listed = tokio::time::timeout(StdDuration::from_secs(20), async {
        let entries = t.rt.erasure_entries(ts()).await.unwrap();
        let blocked = t.rt.purge_block().await.unwrap();
        (entries, blocked)
    })
    .await
    .expect("the listing waited for the running purge");
    assert_eq!(listed.0.len(), 1);
    assert_eq!(listed.0[0].purge.state, PurgeState::Pending);
    assert_eq!(listed.1, None);

    store.release.add_permits(1);
    running.await.unwrap();
    assert_eq!(
        t.rt.erasure_entries(ts()).await.unwrap()[0].purge.state,
        PurgeState::Done
    );
}

#[tokio::test]
async fn a_blocked_purge_job_touches_nothing() {
    let e = env();
    let store = Refusing::new(true);
    let (rt, t) = tenant_over(&e, store.clone()).await;
    let commit = erase_a_file(&t, &e).await;
    // The settle job runs and queues the purge job, which runs too: it asks, and stops.
    Worker::new(rt.clone()).run_until_idle(ts()).await;
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    assert_eq!(store.purge_attempts(), 0);
    assert!(store.probes() >= 1);

    // Called directly: it asks first, does nothing, reports nothing done.
    let probes = store.probes();
    let report = t.rt.purge_erased(ts()).await.unwrap();
    assert_eq!(store.probes(), probes + 1);
    assert_eq!(store.purge_attempts(), 0);
    assert!(report.erasures.is_empty());
    assert!(report.records.is_empty());
    assert!(report.nodes.is_empty());
    assert_eq!(report.versions_rewritten, 0);

    // The erasure is still pending, and the purge job queued nothing further.
    let info = t.rt.purge_info(&[commit], ts()).await.unwrap().unwrap();
    assert_eq!(info.state, PurgeState::Pending);
    assert_eq!(info.purged_at, None);
    assert_eq!(e.queue.pending().await, 0);

    // A direct job through the worker is not a failure or a retry either.
    e.queue
        .enqueue(Job::PurgeErased { tenant: t.id() })
        .await
        .unwrap();
    Worker::new(rt).run_until_idle(ts()).await;
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    assert_eq!(store.purge_attempts(), 0);
}
