#![allow(clippy::unwrap_used)]
//! Spec 0187: an ingest job that races the erase of its source writes nothing from it, and
//! finishes as done.
//!
//! The race is built, not slept: the store runs a writer just before the extraction's commit
//! (`CountingStore::ingest_racers`). The writer is the first half of an erase (the key is
//! shredded, the tombstone is not committed yet) plus an unrelated commit that moves the head,
//! so the extraction's pinned commit loses and is written again on the new head with the text it
//! already read (the extractor's re-pin). The graph refuses that commit: the source is erased.
mod common;

use std::sync::Arc;

use common::*;
use ko_graph::source_key_id;
use ko_kernel::*;
use ko_worker::{Job, JobQueue, JobRetry, Worker};

fn no_waiting() -> JobRetry {
    JobRetry {
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        head_moved_retries: 100,
        ..JobRetry::default()
    }
}

struct World {
    e: Env,
    t: T,
    counting: Arc<CountingStore>,
}

async fn world() -> World {
    let mut e = env();
    let counting = CountingStore::new(e.store.clone());
    e.rt = e
        .runtime_over(counting.clone(), Setup::default())
        .with_job_retry(no_waiting());
    let t = e.tenant("acme-co").await;
    World { e, t, counting }
}

/// The first half of an erase of `source` and a commit that moves the head.
fn erase_begins(w: &World, source: SourceId) -> Racer {
    let vault = w.e.vault.clone();
    let tenant = w.t.id();
    let graph = w.t.graph().clone();
    let sys = w.t.sys();
    Box::new(move || {
        Box::pin(async move {
            vault
                .shred_at(tenant, &source_key_id(source), ts())
                .await
                .unwrap();
            let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
            // A type the extractor's re-pin accepts as unread (`UNREAD_TYPES`).
            tx.put_node(Node {
                id: NodeId::new(),
                ty: TypeName::new("TopicStats"),
                props: Props::new(),
                labels: LabelSet::empty(),
                scopes: Default::default(),
            })
            .unwrap();
            tx.commit_at(Cause::Human, "unrelated", Vec::new(), ts())
                .await
                .unwrap();
        })
    })
}

async fn enqueue(w: &World, sources: &[SourceId]) {
    w.e.queue
        .enqueue(Job::Ingest {
            tenant: w.t.id(),
            sources: sources.to_vec(),
            cause: Cause::Human,
        })
        .await
        .unwrap();
}

fn extraction_calls(w: &World) -> usize {
    calls_by_purpose(&w.e.chat)
        .get("Extraction")
        .copied()
        .unwrap_or(0)
}

#[tokio::test]
async fn a_source_erased_while_its_job_runs_adds_no_claim_and_the_job_is_done() {
    let w = world().await;
    let s = w.t.source("Acme pays net 30", None).await;
    enqueue(&w, &[s]).await;
    w.e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
        1,
    )]));
    w.counting
        .ingest_racers
        .lock()
        .unwrap()
        .push_back(erase_begins(&w, s));

    assert!(Worker::new(w.e.rt.clone()).run_once(ts()).await);
    eprintln!("DBG {:?} attempts {:?}", w.counting.commits(), w.counting.ingest_attempts.lock().unwrap());

    assert!(
        w.counting.ingest_racers.lock().unwrap().is_empty(),
        "the erase began before the commit"
    );
    // Nothing was derived from the erased source.
    assert!(w.t.claims().await.is_empty());
    // Done, not failed and not waiting for a retry.
    assert!(w.e.queue.dead().await.is_empty());
    assert!(w.e.queue.unfinished().await.is_empty());
    assert_eq!(extraction_calls(&w), 1, "no second model call for nothing");

    // The erase finishes later (its tombstone and settle); it has nothing left to retract.
    let rt = w.e.rt.tenant(w.t.id()).await.unwrap();
    let erased = rt.erase_source(&w.t.admin_ctx(), s, ts()).await.unwrap();
    assert!(!erased.already_erased);
    assert!(erased.retracted_claims.is_empty());
}

#[tokio::test]
async fn the_other_sources_of_the_job_are_still_ingested() {
    let w = world().await;
    let kept = w.t.source("Acme pays net 30", None).await;
    let gone = w.t.source("Acme pays net 60", None).await;
    enqueue(&w, &[kept, gone]).await;
    // The first plan covers both; the job runs again for the one that is left.
    w.e.script_ok(extraction(vec![
        acme_claim("payment_terms", "net30", "Acme pays net 30.", 1),
        acme_claim("payment_terms", "net60", "Acme pays net 60.", 2),
    ]));
    w.e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
        1,
    )]));
    w.counting
        .ingest_racers
        .lock()
        .unwrap()
        .push_back(erase_begins(&w, gone));

    assert!(Worker::new(w.e.rt.clone()).run_once(ts()).await);

    let claims = w.t.claims().await;
    let statements: Vec<&str> = claims.iter().map(|c| c.value.statement.as_str()).collect();
    assert_eq!(statements, ["Acme pays net 30."], "{statements:?}");
    assert_eq!(claims[0].value.status, ClaimStatus::Active);
    assert!(w.e.queue.dead().await.is_empty());
    assert!(w.e.queue.unfinished().await.is_empty());
}

#[tokio::test]
async fn a_job_for_a_source_erased_before_it_ran_is_done_without_a_model_call() {
    let w = world().await;
    let s = w.t.source("Acme pays net 30", None).await;
    let rt = w.e.rt.tenant(w.t.id()).await.unwrap();
    rt.erase_source(&w.t.admin_ctx(), s, ts()).await.unwrap();
    enqueue(&w, &[s]).await;
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    assert_eq!(extraction_calls(&w), 0);
    assert!(w.e.queue.dead().await.is_empty());
    assert!(w.e.queue.unfinished().await.is_empty());
    assert!(w.t.claims().await.is_empty());
}

#[tokio::test]
async fn a_detect_job_for_erased_claims_is_done_and_compares_nothing() {
    let w = world().await;
    let s = w.t.source("Acme pays net 30", None).await;
    enqueue(&w, &[s]).await;
    w.e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
        1,
    )]));
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    let claim = w.t.claims().await[0].value.id;
    let rt = w.e.rt.tenant(w.t.id()).await.unwrap();
    rt.erase_source(&w.t.admin_ctx(), s, ts()).await.unwrap();
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    let checks = calls_by_purpose(&w.e.chat)
        .get("ConflictCheck")
        .copied()
        .unwrap_or(0);
    w.e.queue
        .enqueue(Job::Detect {
            tenant: w.t.id(),
            claims: vec![claim],
        })
        .await
        .unwrap();
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    assert!(w.e.queue.dead().await.is_empty());
    assert!(w.e.queue.unfinished().await.is_empty());
    let after = calls_by_purpose(&w.e.chat)
        .get("ConflictCheck")
        .copied()
        .unwrap_or(0);
    assert_eq!(after, checks);
    assert!(w.t.all::<Conflict>().await.is_empty());
}
