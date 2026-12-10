#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use chrono::Duration;
use common::*;
use ko_conflict::{ConflictEngine, DetectConfig, MAX_RECHECKS};
use ko_kernel::*;
use ko_models::{MockChat, ModelError, Purpose};
use serde_json::json;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Every candidate is judged unrelated.
    Unrelated,
    /// Every candidate is judged contradictory.
    Contradict,
    /// The reply is cut off, every time.
    Truncated,
    /// The next reply is cut off, then `Contradict`.
    TruncatedOnce,
}

type Switch = Arc<Mutex<Mode>>;

fn scripted(mode: Switch) -> MockChat {
    MockChat::new().with_handler(move |req| {
        let mut m = mode.lock().unwrap();
        match *m {
            Mode::Truncated => {
                return Err(ModelError::Truncated {
                    purpose: Purpose::ConflictCheck,
                    max_tokens: 4096,
                });
            }
            Mode::TruncatedOnce => {
                *m = Mode::Contradict;
                return Err(ModelError::Truncated {
                    purpose: Purpose::ConflictCheck,
                    max_tokens: 4096,
                });
            }
            _ => {}
        }
        let rel = if *m == Mode::Contradict {
            "contradicts"
        } else {
            "unrelated"
        };
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .map(|(i, _)| json!({"index": i, "relation": rel, "explanation": "scripted"}))
            .collect();
        Ok(reply(json!({ "results": results })))
    })
}

fn later(secs: i64, mut c: Claim) -> Claim {
    c.asserted_at = ts() + Duration::seconds(secs);
    c
}

/// An open conflict between "net 30" and "net 60" about Acme.
struct Setup {
    w: World,
    mode: Switch,
    acme: NodeId,
    sides: [ClaimId; 2],
}

async fn setup() -> Setup {
    let mode: Switch = Arc::new(Mutex::new(Mode::Contradict));
    let w = world_with(scripted(mode.clone()), DetectConfig::default()).await;
    let acme = w.subject("Acme", None).await;
    let a = w
        .assert(later(1, claim(acme, "terms", "net30", "Acme pays net 30")))
        .await;
    let b = w
        .assert(later(2, claim(acme, "terms", "net60", "Acme pays net 60")))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[b], ts())
        .await
        .unwrap();
    assert_eq!(w.conflicts().await.len(), 1);
    *mode.lock().unwrap() = Mode::Unrelated;
    Setup {
        w,
        mode,
        acme,
        sides: [a, b],
    }
}

fn calls(w: &World) -> usize {
    w.model.requests().len()
}

#[tokio::test]
async fn a_third_claim_the_pairwise_pass_missed_joins_through_the_sweep() {
    let s = setup().await;
    let w = &s.w;
    let c = w
        .assert(later(
            3,
            claim(s.acme, "terms", "net45", "Acme pays net 45"),
        ))
        .await;
    // The pairwise pass sees it and finds nothing.
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[c], ts())
        .await
        .unwrap();
    assert!(d.conflicts.is_empty());
    assert_eq!(w.conflicts().await[0].value.claims.len(), 2);

    *s.mode.lock().unwrap() = Mode::Contradict;
    let before = calls(w);
    let done = w
        .engine
        .close_withdrawn(&w.sys(), &main(), ts())
        .await
        .unwrap();
    assert_eq!(
        calls(w) - before,
        1,
        "one call for the one claim and conflict"
    );
    assert_eq!(done.sweep.joined.len(), 1);
    assert!(done.commit.is_some());

    let conflicts = w.conflicts().await;
    assert_eq!(conflicts.len(), 1, "no second conflict");
    assert_eq!(conflicts[0].value.claims.len(), 3);
    assert!(conflicts[0].value.claims.contains(&c));

    // Resolving for net 30 supersedes both others.
    w.engine
        .resolve(
            &w.admin_ctx(),
            &main(),
            conflicts[0].value.id,
            Some(s.sides[0]),
            "contract says 30",
            ts(),
        )
        .await
        .unwrap();
    assert_eq!(w.claim_rec(c).await.value.status, ClaimStatus::Superseded);
    assert_eq!(
        w.claim_rec(s.sides[1]).await.value.status,
        ClaimStatus::Superseded
    );
}

#[tokio::test]
async fn a_second_pass_makes_no_model_call() {
    let s = setup().await;
    let w = &s.w;
    let c = w
        .assert(later(
            3,
            claim(s.acme, "terms", "net45", "Acme pays net 45"),
        ))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[c], ts())
        .await
        .unwrap();
    // Judged unrelated by the sweep too: still remembered as swept.
    w.engine.sweep(&w.sys(), &main(), ts()).await.unwrap();
    let after_first = calls(w);
    let head = w.head().await;
    let again = w.engine.sweep(&w.sys(), &main(), ts()).await.unwrap();
    assert_eq!(calls(w), after_first);
    assert!(again.commits.is_empty());
    assert_eq!(w.head().await, head);
}

#[tokio::test]
async fn no_call_when_every_side_is_already_in_the_conflict() {
    let s = setup().await;
    let before = calls(&s.w);
    let done = s.w.engine.sweep(&s.w.sys(), &main(), ts()).await.unwrap();
    assert_eq!(calls(&s.w), before);
    assert_eq!(done.checks, 0);
    assert!(done.commits.is_empty());
}

#[tokio::test]
async fn an_unusable_reply_is_checked_again_next_pass_and_stops_after_three() {
    let s = setup().await;
    let w = &s.w;
    let c = w
        .assert(later(
            3,
            claim(s.acme, "terms", "net45", "Acme pays net 45"),
        ))
        .await;
    *s.mode.lock().unwrap() = Mode::Truncated;
    let start = calls(w);
    w.engine
        .detect(&w.sys(), &main(), &[c], ts())
        .await
        .unwrap();
    assert_eq!(calls(w), start + 1);

    let mut last = calls(w);
    let mut per_pass = Vec::new();
    for _ in 0..(MAX_RECHECKS as usize + 2) {
        let done = w.engine.sweep(&w.sys(), &main(), ts()).await.unwrap();
        per_pass.push((calls(w) - last, done.rechecked.len()));
        last = calls(w);
    }
    // Three passes check the claim again (pairwise and sweep); then it is given up.
    assert!(per_pass[..3].iter().all(|(n, r)| *n == 2 && *r == 1));
    assert!(per_pass[3..].iter().all(|(n, r)| *n == 0 && *r == 0));
    assert_eq!(w.conflicts().await[0].value.claims.len(), 2);
}

#[tokio::test]
async fn a_recheck_that_works_joins_the_claim() {
    let s = setup().await;
    let w = &s.w;
    let c = w
        .assert(later(
            3,
            claim(s.acme, "terms", "net45", "Acme pays net 45"),
        ))
        .await;
    *s.mode.lock().unwrap() = Mode::TruncatedOnce;
    w.engine
        .detect(&w.sys(), &main(), &[c], ts())
        .await
        .unwrap();
    assert_eq!(w.conflicts().await[0].value.claims.len(), 2);
    let done = w.engine.sweep(&w.sys(), &main(), ts()).await.unwrap();
    assert_eq!(done.rechecked, vec![c]);
    assert_eq!(w.conflicts().await[0].value.claims.len(), 3);
    // Not checked again.
    let n = calls(w);
    let done = w.engine.sweep(&w.sys(), &main(), ts()).await.unwrap();
    assert!(done.rechecked.is_empty());
    assert_eq!(calls(w), n);
}

#[tokio::test]
async fn claims_about_another_subject_are_never_swept_in() {
    let s = setup().await;
    let w = &s.w;
    let other = w.subject("Globex", None).await;
    w.assert(later(
        3,
        claim(other, "terms", "net45", "Globex pays net 45"),
    ))
    .await;
    *s.mode.lock().unwrap() = Mode::Contradict;
    let before = calls(w);
    let done = w.engine.sweep(&w.sys(), &main(), ts()).await.unwrap();
    assert_eq!(calls(w), before);
    assert!(done.joined.is_empty());
    assert_eq!(w.conflicts().await[0].value.claims.len(), 2);
}

#[tokio::test]
async fn erased_superseded_and_older_claims_are_not_swept() {
    let s = setup().await;
    let w = &s.w;
    let mut ids = Vec::new();
    for (i, status) in [ClaimStatus::Retracted, ClaimStatus::Superseded]
        .into_iter()
        .enumerate()
    {
        let mut c = later(
            3 + i as i64,
            claim(s.acme, "terms", "x", "Acme pays net 90"),
        );
        c.status = status;
        ids.push(w.assert(c).await);
    }
    // Created before the conflict's oldest member.
    let mut old = claim(s.acme, "terms", "net15", "Acme pays net 15");
    old.asserted_at = ts() - Duration::seconds(100);
    w.assert(old).await;
    *s.mode.lock().unwrap() = Mode::Contradict;
    let before = calls(w);
    let done = w.engine.sweep(&w.sys(), &main(), ts()).await.unwrap();
    assert_eq!(calls(w), before);
    assert!(done.joined.is_empty());
    assert_eq!(w.conflicts().await[0].value.claims.len(), 2);
}

#[tokio::test]
async fn without_a_model_the_structural_rule_decides_the_sweep() {
    let w = world(no_model()).await;
    let acme = w.subject("Acme", None).await;
    let a = w
        .assert(later(1, claim(acme, "terms", "net30", "Acme pays net 30")))
        .await;
    let b = w
        .assert(later(2, claim(acme, "terms", "net60", "Acme pays net 60")))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[b], ts())
        .await
        .unwrap();
    // Added without a pairwise pass (its detection was lost).
    let c = w
        .assert(later(3, claim(acme, "terms", "net45", "Acme pays net 45")))
        .await;
    let done = w.engine.sweep(&w.sys(), &main(), ts()).await.unwrap();
    assert_eq!(done.joined.len(), 1);
    let conflicts = w.conflicts().await;
    assert_eq!(conflicts.len(), 1);
    assert!(conflicts[0].value.claims.contains(&a) && conflicts[0].value.claims.contains(&c));
    let _ = ConflictEngine::new;
}

#[tokio::test]
async fn resolution_applies_to_a_claim_found_contradicting_the_winner() {
    // A contradiction edge to the winner that never became a conflict side.
    let w = world(no_model()).await;
    let acme = w.subject("Acme", None).await;
    let a = w
        .assert(later(1, claim(acme, "terms", "net30", "Acme pays net 30")))
        .await;
    let b = w
        .assert(later(2, claim(acme, "terms", "net60", "Acme pays net 60")))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[b], ts())
        .await
        .unwrap();
    let c = w
        .assert(later(3, claim(acme, "terms", "net45", "Acme pays net 45")))
        .await;
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.link(CONTRADICTS, c.into(), a.into());
    tx.commit_at(Cause::Human, "edge", vec![], ts())
        .await
        .unwrap();
    let conflict = w.conflicts().await[0].value.id;
    w.engine
        .resolve(&w.admin_ctx(), &main(), conflict, Some(a), "30", ts())
        .await
        .unwrap();
    assert_eq!(w.claim_rec(c).await.value.status, ClaimStatus::Superseded);
    assert_eq!(w.claim_rec(a).await.value.status, ClaimStatus::Active);
}
