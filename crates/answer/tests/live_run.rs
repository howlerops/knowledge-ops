//! Spec 0037: what the first live run showed.

#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_answer::{AnswerBasis, Outcome, UnansweredReason};
use ko_kernel::*;
use ko_models::Purpose;
use serde_json::json;

fn compose_reply(answer: &str, used: &[i64], confidence: f64) -> serde_json::Value {
    json!({ "answerable": true, "answer": answer, "used": used, "confidence": confidence })
}

#[tokio::test]
async fn a_perception_only_answer_is_answered_with_views_only_and_low_confidence() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Contoso", "deliveries"]),
        compose_reply(
            "One account manager's impression is that Contoso's deliveries are often a day \
             late; this has not been measured [1].",
            &[1],
            0.95,
        ),
    )
    .await;
    let contoso = t.node("Customer", "Contoso").await;
    t.claim_full(
        contoso,
        ClaimObject::Value(json!("often a day late")),
        "Contoso deliveries often feel a day late",
        0.8,
        ClaimKind::Perception,
        &[],
        &[],
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t
        .ask(&t.ctx(grace), "How reliable are Contoso's deliveries?")
        .await;
    let a = answered(out.unwrap());
    assert_eq!(a.basis, Some(AnswerBasis::ViewsOnly));
    assert!(a.confidence <= 0.44, "got {}", a.confidence);
    assert_eq!(a.citations.len(), 1);
    // The prompt tells the composer views are answers.
    let system = t.requests_for(Purpose::Answer)[0].system.clone().unwrap();
    assert!(system.contains("Views are answers"));
}

#[tokio::test]
async fn facts_keep_their_confidence_and_carry_no_basis() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Contoso"]),
        compose_reply("Net 30 [1]. Rebate [2].", &[1, 2], 0.9),
    )
    .await;
    let contoso = t.node("Customer", "Contoso").await;
    t.claim(contoso, "Contoso pays net 30", 0.9, &[], &[]).await;
    t.claim_full(
        contoso,
        ClaimObject::Value(json!(1)),
        "Contoso feels slow",
        0.9,
        ClaimKind::Perception,
        &[],
        &[],
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "Tell me about Contoso").await;
    let a = answered(out.unwrap());
    // A mix of a fact and a perception is not views-only.
    assert_eq!(a.basis, None);
    assert!(a.confidence > 0.44);
    let json = serde_json::to_value(&a).unwrap();
    assert!(json.get("basis").is_none());
}

#[tokio::test]
async fn nothing_recorded_is_still_unanswered() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Contoso"]),
        json!({ "answerable": false, "answer": "", "used": [], "confidence": 0.0 }),
    )
    .await;
    let contoso = t.node("Customer", "Contoso").await;
    t.claim(contoso, "Contoso pays net 30", 0.9, &[], &[]).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "What is Contoso's mascot?").await;
    match out.unwrap() {
        Outcome::Unanswered { reason, .. } => {
            assert_eq!(reason, Some(UnansweredReason::ModelSaidNotAnswerable));
        }
        other => panic!("expected Unanswered, got {other:?}"),
    }
}

#[tokio::test]
async fn citations_are_numbered_in_the_order_the_reader_sees_them() {
    // Candidates are numbered by priority; the model cites 3 then 1 and repeats 3.
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        compose_reply(
            "Rebate is three percent [3]. Net 30 [1]. Again the rebate [3].",
            &[1, 3],
            0.9,
        ),
    )
    .await;
    let acme = t.node("Customer", "Acme").await;
    t.claim(acme, "Acme pays net 30", 0.9, &[], &[]).await;
    t.claim(acme, "Acme has two sites", 0.8, &[], &[]).await;
    t.claim(acme, "Acme rebate is three percent", 0.7, &[], &[])
        .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "Tell me about Acme").await;
    let a = answered(out.unwrap());
    assert_eq!(
        a.text,
        "Rebate is three percent [1]. Net 30 [2]. Again the rebate [1]."
    );
    let idx: Vec<usize> = a.citations.iter().map(|c| c.index).collect();
    assert_eq!(idx, vec![1, 2]);
    assert!(a.citations[0].statement.contains("rebate"));
    assert!(a.citations[1].statement.contains("net 30"));
    // The streamed terminal step carries the same text and numbers.
    let ko_answer::Step::Answer(streamed) = steps.last().unwrap() else {
        panic!("last step is not an answer");
    };
    assert_eq!(streamed, &a);
}

/// Acme and Globex each have a disagreement; a tenant-wide summary cites all four claims.
async fn two_customers(t: &T) -> (ConflictId, ConflictId) {
    let acme = t.node("Customer", "Acme").await;
    let a1 = t.claim(acme, "Acme renews in January", 0.8, &[], &[]).await;
    let a2 = t.claim(acme, "Acme renews in June", 0.7, &[], &[]).await;
    t.link(CONTRADICTS, a1, a2).await;
    let acme_conflict = t
        .conflict(&[a1, a2], "Acme renewal month disagrees", &[])
        .await;
    let globex = t.node("Customer", "Globex").await;
    let g1 = t.claim(globex, "Globex pays net 30", 0.8, &[], &[]).await;
    let g2 = t.claim(globex, "Globex pays net 60", 0.7, &[], &[]).await;
    t.link(CONTRADICTS, g1, g2).await;
    let globex_conflict = t.conflict(&[g1, g2], "Globex terms disagree", &[]).await;
    t.pack(
        PackTarget::Tenant,
        "Customers: Acme and Globex",
        &[a1, a2, g1, g2],
        &[],
    )
    .await;
    (acme_conflict, globex_conflict)
}

#[tokio::test]
async fn only_conflicts_about_the_question_are_reported() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        compose_reply("Acme renews in January [1].", &[1], 0.9),
    )
    .await;
    let (acme_conflict, globex_conflict) = two_customers(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "When does Acme renew?").await;
    let a = answered(out.unwrap());
    assert_eq!(a.open_conflicts, vec![acme_conflict]);
    assert!(!a.open_conflicts.contains(&globex_conflict));
    let sent = serde_json::to_string(&t.requests_for(Purpose::Answer)[0]).unwrap();
    assert!(sent.contains("Acme renewal month disagrees"));
    assert!(!sent.contains("Globex terms disagree"));
}

#[tokio::test]
async fn a_conflict_of_an_unrelated_customer_is_not_attached() {
    // Globex has a conflict, Acme none: asking about Acme reports nothing.
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        compose_reply("Acme pays net 30 [1].", &[1], 0.9),
    )
    .await;
    let acme = t.node("Customer", "Acme").await;
    let a1 = t.claim(acme, "Acme pays net 30", 0.9, &[], &[]).await;
    let globex = t.node("Customer", "Globex").await;
    let g1 = t.claim(globex, "Globex pays net 30", 0.8, &[], &[]).await;
    let g2 = t.claim(globex, "Globex pays net 60", 0.7, &[], &[]).await;
    t.conflict(&[g1, g2], "Globex terms disagree", &[]).await;
    t.pack(PackTarget::Tenant, "All customers", &[a1, g1, g2], &[])
        .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "How does Acme pay?").await;
    let a = answered(out.unwrap());
    assert!(a.open_conflicts.is_empty());
    let sent = serde_json::to_string(&t.requests_for(Purpose::Answer)[0]).unwrap();
    assert!(!sent.contains("Open disagreements"));
}
