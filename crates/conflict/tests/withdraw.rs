#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_conflict::{CLOSED_REASON_PROP, WITHDRAWN_REASON};
use ko_kernel::*;

async fn retract(w: &World, id: ClaimId) {
    let mut claim = w.claim_rec(id).await;
    claim.value.status = ClaimStatus::Retracted;
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.put(claim).unwrap();
    tx.commit_at(Cause::Human, "retract", vec![], ts())
        .await
        .unwrap();
}

/// `count` claims with different values on one subject, all detected in one call.
async fn conflicted(count: usize) -> (World, Vec<ClaimId>) {
    let w = world(no_model()).await;
    let subj = w.subject("Acme", None).await;
    let mut ids = Vec::new();
    for i in 0..count {
        ids.push(
            w.assert(claim(
                subj,
                "terms",
                &format!("net{i}"),
                &format!("Acme net {i}"),
            ))
            .await,
        );
    }
    w.engine
        .detect(&w.sys(), &main(), &ids[1..], ts())
        .await
        .unwrap();
    (w, ids)
}

#[tokio::test]
async fn a_conflict_left_with_one_side_is_closed_as_withdrawn_with_its_question() {
    let (w, ids) = conflicted(2).await;
    assert_eq!(w.conflicts().await[0].value.status, ConflictStatus::Open);
    assert_eq!(w.questions().await[0].value.status, QuestionStatus::Open);

    // Nothing retracted: nothing to do, and no commit.
    let head = w.head().await;
    let none = w
        .engine
        .close_withdrawn(&w.sys(), &main(), ts())
        .await
        .unwrap();
    assert!(none.commit.is_none() && none.closed.is_empty());
    assert_eq!(w.head().await, head);

    retract(&w, ids[0]).await;
    let done = w
        .engine
        .close_withdrawn(&w.sys(), &main(), ts())
        .await
        .unwrap();
    let c = &w.conflicts().await[0];
    assert_eq!(done.closed, vec![c.value.id]);
    assert_eq!(c.value.status, ConflictStatus::Dismissed);
    assert!(c.value.resolution.is_none(), "nobody decided");
    let node = w
        .store()
        .get_node(&w.sys(), &ko_store::Ref::main(), c.value.id.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(node.props[CLOSED_REASON_PROP], WITHDRAWN_REASON);
    assert_eq!(WITHDRAWN_REASON, "a side was withdrawn");
    let q = &w.questions().await[0].value;
    assert_eq!(q.status, QuestionStatus::Dropped);
    assert_eq!(done.questions, vec![q.id]);
    assert!(done.commit.is_some());

    // Idempotent.
    let again = w
        .engine
        .close_withdrawn(&w.sys(), &main(), ts())
        .await
        .unwrap();
    assert!(again.commit.is_none());
}

#[tokio::test]
async fn a_conflict_with_two_living_sides_stays_open_without_the_retracted_claim() {
    let (w, ids) = conflicted(3).await;
    assert_eq!(w.conflicts().await.len(), 1);
    assert_eq!(w.conflicts().await[0].value.claims.len(), 3);
    retract(&w, ids[1]).await;
    let done = w
        .engine
        .close_withdrawn(&w.sys(), &main(), ts())
        .await
        .unwrap();
    assert!(done.closed.is_empty());
    let c = &w.conflicts().await[0].value;
    assert_eq!(c.status, ConflictStatus::Open);
    assert!(!c.claims.contains(&ids[1]));
    assert_eq!(c.claims.len(), 2);
    assert_eq!(w.questions().await[0].value.status, QuestionStatus::Open);
}

#[tokio::test]
async fn close_withdrawn_needs_a_system_ctx() {
    let (w, _) = conflicted(2).await;
    let r = w
        .engine
        .close_withdrawn(&w.admin_ctx(), &main(), ts())
        .await;
    assert!(r.is_err());
}
