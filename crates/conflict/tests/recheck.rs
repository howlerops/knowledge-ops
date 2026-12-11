#![allow(clippy::unwrap_used)]
//! Spec 0199: what a re-check pass is built from. The pass itself (queue jobs, cursor, cap) is
//! `ko-worker`'s; here: the claims it covers, the detection it runs on claims that are already
//! saved, no duplicate for a known pair in any of its states, and the record it keeps.

mod common;

use common::*;
use ko_conflict::recheck::{Lower, RecheckPass, RecheckStatus, Scope, claims_in_scope, read_pass};
use ko_conflict::{DetectConfig, STRUCTURAL_HINT};
use ko_kernel::*;
use ko_models::{ChatRequest, MockChat, Purpose};
use ko_store::Ref;

/// A judge that says "contradicts" for every candidate marked as the structural rule's match.
fn judge() -> MockChat {
    MockChat::new().with_handler(|req: &ChatRequest| {
        assert_eq!(req.purpose, Purpose::ConflictCheck);
        let results: Vec<_> = req.messages[0]
            .content
            .lines()
            .filter(|l| l.contains(STRUCTURAL_HINT))
            .filter_map(|l| l.strip_prefix('[')?.split_once(']')?.0.parse::<i64>().ok())
            .map(|i| serde_json::json!({"index": i, "relation": "contradicts", "explanation": "x"}))
            .collect();
        Ok(reply(serde_json::json!({ "results": results })))
    })
}

async fn saved_pair(w: &World, predicate: &str) -> (ClaimId, ClaimId) {
    let subject = w.subject("Acme", None).await;
    let a = w
        .assert(claim(
            subject,
            predicate,
            "30",
            &format!("Acme {predicate} is 30"),
        ))
        .await;
    let b = w
        .assert(claim(
            subject,
            predicate,
            "60",
            &format!("Acme {predicate} is 60"),
        ))
        .await;
    (a, b)
}

#[tokio::test]
async fn the_scope_is_the_active_facts_asserted_by_the_start_in_id_order() {
    let w = world_with(judge(), DetectConfig::default()).await;
    let subject = w.subject("Acme", None).await;
    let mut ids = Vec::new();
    for i in 0..4 {
        ids.push(
            w.assert(claim(
                subject,
                &format!("p{i}"),
                "x",
                &format!("Acme p{i} is x"),
            ))
            .await,
        );
    }
    // A retracted claim, a perception and a claim asserted after the start are not covered.
    let mut retracted = w.claim_rec(ids[0]).await;
    retracted.value.status = ClaimStatus::Retracted;
    let mut perception = claim(subject, "mood", "high", "Acme morale is high");
    perception.kind = ClaimKind::Perception;
    let mut later = claim(subject, "later", "x", "Acme later is x");
    later.asserted_at = ts() + chrono::Duration::days(1);
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.put(retracted).unwrap();
    tx.commit_at(Cause::Human, "retract", vec![], ts())
        .await
        .unwrap();
    w.assert(perception).await;
    w.assert(later).await;

    let covers = Scope {
        lower: Lower::Start,
        as_of: ts(),
    };
    let scope = claims_in_scope(&w.graph, &w.sys(), &main(), &covers)
        .await
        .unwrap();
    let mut want = ids[1..].to_vec();
    want.sort();
    let mut got: Vec<_> = scope.iter().map(|m| m.id).collect();
    got.sort();
    assert_eq!(got, want);
    // After the last of them, nothing is left; after the first, all but it.
    let after = |m| Scope {
        lower: Lower::After(m),
        as_of: ts(),
    };
    let last = *scope.last().unwrap();
    assert!(
        claims_in_scope(&w.graph, &w.sys(), &main(), &after(last))
            .await
            .unwrap()
            .is_empty()
    );
    let rest = claims_in_scope(&w.graph, &w.sys(), &main(), &after(scope[0]))
        .await
        .unwrap();
    assert_eq!(rest, scope[1..].to_vec());
}

#[tokio::test]
async fn detecting_saved_claims_finds_what_was_never_checked_and_says_what_it_recorded() {
    let w = world_with(judge(), DetectConfig::default()).await;
    let (a, b) = saved_pair(&w, "terms").await;
    assert!(w.conflicts().await.is_empty(), "nothing ran at save time");
    let found = w
        .engine
        .detect(&w.sys(), &main(), &[a, b], ts())
        .await
        .unwrap();
    assert_eq!(found.contradictions.len(), 1);
    assert_eq!(found.opened.len(), 1);
    assert_eq!(w.conflicts().await.len(), 1);
}

#[tokio::test]
async fn a_known_pair_is_not_recorded_again_open_resolved_or_dismissed() {
    let w = world_with(judge(), DetectConfig::default()).await;
    let open = saved_pair(&w, "open_terms").await;
    let resolved = saved_pair(&w, "resolved_terms").await;
    let dismissed = saved_pair(&w, "dismissed_terms").await;
    for (a, b) in [open, resolved, dismissed] {
        w.engine
            .detect(&w.sys(), &main(), &[a, b], ts())
            .await
            .unwrap();
    }
    let all = w.conflicts().await;
    assert_eq!(all.len(), 3);
    let of = |pair: (ClaimId, ClaimId)| {
        all.iter()
            .find(|c| c.value.claims.contains(&pair.0))
            .unwrap()
            .value
            .id
    };
    w.engine
        .resolve(
            &w.admin_ctx(),
            &main(),
            of(resolved),
            Some(resolved.0),
            "it is 30",
            ts(),
        )
        .await
        .unwrap();
    w.engine
        .resolve(
            &w.admin_ctx(),
            &main(),
            of(dismissed),
            None,
            "both can be true",
            ts(),
        )
        .await
        .unwrap();
    let before: Vec<_> = w
        .conflicts()
        .await
        .into_iter()
        .map(|c| (c.value.id, c.value.status, c.value.claims))
        .collect();
    let questions = w.questions().await.len();

    // Everything again, in a different order: nothing new, nothing re-opened.
    let all_ids = [
        open.0,
        open.1,
        resolved.0,
        resolved.1,
        dismissed.0,
        dismissed.1,
    ];
    let mut reversed = all_ids.to_vec();
    reversed.reverse();
    for batch in [all_ids.to_vec(), reversed] {
        let again = w
            .engine
            .detect(&w.sys(), &main(), &batch, ts())
            .await
            .unwrap();
        assert!(again.contradictions.is_empty(), "{again:?}");
        assert!(again.opened.is_empty());
    }
    let after: Vec<_> = w
        .conflicts()
        .await
        .into_iter()
        .map(|c| (c.value.id, c.value.status, c.value.claims))
        .collect();
    assert_eq!(before, after);
    assert_eq!(w.questions().await.len(), questions);
    let statuses: Vec<_> = after.iter().map(|(_, s, _)| s.clone()).collect();
    assert!(statuses.contains(&ConflictStatus::Open));
    assert!(statuses.contains(&ConflictStatus::Resolved));
    assert!(statuses.contains(&ConflictStatus::Dismissed));
}

#[tokio::test]
async fn an_engine_with_another_model_asks_that_model_and_shares_the_rest() {
    let w = world_with(judge(), DetectConfig::default()).await;
    let (a, b) = saved_pair(&w, "terms").await;
    let other = std::sync::Arc::new(judge());
    let engine = w.engine.with_model(other.clone());
    engine
        .detect(&w.sys(), &main(), &[a, b], ts())
        .await
        .unwrap();
    assert!(!other.requests().is_empty());
    assert!(
        w.model.requests().is_empty(),
        "the first model was not asked"
    );
    assert_eq!(w.conflicts().await.len(), 1);
}

#[tokio::test]
async fn the_pass_record_is_one_internal_node_that_reads_back() {
    let w = world_with(judge(), DetectConfig::default()).await;
    let store = w.store();
    assert!(
        read_pass(&*store, &w.sys(), &Ref::main())
            .await
            .unwrap()
            .is_none()
    );
    let mut pass = RecheckPass::begin(uuid::Uuid::from_u128(1), 9, 40, ts());
    for round in 0..2 {
        pass.checked = round;
        let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
        tx.put_node(pass.to_node().unwrap()).unwrap();
        tx.commit_at(Cause::Human, "pass", vec![], ts())
            .await
            .unwrap();
    }
    let back = read_pass(&*store, &w.sys(), &Ref::main())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(back, pass);
    assert_eq!(back.status, RecheckStatus::Running);
    assert_eq!(back.calls_left(), 40);
    // One node, not one per write.
    let nodes = ko_store::Store::nodes_by_type(
        &*store,
        &w.sys(),
        &Ref::main(),
        &TypeName::new(ko_conflict::recheck::PASS_TYPE),
    )
    .await
    .unwrap();
    assert_eq!(nodes.len(), 1);
}
