#![allow(clippy::unwrap_used)]
//! Spec 0190: a purge that dies between its steps leaves a state the next run completes, and
//! the purge finishes whether or not the store answers the history reads (the walk of every
//! commit is the fallback).

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use common::*;
use ko_files::{Placement, Upload};
use ko_graph::PurgeStatus;
use ko_kernel::*;
use ko_store::Ref;
use ko_worker::{Job, JobQueue, NewTenant, Worker};

const NAME_MARK: &str = "ZQX-STEPS-FILENAME-1";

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

/// Uploads a file whose name is in the history, then erases it. The erasure's settle job is
/// queued, not run.
async fn erase_a_file(t: &T) {
    let ctx = t.admin_ctx();
    let up =
        t.rt.upload_file(
            &ctx,
            Upload {
                name: format!("payroll-{NAME_MARK}.bin"),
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
    t.rt.erase_file(&ctx, up.id, ts()).await.unwrap();
}

/// Every version of every node of every commit, as text.
async fn history(t: &T) -> String {
    let store = t.store();
    let sys = t.sys();
    let mut seen: BTreeSet<CommitId> = BTreeSet::new();
    let mut stack: Vec<CommitId> = store
        .branches(&sys)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.head)
        .collect();
    let mut commits = Vec::new();
    while let Some(id) = stack.pop() {
        if seen.insert(id.clone()) {
            let c = store.get_commit(&sys, &id).await.unwrap();
            stack.extend(c.parents.iter().cloned());
            commits.push(c);
        }
    }
    let ids: BTreeSet<NodeId> = commits
        .iter()
        .flat_map(|c| c.changed_nodes.iter().copied())
        .collect();
    let mut out = String::new();
    for c in &commits {
        let at = Ref::Commit(c.id.clone());
        for id in &ids {
            out.push_str(&format!(
                "{:?}\n",
                store.get_node(&sys, &at, *id).await.unwrap()
            ));
        }
    }
    out
}

async fn all_done(t: &T) -> bool {
    let records = t.rt.graph.erasures(&t.sys()).await.unwrap();
    !records.is_empty()
        && records
            .iter()
            .all(|r| matches!(r.purge, PurgeStatus::Done { .. }))
}

/// Runs the queue until nothing is left, not stopping at a failed job (the queue retries it).
async fn run(rt: &ko_worker::Runtime) {
    Worker::new(rt.clone()).run_until_idle(ts()).await;
}

#[tokio::test]
async fn a_purge_that_dies_before_it_rewrites_anything_is_done_by_the_retry() {
    let e = env();
    let store = Refusing::new(false);
    let (rt, t) = tenant_over(&e, store.clone()).await;
    erase_a_file(&t).await;
    assert!(history(&t).await.contains(NAME_MARK), "fixture");

    store.fail_purge_once.store(true, Ordering::SeqCst);
    // The settle runs, queues the purge; the purge fails once at the store and is retried.
    run(&rt).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "one failure is not a dead letter: {:?}",
        e.queue.dead().await
    );
    assert!(
        store.purge_attempts() >= 2,
        "tried again: {}",
        store.purge_attempts()
    );
    assert!(all_done(&t).await);
    assert!(!history(&t).await.contains(NAME_MARK), "text remains");
}

#[tokio::test]
async fn a_purge_that_dies_after_the_rewrite_and_before_its_record_is_completed_by_the_next_run() {
    let e = env();
    let store = Refusing::new(false);
    let (rt, t) = tenant_over(&e, store.clone()).await;
    erase_a_file(&t).await;

    // The first run rewrites the history and dies at the commit that records the purge.
    store.fail_record_once.store(true, Ordering::SeqCst);
    // Settle first (queues the purge), then exactly one purge attempt.
    let worker = Worker::new(rt.clone());
    worker.run_until_idle(ts()).await;
    // The failed purge was retried by the queue and completed: both steps happened.
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );
    assert!(
        !store.fail_record_once.load(Ordering::SeqCst),
        "the record commit failed once"
    );
    assert!(
        store.purge_attempts() >= 1,
        "the rewrite ran: {}",
        store.purge_attempts()
    );
    assert!(all_done(&t).await, "the next run recorded the purge");
    assert!(!history(&t).await.contains(NAME_MARK), "text remains");
    // And the record exists once: another purge job writes nothing.
    let head = t.store().resolve(&t.sys(), &Ref::main()).await.unwrap();
    e.queue
        .enqueue(Job::PurgeErased { tenant: t.id() })
        .await
        .unwrap();
    run(&rt).await;
    assert_eq!(
        t.store().resolve(&t.sys(), &Ref::main()).await.unwrap(),
        head
    );
}

#[tokio::test]
async fn the_purge_is_the_same_whether_or_not_the_store_reads_history_by_what_it_mentions() {
    for reads in [true, false] {
        let e = env();
        let store = Refusing::new(false);
        store.history_reads.store(reads, Ordering::SeqCst);
        let (rt, t) = tenant_over(&e, store.clone()).await;
        erase_a_file(&t).await;
        run(&rt).await;
        assert!(e.queue.dead().await.is_empty());
        assert!(all_done(&t).await, "history_reads = {reads}");
        assert!(
            !history(&t).await.contains(NAME_MARK),
            "text remains (history_reads = {reads})"
        );
    }
}
