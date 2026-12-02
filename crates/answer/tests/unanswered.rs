#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_answer::{AnswerConfig, Outcome, Step, UnansweredReason};
use ko_belief::{Assertion, BeliefConfig, BeliefEngine, ClaimEvidence, score};
use ko_kernel::*;
use ko_models::Purpose;
use ko_store::Ref;
use serde_json::{Value, json};

async fn acme(t: &T) -> NodeId {
    let acme = t.node("Customer", "Acme").await;
    t.claim(acme, "Acme pays net 30", 0.8, &[], &[]).await;
    acme
}

/// The outcome's reason, checked against the last step as well.
async fn reason_of(t: &T, question: &str) -> UnansweredReason {
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), question).await;
    let Outcome::Unanswered {
        reason, question, ..
    } = out.unwrap()
    else {
        panic!("expected Unanswered");
    };
    assert!(question.is_some(), "queued");
    let reason = reason.expect("a reason is always given");
    match steps.last() {
        Some(Step::Unanswered { reason: r, .. }) => assert_eq!(r.as_ref(), Some(&reason)),
        other => panic!("{other:?}"),
    }
    reason
}

#[tokio::test]
async fn reason_no_candidates() {
    let t = T::scripted(router_reply("Ok.", &["nothing"]), answer_reply(&[1], 0.9)).await;
    let reason = reason_of(&t, "zzzz qqqq").await;
    assert_eq!(reason, UnansweredReason::NoCandidates);
    assert_eq!(reason.kind(), "no_candidates");
    assert!(t.requests_for(Purpose::Answer).is_empty());
}

#[tokio::test]
async fn reason_model_said_not_answerable() {
    let t = T::scripted(
        router_reply("Ok.", &["Acme"]),
        json!({"answerable": false, "answer": "No.", "used": [1], "confidence": 0.9}),
    )
    .await;
    acme(&t).await;
    let reason = reason_of(&t, "Tell me about Acme").await;
    assert_eq!(reason, UnansweredReason::ModelSaidNotAnswerable);
    assert_eq!(reason.kind(), "model_said_not_answerable");
}

#[tokio::test]
async fn reason_no_valid_citations() {
    // Answerable, but it cites only a statement that does not exist.
    let t = T::scripted(router_reply("Ok.", &["Acme"]), answer_reply(&[42], 0.9)).await;
    acme(&t).await;
    let reason = reason_of(&t, "Tell me about Acme").await;
    assert_eq!(reason, UnansweredReason::NoValidCitations);
    assert_eq!(reason.kind(), "no_valid_citations");

    // Nothing cited at all is the same reason.
    let t = T::scripted(router_reply("Ok.", &["Acme"]), answer_reply(&[], 0.9)).await;
    acme(&t).await;
    assert_eq!(
        reason_of(&t, "Tell me about Acme").await,
        UnansweredReason::NoValidCitations
    );
}

#[tokio::test]
async fn reason_low_confidence_carries_both_numbers() {
    let t = T::scripted(router_reply("Ok.", &["Acme"]), answer_reply(&[1], 0.1)).await;
    acme(&t).await;
    let reason = reason_of(&t, "Tell me about Acme").await;
    let UnansweredReason::LowConfidence {
        confidence,
        min_confidence,
    } = reason
    else {
        panic!("{reason:?}");
    };
    assert!((confidence - 0.1).abs() < 1e-9, "{confidence}");
    assert!((min_confidence - 0.35).abs() < 1e-9);
    assert_eq!(reason.kind(), "low_confidence");

    // The cited claims' own probability can be the lower number.
    let t = T::scripted(router_reply("Ok.", &["Acme"]), answer_reply(&[1], 0.95)).await;
    let acme = t.node("Customer", "Acme").await;
    t.claim(acme, "Acme pays net 30", 0.2, &[], &[]).await;
    let UnansweredReason::LowConfidence { confidence, .. } =
        reason_of(&t, "Tell me about Acme").await
    else {
        panic!("expected low_confidence");
    };
    assert!((confidence - 0.2).abs() < 1e-6, "{confidence}");
}

#[tokio::test]
async fn read_only_ask_gives_the_reason_too() {
    let t = T::scripted(
        router_reply("Ok.", &["Acme"]),
        json!({"answerable": false, "answer": "No.", "used": [], "confidence": 0.9}),
    )
    .await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let sink = ko_answer::CollectSteps::new();
    let out = t
        .engine
        .ask_read_only(&t.ctx(grace), "Tell me about Acme", &sink, ts())
        .await
        .unwrap();
    let Outcome::Unanswered {
        question, reason, ..
    } = out
    else {
        panic!("expected Unanswered");
    };
    assert_eq!(question, None);
    assert_eq!(reason, Some(UnansweredReason::ModelSaidNotAnswerable));
}

#[test]
fn json_without_a_reason_still_parses() {
    let old: Outcome =
        serde_json::from_value(json!({"Unanswered": {"text": "t", "question": null}})).unwrap();
    assert_eq!(
        old,
        Outcome::Unanswered {
            text: "t".into(),
            question: None,
            reason: None
        }
    );
    let old: Step =
        serde_json::from_value(json!({"Unanswered": {"text": "t", "question": null}})).unwrap();
    assert!(matches!(old, Step::Unanswered { reason: None, .. }));
    // And a reason round-trips with its kind and numbers spelled out.
    let r = UnansweredReason::LowConfidence {
        confidence: 0.2,
        min_confidence: 0.35,
    };
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(
        v,
        json!({"kind": "low_confidence", "confidence": 0.2, "min_confidence": 0.35})
    );
    assert_eq!(
        serde_json::to_value(UnansweredReason::NoCandidates).unwrap(),
        json!({"kind": "no_candidates"})
    );
}

// ---- change 5: does the engine's own arithmetic punish fresh knowledge? ------------------

/// A claim as the interview pipeline leaves it: one assertion from an interview turn by a
/// person nobody has a track record for, belief then recomputed by the belief engine.
/// Returns the claim and the probability the engine will see.
async fn fresh_interview_claim(t: &T, subject: NodeId, statement: &str) -> (ClaimId, f64) {
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    let source = Source {
        id: SourceId::new(),
        kind: SourceKind::InterviewTurn,
        uri: None,
        content: SourceContent::Inline {
            text: statement.into(),
            language: "en".into(),
        },
        author: Some(t.admin),
        captured_at: ts(),
    };
    let sid = tx.add_source(Record::new(source)).unwrap();
    let claim = Claim {
        id: ClaimId::new(),
        subject,
        predicate: "payment terms".into(),
        object: ClaimObject::Value(json!("net30")),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: ts(),
    };
    let id = tx.assert_claim(claim, &[sid], None, &[]).unwrap();
    tx.commit_at(Cause::Human, "extract", Vec::new(), ts())
        .await
        .unwrap();
    let beliefs = BeliefEngine::new(t.graph.clone(), BeliefConfig::default());
    let done = beliefs
        .recompute(&t.sys(), &BranchName::main(), &[id], ts())
        .await
        .unwrap();
    assert!(done.commit.is_some(), "the belief changed from 0.5");
    let view = t.graph.view(&t.sys(), &Ref::main()).await.unwrap();
    let p = view
        .record::<Claim>(id.into())
        .await
        .unwrap()
        .unwrap()
        .value
        .belief
        .probability();
    (id, p)
}

fn answer(extra: Value) -> Value {
    let mut base = json!({"answer": "Acme pays net 30 [1]."});
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    base
}

#[tokio::test]
async fn a_fresh_interview_claim_is_not_unanswered_by_the_engines_arithmetic() {
    let cfg = AnswerConfig::default();

    // What a single interview assertion is worth, today and after decades.
    let now = ts();
    let evidence = |at| ClaimEvidence {
        assertions: vec![Assertion {
            source_kind: SourceKind::InterviewTurn,
            origin: "ada".into(),
            reliability: 0.5,
            at,
        }],
        supports: Vec::new(),
        contradicts: Vec::new(),
        resolution: None,
        half_life_days: None,
    };
    let fresh = score(&BeliefConfig::default(), &evidence(now), now)
        .belief
        .probability();
    assert!((fresh - 0.70).abs() < 1e-9, "{fresh}");
    // Evidence only decays towards 0.5, never below it: even after 30 years the claim is
    // still above the threshold.
    let later = now + chrono::Duration::days(365 * 30);
    let old = score(&BeliefConfig::default(), &evidence(now), later)
        .belief
        .probability();
    assert!(old >= 0.5 && old > cfg.min_confidence, "{old}");

    // End to end: a model that is sure of itself (0.9) gives confidence = min(0.9, 0.70).
    let t = T::scripted(
        router_reply("Ok.", &["Acme"]),
        answer(json!({"answerable": true, "used": [1], "confidence": 0.9})),
    )
    .await;
    let acme = t.node("Customer", "Acme").await;
    let (_, p) = fresh_interview_claim(&t, acme, "Acme pays net 30").await;
    assert!((p - 0.70).abs() < 1e-9, "{p}");
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "What are Acme's payment terms?").await;
    let a = answered(out.unwrap());
    assert!((a.confidence - 0.70).abs() < 1e-9, "{}", a.confidence);
    assert_eq!(a.citations.len(), 1);

    // The engine's cap is the claim's probability, so the model must be below 0.35 itself
    // for a fresh claim to fall under the threshold: that is the model's doing and is now
    // reported as `low_confidence` with both numbers.
    for (model, answered_) in [(0.36, true), (0.35, true), (0.30, false)] {
        let t = T::scripted(
            router_reply("Ok.", &["Acme"]),
            answer(json!({"answerable": true, "used": [1], "confidence": model})),
        )
        .await;
        let acme = t.node("Customer", "Acme").await;
        fresh_interview_claim(&t, acme, "Acme pays net 30").await;
        let grace = t.add_person("Grace Hopper", &["member"]).await;
        let (out, _) = t.ask(&t.ctx(grace), "What are Acme's payment terms?").await;
        match out.unwrap() {
            Outcome::Answered(a) => {
                assert!(answered_, "{model}");
                assert!((a.confidence - model).abs() < 1e-9);
            }
            Outcome::Unanswered { reason, .. } => {
                assert!(!answered_, "{model}");
                assert!(matches!(
                    reason,
                    Some(UnansweredReason::LowConfidence { confidence, .. })
                        if (confidence - model).abs() < 1e-9
                ));
            }
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn a_reply_that_leaves_out_fields_is_not_read_as_no() {
    // `answerable` and `confidence` missing: this used to read as "not answerable" and as
    // confidence 0, so a directly relevant fresh claim came back unanswered.
    let t = T::scripted(
        router_reply("Ok.", &["Acme"]),
        json!({"answer": "Acme pays net 30 [1].", "used": [1]}),
    )
    .await;
    let acme = t.node("Customer", "Acme").await;
    fresh_interview_claim(&t, acme, "Acme pays net 30").await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "What are Acme's payment terms?").await;
    let a = answered(out.unwrap());
    assert!((a.confidence - 0.70).abs() < 1e-9, "{}", a.confidence);

    // Missing `answerable` with nothing cited is still not an answer.
    let t = T::scripted(
        router_reply("Ok.", &["Acme"]),
        json!({"answer": "I do not know.", "used": []}),
    )
    .await;
    let acme = t.node("Customer", "Acme").await;
    fresh_interview_claim(&t, acme, "Acme pays net 30").await;
    assert_eq!(
        reason_of(&t, "What are Acme's payment terms?").await,
        UnansweredReason::ModelSaidNotAnswerable
    );

    // An explicit `false` still wins over citations, and an explicit low confidence still caps.
    let t = T::scripted(
        router_reply("Ok.", &["Acme"]),
        json!({"answerable": false, "answer": "No.", "used": [1], "confidence": 0.9}),
    )
    .await;
    let acme = t.node("Customer", "Acme").await;
    fresh_interview_claim(&t, acme, "Acme pays net 30").await;
    assert_eq!(
        reason_of(&t, "What are Acme's payment terms?").await,
        UnansweredReason::ModelSaidNotAnswerable
    );
}
