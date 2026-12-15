#![allow(clippy::unwrap_used)]
//! Spec 0192 (ADR 0020): the model phase of detection runs apart from its write. A plan is
//! written only if the claims it names are as the model saw them; otherwise it is stale and the
//! caller plans again.

mod common;

use common::*;
use ko_conflict::{Applied, DetectConfig};
use ko_kernel::*;
use ko_models::{MockChat, Purpose};
use serde_json::json;

async fn contradicting_world(config: DetectConfig) -> World {
    world_with(
        MockChat::new().with_handler(|req| {
            assert_eq!(req.purpose, Purpose::ConflictCheck);
            let results: Vec<_> = candidates_of(req)
                .into_iter()
                .map(|(i, _)| json!({ "index": i, "relation": "contradicts", "explanation": "x" }))
                .collect();
            Ok(reply(json!({ "results": results })))
        }),
        config,
    )
    .await
}

async fn setup(w: &World) -> (NodeId, Vec<ClaimId>) {
    let acme = w.subject("Acme", None).await;
    w.assert(claim(acme, "payment terms", "net30", "Acme pays net 30."))
        .await;
    let a = w
        .assert(claim(acme, "payment terms", "net60", "Acme pays net 60."))
        .await;
    (acme, vec![a])
}

async fn outcome(w: &World) -> Vec<String> {
    let mut out = Vec::new();
    for c in w.conflicts().await {
        let mut sides = Vec::new();
        for id in &c.value.claims {
            sides.push(w.claim_rec(*id).await.value.statement);
        }
        sides.sort();
        out.push(format!("{:?} {sides:?}", c.value.status));
    }
    out.sort();
    out
}

/// Rewrites a claim as another writer would: same id, other text.
async fn rewrite(w: &World, id: ClaimId, f: impl FnOnce(&mut Claim)) {
    let mut rec = w.claim_rec(id).await;
    f(&mut rec.value);
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.put(rec).unwrap();
    tx.commit_at(Cause::Human, "edit claim", vec![], ts())
        .await
        .unwrap();
}

#[tokio::test]
async fn plan_then_apply_records_what_detect_records() {
    let direct = contradicting_world(DetectConfig::default()).await;
    let (_, new) = setup(&direct).await;
    direct
        .engine
        .detect(&direct.sys(), &main(), &new, ts())
        .await
        .unwrap();

    let w = contradicting_world(DetectConfig::default()).await;
    let (_, new) = setup(&w).await;
    let plan = w
        .engine
        .plan_detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap();
    assert!(!plan.is_empty());
    assert!(w.conflicts().await.is_empty(), "planning writes nothing");
    let head = w.head().await;
    let Applied::Done(found) = w
        .engine
        .apply_detect(&w.sys(), &main(), &plan, ts())
        .await
        .unwrap()
    else {
        panic!("stale");
    };
    assert_eq!(found.conflicts.len(), 1);
    assert_ne!(w.head().await, head);
    assert_eq!(outcome(&w).await, outcome(&direct).await);
    assert_eq!(w.model.requests().len(), direct.model.requests().len());
}

#[tokio::test]
async fn a_plan_with_nothing_found_writes_no_commit() {
    let w = world_with(
        MockChat::new().with_handler(|req| {
            let results: Vec<_> = candidates_of(req)
                .into_iter()
                .map(|(i, _)| json!({ "index": i, "relation": "unrelated", "explanation": "x" }))
                .collect();
            Ok(reply(json!({ "results": results })))
        }),
        DetectConfig::default(),
    )
    .await;
    let (_, new) = setup(&w).await;
    let plan = w
        .engine
        .plan_detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap();
    assert!(
        plan.is_empty(),
        "{:?} {}",
        plan.findings(),
        plan.is_structural()
    );
    let head = w.head().await;
    let Applied::Done(found) = w
        .engine
        .apply_detect(&w.sys(), &main(), &plan, ts())
        .await
        .unwrap()
    else {
        panic!("stale");
    };
    assert!(found.commit.is_none());
    assert_eq!(w.head().await, head);
}

#[tokio::test]
async fn a_claim_changed_after_the_plan_makes_it_stale_and_writes_nothing() {
    let w = contradicting_world(DetectConfig::default()).await;
    let (_, new) = setup(&w).await;
    let plan = w
        .engine
        .plan_detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap();
    rewrite(&w, new[0], |c| c.statement = "Acme pays net 45.".into()).await;
    let head = w.head().await;
    let applied = w
        .engine
        .apply_detect(&w.sys(), &main(), &plan, ts())
        .await
        .unwrap();
    assert!(matches!(applied, Applied::Stale));
    assert_eq!(w.head().await, head);
    assert!(w.conflicts().await.is_empty());

    // Planned again from the new head, it is valid.
    let again = w
        .engine
        .plan_detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap();
    assert!(matches!(
        w.engine
            .apply_detect(&w.sys(), &main(), &again, ts())
            .await
            .unwrap(),
        Applied::Done(_)
    ));
}

#[tokio::test]
async fn a_claim_of_the_other_side_retracted_after_the_plan_makes_it_stale() {
    let w = contradicting_world(DetectConfig::default()).await;
    let (acme, new) = setup(&w).await;
    let plan = w
        .engine
        .plan_detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap();
    let old = plan.findings()[0].1;
    let _ = acme;
    rewrite(&w, old, |c| c.status = ClaimStatus::Retracted).await;
    assert!(matches!(
        w.engine
            .apply_detect(&w.sys(), &main(), &plan, ts())
            .await
            .unwrap(),
        Applied::Stale
    ));
    assert!(w.conflicts().await.is_empty());
}

#[tokio::test]
async fn saves_and_unrelated_claims_between_plan_and_apply_do_not_make_it_stale() {
    let w = contradicting_world(DetectConfig::default()).await;
    let (_, new) = setup(&w).await;
    let plan = w
        .engine
        .plan_detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap();
    let asked = w.model.requests().len();
    // A claim about another subject, and a belief-only change to the new claim.
    let other = w.subject("Globex", None).await;
    w.assert(claim(
        other,
        "payment terms",
        "net10",
        "Globex pays net 10.",
    ))
    .await;
    rewrite(&w, new[0], |c| c.belief = LogOdds::ZERO).await;
    let applied = w
        .engine
        .apply_detect(&w.sys(), &main(), &plan, ts())
        .await
        .unwrap();
    assert!(matches!(applied, Applied::Done(_)));
    assert_eq!(w.conflicts().await.len(), 1);
    assert_eq!(w.model.requests().len(), asked, "nothing asked again");
}

/// Spec 0226: a re-check pass counts the claims the model gave no usable answer for; a plan
/// carries them to its `Detection`, as `detect` returns them, whether it writes or not.
#[tokio::test]
async fn a_plan_keeps_the_claims_the_model_gave_no_answer_for() {
    fn unusable() -> MockChat {
        MockChat::new().with_handler(|_| {
            Err(ko_models::ModelError::SchemaViolation(
                "not the schema".into(),
            ))
        })
    }
    let direct = world_with(unusable(), DetectConfig::default()).await;
    let (_, new) = setup(&direct).await;
    let found = direct
        .engine
        .detect(&direct.sys(), &main(), &new, ts())
        .await
        .unwrap();
    assert_eq!(found.unchecked, new);

    let w = world_with(unusable(), DetectConfig::default()).await;
    let (_, new) = setup(&w).await;
    let plan = w
        .engine
        .plan_detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap();
    assert!(plan.is_empty(), "nothing to write");
    assert_eq!(plan.unchecked(), new.as_slice());
    let Applied::Done(applied) = w
        .engine
        .apply_detect(&w.sys(), &main(), &plan, ts())
        .await
        .unwrap()
    else {
        panic!("stale");
    };
    assert_eq!(applied.unchecked, new, "as `detect` gives them");
    assert!(applied.commit.is_none());

    // With a finding as well: the written detection carries them too.
    let mixed = world_with(
        MockChat::new().with_handler(|req| {
            if req.messages[0]
                .content
                .starts_with("New statement:\nAcme pays net 20.")
            {
                return Err(ko_models::ModelError::SchemaViolation("no".into()));
            }
            let results: Vec<_> = candidates_of(req)
                .into_iter()
                .map(|(i, _)| json!({ "index": i, "relation": "contradicts", "explanation": "x" }))
                .collect();
            Ok(reply(json!({ "results": results })))
        }),
        DetectConfig::default(),
    )
    .await;
    let (acme, mut new) = setup(&mixed).await;
    new.push(
        mixed
            .assert(claim(acme, "payment terms", "net20", "Acme pays net 20."))
            .await,
    );
    let plan = mixed
        .engine
        .plan_detect(&mixed.sys(), &main(), &new, ts())
        .await
        .unwrap();
    assert!(!plan.is_empty());
    let Applied::Done(applied) = mixed
        .engine
        .apply_detect(&mixed.sys(), &main(), &plan, ts())
        .await
        .unwrap()
    else {
        panic!("stale");
    };
    assert!(applied.commit.is_some());
    assert_eq!(applied.unchecked, vec![new[1]]);
}
