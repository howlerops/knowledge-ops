#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_answer::{AnswerError, Outcome, Step, ToolName};
use ko_kernel::*;
use ko_models::{ModelError, Purpose};
use serde_json::json;

/// Tenant with an "Acme" entity and three claims about it, asked by member Grace Hopper.
async fn acme(t: &T) -> (NodeId, Vec<ClaimId>) {
    let acme = t.node("Customer", "Acme").await;
    let a = t
        .claim(acme, "Acme renews every January", 0.9, &[], &[])
        .await;
    let b = t.claim(acme, "Acme pays net 30", 0.8, &[], &[]).await;
    let c = t.claim(acme, "Acme has two sites", 0.7, &[], &[]).await;
    (acme, vec![a, b, c])
}

#[tokio::test]
async fn ack_is_first_and_personalised() {
    let t = T::scripted(
        router_reply("Got it Grace, checking Acme renewals.", &["Acme"]),
        answer_reply(&[1], 0.9),
    )
    .await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "When does Acme renew?").await;
    out.unwrap();
    assert_eq!(
        steps[0],
        Step::Ack {
            text: "Got it Grace, checking Acme renewals.".into()
        }
    );
    let router = t.requests_for(Purpose::Router);
    assert_eq!(router.len(), 1);
    let sent = serde_json::to_string(&router[0]).unwrap();
    assert!(sent.contains("Grace") && !sent.contains("Hopper"));
    assert!(sent.contains("When does Acme renew?"));
    assert!(router[0].system.as_ref().unwrap().contains("20 words"));
    // The router is the first model call; nothing else was asked before the ack was possible.
    assert_eq!(t.chat.requests()[0].purpose, Purpose::Router);

    // A non-person actor is addressed as "there".
    let t2 = T::scripted(router_reply("Hi there.", &["Acme"]), answer_reply(&[], 0.0)).await;
    let ctx = ctx_for(t2.tenant, Actor::Connector { name: "x".into() });
    let _ = t2.ask(&ctx, "anything?").await;
    assert!(t2.sent_text().contains("Person: there"));
}

#[tokio::test]
async fn router_failure_falls_back_to_default_ack() {
    let t = T::with_handler(|req| match req.purpose {
        Purpose::Router => Err(ModelError::Scripted("router down".into())),
        _ => json_reply(answer_reply(&[1], 0.9)),
    })
    .await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "When does Acme renew?").await;
    assert_eq!(
        steps[0],
        Step::Ack {
            text: "Got it Grace, looking into that now.".into()
        }
    );
    // The request still succeeds, searching with the question's own words.
    answered(out.unwrap());

    // An empty ack from a working router falls back too.
    let t = T::scripted(router_reply("  ", &["zzz"]), answer_reply(&[1], 0.9)).await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "When does Acme renew?").await;
    assert_eq!(
        steps[0],
        Step::Ack {
            text: "Got it Grace, looking into that now.".into()
        }
    );
    answered(out.unwrap());
}

fn clarify_reply(terms: &[&str]) -> serde_json::Value {
    json!({"ack": "Got it Grace.", "plan": "clarify",
           "clarifying_question": "Which customer do you mean?",
           "search_terms": terms, "types": []})
}

#[tokio::test]
async fn clarify_with_nothing_found_still_clarifies() {
    let t = T::scripted(clarify_reply(&["zzzqx"]), answer_reply(&[1], 0.9)).await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "zzzqx?").await;
    assert_eq!(
        out.unwrap(),
        Outcome::Clarify("Which customer do you mean?".into())
    );
    // ADR 0012: the search runs first; nothing else is read, no pack, no compose.
    assert_eq!(steps.len(), 3, "{steps:?}");
    assert!(matches!(&steps[0], Step::Ack { text } if text == "Got it Grace."));
    assert!(matches!(
        &steps[1],
        Step::Tool {
            tool: ToolName::Search,
            ..
        }
    ));
    assert_eq!(
        steps[2],
        Step::Clarify {
            question: "Which customer do you mean?".into()
        }
    );
    assert_eq!(t.chat.requests().len(), 1);
    assert!(t.questions().await.is_empty());
}

#[tokio::test]
async fn clarify_with_matching_evidence_is_answered() {
    let t = T::scripted(clarify_reply(&["Acme"]), answer_reply(&[1], 0.9)).await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "When does it renew?").await;
    let a = answered(out.unwrap());
    assert_eq!(a.citations.len(), 1);
    assert!(!steps.iter().any(|s| matches!(s, Step::Clarify { .. })));
    assert!(matches!(
        &steps[1],
        Step::Tool {
            tool: ToolName::Search,
            ..
        }
    ));
    assert_eq!(steps.last(), Some(&Step::Answer(a)));
    assert_eq!(t.requests_for(Purpose::Answer).len(), 1);
}

#[tokio::test]
async fn clarify_ignores_what_the_reader_may_not_see() {
    let t = T::scripted(clarify_reply(&["SECRETWORD"]), answer_reply(&[1], 0.9)).await;
    let acme_node = t.node("Customer", "Acme").await;
    t.claim(
        acme_node,
        "Acme has SECRETWORD terms",
        0.9,
        &["confidential"],
        &[],
    )
    .await;
    let member = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t
        .ask(&t.ctx(member), "What are the SECRETWORD terms?")
        .await;
    assert_eq!(
        out.unwrap(),
        Outcome::Clarify("Which customer do you mean?".into())
    );
    let everything = format!("{} {:?}", t.sent_text(), steps);
    assert!(!everything.contains("Acme has SECRETWORD"), "leak");
    assert!(t.requests_for(Purpose::Answer).is_empty());

    // Control: someone cleared for confidential finds it and gets an answer.
    let lead = t.add_person("Hedy Lamarr", &["lead"]).await;
    let (out, _) = t.ask(&t.ctx(lead), "What are the SECRETWORD terms?").await;
    answered(out.unwrap());
}

#[tokio::test]
async fn answers_with_citations_and_confidence() {
    let t = T::scripted(
        router_reply("Got it Grace, looking up Acme.", &["Acme"]),
        answer_reply(&[1, 2], 0.95),
    )
    .await;
    let (_, claims) = acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t
        .ask(&t.ctx(grace), "Tell me about Acme renewal and payment")
        .await;
    let a = answered(out.unwrap());
    assert_eq!(a.citations.len(), 2);
    assert_eq!(a.citations[0].index, 1);
    assert_eq!(a.citations[1].index, 2);
    for c in &a.citations {
        assert!(claims.contains(&c.claim));
        assert_eq!(c.kind, ClaimKind::Fact);
        assert_eq!(c.sources.len(), 1);
        assert!(c.statement.starts_with("Acme"));
    }
    let mean = a.citations.iter().map(|c| c.probability).sum::<f64>() / 2.0;
    assert!((a.confidence - mean.min(0.95)).abs() < 1e-9);
    assert!(a.confidence < 0.95);
    assert_eq!(a.text, "Here is the answer [1].");
    assert!(a.open_conflicts.is_empty());
    assert!(a.packs_used.is_empty());
    // The numbered statements and the question went to the compose call.
    let compose = &t.requests_for(Purpose::Answer)[0];
    let sent = serde_json::to_string(compose).unwrap();
    assert!(sent.contains("[1]") && sent.contains("Acme pays net 30"));
    assert!(sent.contains("Tell me about Acme renewal and payment"));
    // The answer says which model composed it (the mock chat model's own info).
    let model = a.model.clone().unwrap();
    assert_eq!(
        (model.provider.as_str(), model.model.as_str()),
        ("mock", "mock")
    );
}

#[test]
fn an_answer_stored_before_model_attribution_still_parses() {
    let old = json!({
        "text": "t", "citations": [], "confidence": 0.5,
        "open_conflicts": [], "packs_used": []
    });
    let a: ko_answer::Answered = serde_json::from_value(old).unwrap();
    assert_eq!(a.model, None);
    // And an absent model is not written back.
    assert!(serde_json::to_value(&a).unwrap().get("model").is_none());
}

#[tokio::test]
async fn step_order_and_single_terminal() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (acme_node, claims) = acme(&t).await;
    t.pack(PackTarget::Node(acme_node), "Acme overview", &claims, &[])
        .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "Tell me about Acme").await;
    let a = answered(out.unwrap());
    assert!(matches!(steps.first(), Some(Step::Ack { .. })));
    assert_eq!(
        steps
            .iter()
            .filter(|s| matches!(s, Step::Ack { .. }))
            .count(),
        1
    );
    assert_eq!(steps.last(), Some(&Step::Answer(a)));
    let terminals = steps
        .iter()
        .filter(|s| {
            matches!(
                s,
                Step::Clarify { .. } | Step::Answer(_) | Step::Unanswered { .. }
            )
        })
        .count();
    assert_eq!(terminals, 1);
    assert_eq!(
        tools(&steps),
        vec![
            ToolName::Search,
            ToolName::LoadPack,
            ToolName::WalkGraph,
            ToolName::CheckConflicts,
            ToolName::Compose
        ]
    );
    // Every tool step sits between the ack and the terminal step.
    assert!(
        steps[1..steps.len() - 1]
            .iter()
            .all(|s| matches!(s, Step::Tool { .. }))
    );
    assert_eq!(ToolName::LoadPack.as_str(), "load_pack");
}

#[tokio::test]
async fn uses_pack_when_available() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (acme_node, claims) = acme(&t).await;
    // A claim only the pack cites: unrelated to the question and not about Acme.
    let other = t.node("Thing", "Other").await;
    let pack_only = t
        .claim(other, "Quarterly revenue doubled", 0.9, &[], &[])
        .await;
    let mut cited = claims.clone();
    cited.push(pack_only);
    let pack = t
        .pack(
            PackTarget::Node(acme_node),
            "PACKSUMMARY about Acme",
            &cited,
            &[],
        )
        .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "Tell me about Acme").await;
    let a = answered(out.unwrap());
    assert_eq!(a.packs_used, vec![pack]);
    assert!(tools(&steps).contains(&ToolName::LoadPack));
    let sent = serde_json::to_string(&t.requests_for(Purpose::Answer)[0]).unwrap();
    assert!(sent.contains("PACKSUMMARY about Acme"));
    assert!(sent.contains("Quarterly revenue doubled"));
}

#[tokio::test]
async fn walk_reaches_claims_not_matched_by_search() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        answer_reply(&[1, 2], 0.9),
    )
    .await;
    let acme_node = t.node("Customer", "Acme").await;
    let renewal = t.node("Term", "Zebra").await;
    // Search finds the Acme node; this claim reaches Zebra through its object.
    t.claim_full(
        acme_node,
        ClaimObject::Node(renewal),
        "Acme has a contract",
        0.9,
        ClaimKind::Fact,
        &[],
        &[],
    )
    .await;
    // Shares no word with the question or the search term.
    t.claim(renewal, "Notice period is ninety days", 0.9, &[], &[])
        .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "Tell me about Acme").await;
    let a = answered(out.unwrap());
    let sent = serde_json::to_string(&t.requests_for(Purpose::Answer)[0]).unwrap();
    assert!(sent.contains("Notice period is ninety days"));
    assert!(sent.contains("Acme has a contract"));
    assert!(
        a.citations
            .iter()
            .any(|c| c.statement.contains("Notice period"))
    );
}

#[tokio::test]
async fn open_conflict_is_surfaced_with_both_sides() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        answer_reply(&[1, 2], 0.9),
    )
    .await;
    let acme_node = t.node("Customer", "Acme").await;
    let a = t
        .claim(acme_node, "Acme renews in January", 0.8, &[], &[])
        .await;
    let b = t
        .claim(acme_node, "Acme renews in June", 0.7, &[], &[])
        .await;
    t.link(CONTRADICTS, a, b).await;
    let cid = t.conflict(&[a, b], "Renewal month disagrees", &[]).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "When does Acme renew?").await;
    let ans = answered(out.unwrap());
    assert_eq!(ans.open_conflicts, vec![cid]);
    assert!(tools(&steps).contains(&ToolName::CheckConflicts));
    let sent = serde_json::to_string(&t.requests_for(Purpose::Answer)[0]).unwrap();
    assert!(sent.contains("Acme renews in January") && sent.contains("Acme renews in June"));
    assert!(sent.contains("Renewal month disagrees"));
    assert!(sent.contains("Open disagreements"));
}

#[tokio::test]
async fn out_of_range_citations_dropped() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        answer_reply(&[1, 99, 0, -3, 1], 0.9),
    )
    .await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "Tell me about Acme").await;
    let a = answered(out.unwrap());
    assert_eq!(a.citations.len(), 1);
    assert_eq!(a.citations[0].index, 1);

    // Only out-of-range indexes: no citations, so the question is queued instead.
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        answer_reply(&[42], 0.9),
    )
    .await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "Tell me about Acme").await;
    assert!(matches!(out.unwrap(), Outcome::Unanswered { .. }));
}

#[tokio::test]
async fn unanswerable_question_is_queued_once() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        json!({"answerable": false, "answer": "No.", "used": [1], "confidence": 0.9}),
    )
    .await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (first, steps) = t.ask(&t.ctx(grace), "Tell me about Acme").await;
    let Outcome::Unanswered {
        text,
        question,
        reason,
    } = first.unwrap()
    else {
        panic!("expected Unanswered");
    };
    assert!(!text.is_empty());
    assert_eq!(
        steps.last(),
        Some(&Step::Unanswered {
            text: text.clone(),
            question,
            reason
        })
    );
    let (second, _) = t.ask(&t.ctx(grace), "Tell me about Acme").await;
    let Outcome::Unanswered { question: q2, .. } = second.unwrap() else {
        panic!("expected Unanswered");
    };
    assert_eq!(q2, question);
    assert!(question.is_some());
    let qs = t.questions().await;
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].text, "Tell me about Acme");
    assert_eq!(qs[0].status, QuestionStatus::Open);
    assert!((qs[0].priority - 0.6).abs() < 1e-9);
    // Scoped to the asker's profile: another member cannot see it, the asker can.
    let profile = t.profile_scope(grace).await;
    let v = t
        .graph
        .view(&t.sys(), &ko_store::Ref::main())
        .await
        .unwrap();
    let node = v.node(question.unwrap().into()).await.unwrap().unwrap();
    assert!(node.scopes.contains(&profile));

    // No candidates at all: compose is skipped and the question is queued.
    let t = T::scripted(
        router_reply("Got it Grace.", &["nothing"]),
        answer_reply(&[1], 0.9),
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "zzzz qqqq").await;
    assert!(matches!(out.unwrap(), Outcome::Unanswered { .. }));
    assert!(t.requests_for(Purpose::Answer).is_empty());
    assert!(!tools(&steps).contains(&ToolName::Compose));
    assert_eq!(t.questions().await.len(), 1);

    // Low confidence is unanswered too.
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        answer_reply(&[1], 0.1),
    )
    .await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "Tell me about Acme").await;
    assert!(matches!(out.unwrap(), Outcome::Unanswered { .. }));
}

#[tokio::test]
async fn restricted_claims_never_reach_the_model() {
    let t = T::scripted(
        router_reply("Got it.", &["Acme"]),
        answer_reply(&[1, 2, 3], 0.9),
    )
    .await;
    let acme_node = t.node("Customer", "Acme").await;
    t.claim(acme_node, "Acme renews every January", 0.9, &[], &[])
        .await;
    let secret = t
        .claim(
            acme_node,
            "Acme gets SECRETDISCOUNT of forty percent",
            0.9,
            &["confidential"],
            &[],
        )
        .await;
    let other = t
        .claim(
            acme_node,
            "Acme owes SECRETDEBT",
            0.9,
            &["confidential"],
            &[],
        )
        .await;
    t.link(SUPPORTS, secret, other).await;
    t.conflict(
        &[secret, other],
        "SECRETCONFLICT between discount and debt",
        &["confidential"],
    )
    .await;
    t.pack(
        PackTarget::Node(acme_node),
        "SECRETPACK summary",
        &[secret],
        &["confidential"],
    )
    .await;
    let member = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(member), "Tell me about Acme").await;
    let outcome = out.unwrap();
    let everything = format!("{} {:?} {:?}", t.sent_text(), steps, outcome);
    assert!(!everything.contains("SECRET"), "leak: {everything}");
    assert!(everything.contains("Acme renews every January"));

    // Control: someone cleared for confidential does see it.
    let lead = t.add_person("Hedy Lamarr", &["lead"]).await;
    let (out, _) = t.ask(&t.ctx(lead), "Tell me about Acme").await;
    out.unwrap();
    let sent = serde_json::to_string(&t.requests_for(Purpose::Answer).last().unwrap()).unwrap();
    assert!(sent.contains("SECRETDISCOUNT"));
    assert!(sent.contains("SECRETCONFLICT"));
    assert!(sent.contains("SECRETPACK"));
}

#[tokio::test]
async fn private_scope_claims_only_for_owner() {
    let t = T::scripted(
        router_reply("Got it.", &["Acme"]),
        answer_reply(&[1, 2], 0.9),
    )
    .await;
    let acme_node = t.node("Customer", "Acme").await;
    t.claim(acme_node, "Acme renews every January", 0.9, &[], &[])
        .await;
    let owner = t.add_person("Grace Hopper", &["member"]).await;
    let other = t.add_person("Hedy Lamarr", &["member"]).await;
    let private = t.private_scope(owner).await;
    t.claim(
        acme_node,
        "PRIVATENOTE Acme is unhappy",
        0.9,
        &[],
        &[private],
    )
    .await;

    let (out, steps) = t.ask(&t.ctx(other), "Tell me about Acme").await;
    let everything = format!("{} {:?} {:?}", t.sent_text(), steps, out.unwrap());
    assert!(!everything.contains("PRIVATENOTE"), "leak: {everything}");

    let before = t.chat.requests().len();
    let (out, _) = t.ask(&t.ctx(owner), "Tell me about Acme").await;
    out.unwrap();
    let new: Vec<_> = t.chat.requests().into_iter().skip(before).collect();
    let sent = serde_json::to_string(&new).unwrap();
    assert!(sent.contains("PRIVATENOTE"));
}

#[tokio::test]
async fn empty_question_rejected() {
    let t = T::scripted(router_reply("Got it.", &["Acme"]), answer_reply(&[1], 0.9)).await;
    let (out, steps) = t.ask(&t.admin_ctx(), "   \n").await;
    assert!(matches!(out, Err(AnswerError::EmptyQuestion)));
    assert!(steps.is_empty());
    assert!(t.chat.requests().is_empty());
}

#[tokio::test]
async fn compose_error_propagates_after_steps() {
    let t = T::with_handler(|req| match req.purpose {
        Purpose::Router => json_reply(router_reply("Got it Grace.", &["Acme"])),
        _ => Err(ModelError::Scripted("compose down".into())),
    })
    .await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, steps) = t.ask(&t.ctx(grace), "Tell me about Acme").await;
    assert!(matches!(out, Err(AnswerError::Model(_))));
    assert!(matches!(steps.first(), Some(Step::Ack { .. })));
    assert!(matches!(
        steps.last(),
        Some(Step::Tool {
            tool: ToolName::Compose,
            ..
        })
    ));
    assert!(!steps.iter().any(|s| matches!(
        s,
        Step::Answer(_) | Step::Unanswered { .. } | Step::Clarify { .. }
    )));
}

#[tokio::test]
async fn read_only_ask_does_not_queue_question() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme"]),
        json!({"answerable": false, "answer": "No.", "used": [1], "confidence": 0.9}),
    )
    .await;
    acme(&t).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let head = {
        let sys = t.sys();
        let store = t.graph.system_store(&sys).unwrap();
        store.resolve(&sys, &ko_store::Ref::main()).await.unwrap()
    };
    let sink = ko_answer::CollectSteps::new();
    let out = t
        .engine
        .ask_read_only(&t.ctx(grace), "Tell me about Acme", &sink, ts())
        .await
        .unwrap();
    let Outcome::Unanswered {
        text,
        question,
        reason,
    } = out
    else {
        panic!("expected Unanswered");
    };
    assert_eq!(question, None);
    assert!(!text.is_empty());
    assert_eq!(
        sink.steps().last(),
        Some(&Step::Unanswered {
            text,
            question: None,
            reason
        })
    );
    assert!(t.questions().await.is_empty());
    let sys = t.sys();
    let store = t.graph.system_store(&sys).unwrap();
    assert_eq!(
        store.resolve(&sys, &ko_store::Ref::main()).await.unwrap(),
        head
    );
}

async fn public_ask(
    t: &T,
    q: &str,
    queue: bool,
) -> (Result<ko_answer::Asked, ko_answer::AnswerError>, Vec<Step>) {
    let sink = ko_answer::CollectSteps::new();
    // Any ctx of the tenant: only its tenant counts, so even the admin's ctx widens nothing.
    let out = t
        .engine
        .ask_public(
            &t.admin_ctx(),
            q,
            &ko_answer::AskContext::empty(queue),
            &sink,
            ts(),
        )
        .await;
    (out, sink.steps())
}

#[tokio::test]
async fn public_ask_never_reads_restricted_or_personal_knowledge() {
    let t = T::scripted(
        router_reply("Got it.", &["Acme"]),
        answer_reply(&[1, 2, 3], 0.9),
    )
    .await;
    let acme_node = t.node("Customer", "Acme").await;
    t.claim(acme_node, "Acme renews every January", 0.9, &[], &[])
        .await;
    let secret = t
        .claim(
            acme_node,
            "Acme gets SECRETDISCOUNT",
            0.9,
            &["confidential"],
            &[],
        )
        .await;
    let other = t
        .claim(
            acme_node,
            "Acme owes SECRETDEBT",
            0.9,
            &["confidential"],
            &[],
        )
        .await;
    t.conflict(&[secret, other], "SECRETCONFLICT", &["confidential"])
        .await;
    t.pack(
        PackTarget::Node(acme_node),
        "SECRETPACK summary",
        &[secret],
        &["confidential"],
    )
    .await;
    // Personal knowledge of the admin, and of a member (profile and private scopes).
    let owner = t.add_person("Grace Hopper", &["member"]).await;
    let private = t.private_scope(owner).await;
    let profile = t.profile_scope(owner).await;
    t.claim(
        acme_node,
        "PRIVATENOTE Acme is unhappy",
        0.9,
        &[],
        &[private],
    )
    .await;
    t.claim(acme_node, "PROFILENOTE Acme is slow", 0.9, &[], &[profile])
        .await;

    let (out, steps) = public_ask(&t, "Tell me about Acme", true).await;
    let asked = out.unwrap();
    let everything = format!("{} {:?} {:?}", t.sent_text(), steps, asked.outcome);
    for word in ["SECRET", "PRIVATENOTE", "PROFILENOTE"] {
        assert!(!everything.contains(word), "leak of {word}: {everything}");
    }
    assert!(everything.contains("Acme renews every January"));
}

#[tokio::test]
async fn public_ask_needs_no_person_node() {
    let t = T::scripted(router_reply("Got it.", &["Acme"]), answer_reply(&[1], 0.9)).await;
    let acme_node = t.node("Customer", "Acme").await;
    t.claim(acme_node, "Acme renews every January", 0.9, &[], &[])
        .await;
    let sys = t
        .graph
        .view(&t.sys(), &ko_store::Ref::main())
        .await
        .unwrap();
    let head = sys.commit().clone();
    let people = sys.records::<Person>().await.unwrap().len();

    // Asked as the system actor, which has no Person node either way.
    let sink = ko_answer::CollectSteps::new();
    let asked = t
        .engine
        .ask_public(
            &t.sys(),
            "Tell me about Acme",
            &ko_answer::AskContext::empty(true),
            &sink,
            ts(),
        )
        .await
        .unwrap();
    assert!(matches!(asked.outcome, Outcome::Answered(_)));

    // An unanswerable one is not queued either, even when the caller asks for queueing.
    let (out, _) = public_ask(&t, "zzzz qqqq nothing", true).await;
    match out.unwrap().outcome {
        Outcome::Unanswered { question, .. } => assert!(question.is_none()),
        Outcome::Answered(_) | Outcome::Noted { .. } | Outcome::Clarify(_) => {}
    }
    assert!(t.questions().await.is_empty());

    let sys = t
        .graph
        .view(&t.sys(), &ko_store::Ref::main())
        .await
        .unwrap();
    assert_eq!(sys.commit(), &head, "a public ask makes no commit");
    assert_eq!(sys.records::<Person>().await.unwrap().len(), people);
}
