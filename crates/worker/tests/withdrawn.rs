#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_conflict::{CLOSED_REASON_PROP, WITHDRAWN_REASON};
use ko_kernel::*;
use ko_store::Ref;
use ko_worker::{Job, JobQueue, Worker};

/// Ingests one source whose single claim says `statement` (same predicate, so claims differ
/// structurally and contradict each other).
async fn ingest(e: &Env, t: &T, statement: &str) -> (SourceId, ClaimId) {
    let before: Vec<ClaimId> = t.claims().await.iter().map(|c| c.value.id).collect();
    let src = t.source(statement, None).await;
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        statement,
        statement,
        1,
    )]));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    let claim = t
        .claims()
        .await
        .into_iter()
        .map(|c| c.value.id)
        .find(|id| !before.contains(id))
        .unwrap();
    (src, claim)
}

async fn erase_and_settle(e: &Env, t: &T, src: SourceId) {
    t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(e.queue.dead().await.is_empty());
}

#[tokio::test]
async fn erasing_one_side_closes_the_conflict_as_withdrawn_and_its_question() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let (src_a, a) = ingest(&e, &t, "Acme pays net 30").await;
    let (_src_b, b) = ingest(&e, &t, "Acme pays net 60").await;
    let conflicts = t.all::<Conflict>().await;
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].value.status, ConflictStatus::Open);
    let questions = t.all::<Question>().await;
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].value.status, QuestionStatus::Open);
    let belief_before = t
        .claims()
        .await
        .into_iter()
        .find(|c| c.value.id == b)
        .unwrap()
        .value
        .belief;

    erase_and_settle(&e, &t, src_a).await;

    let conflicts = t.all::<Conflict>().await;
    assert_eq!(conflicts[0].value.status, ConflictStatus::Dismissed);
    assert!(conflicts[0].value.resolution.is_none(), "not resolved");
    let node = ko_store::Store::get_node(
        &*t.store(),
        &t.sys(),
        &Ref::main(),
        conflicts[0].value.id.into(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(node.props[CLOSED_REASON_PROP], WITHDRAWN_REASON);
    assert_eq!(
        t.all::<Question>().await[0].value.status,
        QuestionStatus::Dropped
    );
    // The retracted side is gone from beliefs; the living one is scored again without the
    // contradiction that is no longer there.
    let claims = t.claims().await;
    let a_now = claims.iter().find(|c| c.value.id == a).unwrap();
    let b_now = claims.iter().find(|c| c.value.id == b).unwrap();
    assert_eq!(a_now.value.status, ClaimStatus::Retracted);
    assert_eq!(b_now.value.status, ClaimStatus::Active);
    assert!(
        b_now.value.belief >= belief_before,
        "{:?} < {:?}",
        b_now.value.belief,
        belief_before
    );
}

#[tokio::test]
async fn three_sided_conflict_stays_open_after_one_side_is_erased() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let (src_a, a) = ingest(&e, &t, "Acme pays net 30").await;
    let (_, b) = ingest(&e, &t, "Acme pays net 60").await;
    let (_, c) = ingest(&e, &t, "Acme pays net 90").await;
    let conflicts = t.all::<Conflict>().await;
    assert_eq!(conflicts.len(), 1, "one conflict with all three sides");
    assert_eq!(conflicts[0].value.claims.len(), 3);

    erase_and_settle(&e, &t, src_a).await;

    let conflicts = t.all::<Conflict>().await;
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].value.status, ConflictStatus::Open);
    assert!(!conflicts[0].value.claims.contains(&a));
    assert!(conflicts[0].value.claims.contains(&b) && conflicts[0].value.claims.contains(&c));
    assert_eq!(
        t.all::<Question>().await[0].value.status,
        QuestionStatus::Open
    );
}
