#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_answer::{AskContext, Intent, Outcome, PriorTurn, Step};
use ko_kernel::*;
use ko_models::Purpose;
use serde_json::{Value, json};

fn router(standalone: &str, intent: &str, noted: Value, terms: &[&str]) -> Value {
    json!({
        "ack": "Got it Grace.", "plan": "answer", "clarifying_question": null,
        "search_terms": terms, "types": [],
        "standalone_question": standalone, "intent": intent, "noted": noted
    })
}

async fn tenant_with(router_out: Value, answer: Value) -> (T, NodeId, PersonId) {
    let t = T::scripted(router_out, answer).await;
    let acme = t.node("Customer", "Acme").await;
    t.claim(acme, "Acme renews every January", 0.9, &[], &[])
        .await;
    t.claim(acme, "Acme rebate is three percent", 0.9, &[], &[])
        .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    (t, acme, grace)
}

fn ctx_with(history: Vec<PriorTurn>, focus: Vec<NodeId>) -> AskContext {
    AskContext {
        history,
        focus,
        queue_unanswered: true,
        ..AskContext::default()
    }
}

#[tokio::test]
async fn ask_with_rewrites_follow_up_and_searches_standalone() {
    let (t, acme, grace) = tenant_with(
        router(
            "What is the Acme rebate?",
            "question",
            Value::Null,
            &["Acme rebate"],
        ),
        answer_reply(&[1], 0.9),
    )
    .await;
    let history = vec![PriorTurn {
        question: "When does Acme renew?".into(),
        answer: "Every January [1].".into(),
    }];
    let (out, steps) = t
        .ask_with(
            &t.ctx(grace),
            "what about their rebate?",
            &ctx_with(history, vec![]),
        )
        .await;
    let asked = out.unwrap();
    assert_eq!(asked.standalone_question, "What is the Acme rebate?");
    assert_eq!(asked.intent, Intent::Question);
    assert!(asked.noted.is_none());
    answered(asked.outcome);
    assert!(asked.focus.contains(&acme));
    assert!(matches!(steps.last(), Some(Step::Answer(_))));
    // The router saw the history and the raw message.
    let router_req = serde_json::to_string(&t.requests_for(Purpose::Router)[0]).unwrap();
    assert!(router_req.contains("When does Acme renew?") && router_req.contains("their rebate"));
    // The compose call is about the standalone question.
    let compose = serde_json::to_string(&t.requests_for(Purpose::Answer)[0]).unwrap();
    assert!(compose.contains("Question: What is the Acme rebate?"));

    // Unanswerable follow-ups queue the standalone text, not the raw message.
    let t = T::scripted(
        router("What is the Zed rebate?", "question", Value::Null, &["zed"]),
        answer_reply(&[], 0.0),
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t
        .ask_with(
            &t.ctx(grace),
            "and their rebate?",
            &ctx_with(vec![], vec![]),
        )
        .await;
    let Outcome::Unanswered { question, .. } = out.unwrap().outcome else {
        panic!("expected Unanswered");
    };
    assert!(question.is_some());
    assert_eq!(t.questions().await[0].text, "What is the Zed rebate?");
}

#[tokio::test]
async fn ask_with_focus_nodes_seed_retrieval() {
    // The standalone question matches nothing by search; only the carried focus finds Acme.
    let (t, acme, grace) = tenant_with(
        router(
            "What discount applies?",
            "question",
            Value::Null,
            &["nomatch"],
        ),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (out, _) = t
        .ask_with(
            &t.ctx(grace),
            "what about the rebate?",
            &ctx_with(vec![], vec![]),
        )
        .await;
    assert!(matches!(out.unwrap().outcome, Outcome::Unanswered { .. }));

    let (out, _) = t
        .ask_with(
            &t.ctx(grace),
            "what about the rebate?",
            &ctx_with(vec![], vec![acme]),
        )
        .await;
    let asked = out.unwrap();
    let a = answered(asked.outcome);
    assert!(a.citations.iter().all(|c| c.statement.starts_with("Acme")));
    assert_eq!(asked.focus.first(), Some(&acme));
}

#[tokio::test]
async fn unreadable_focus_nodes_are_dropped() {
    let t = T::scripted(
        router("What is the rebate?", "question", Value::Null, &["nomatch"]),
        answer_reply(&[1, 2], 0.9),
    )
    .await;
    // A private-scope entity of another person, and a confidential one.
    let ada_private = t.private_scope(t.admin).await;
    let hidden = |name: &str, lbls: &[&str], scopes: &[ScopeId]| {
        let node = Node {
            id: NodeId::new(),
            ty: TypeName::new("Customer"),
            props: [("name".to_owned(), json!(name))].into_iter().collect(),
            labels: labels(lbls),
            scopes: scopes.iter().copied().collect(),
        };
        let id = node.id;
        (node, id)
    };
    let (n1, secret_node) = hidden("Hidden", &["confidential"], &[]);
    let (n2, private_node) = hidden("Private", &[], &[ada_private]);
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    tx.put_node(n1).unwrap();
    tx.put_node(n2).unwrap();
    tx.commit_at(Cause::Human, "n", Vec::new(), ts())
        .await
        .unwrap();
    t.claim(
        secret_node,
        "Hidden rebate is SECRETREBATE",
        0.9,
        &["confidential"],
        &[],
    )
    .await;
    t.claim(
        private_node,
        "Private rebate is PRIVATEREBATE",
        0.9,
        &[],
        &[ada_private],
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t
        .ask_with(
            &t.ctx(grace),
            "and the rebate?",
            &ctx_with(vec![], vec![secret_node, private_node, NodeId::new()]),
        )
        .await;
    let asked = out.unwrap();
    assert!(matches!(asked.outcome, Outcome::Unanswered { .. }));
    assert!(asked.focus.is_empty());
    let sent = t.sent_text();
    assert!(!sent.contains("SECRETREBATE") && !sent.contains("PRIVATEREBATE"));
    assert!(!sent.contains("Hidden"));
}

#[tokio::test]
async fn history_and_memories_reach_models_but_are_not_cited() {
    let (t, _acme, grace) = tenant_with(
        router(
            "What is the Acme rebate?",
            "question",
            Value::Null,
            &["Acme"],
        ),
        // The model tries to cite statement 9, which does not exist (history is not a claim).
        answer_reply(&[9, 1], 0.9),
    )
    .await;
    let context = AskContext {
        history: vec![PriorTurn {
            question: "HISTORYQ marker".into(),
            answer: "HISTORYA marker".into(),
        }],
        summary: Some("SUMMARYTEXT marker".into()),
        focus: vec![],
        memories: vec!["MEMORYTEXT prefers short answers".into()],
        queue_unanswered: true,
        ..AskContext::default()
    };
    let (out, _) = t.ask_with(&t.ctx(grace), "rebate?", &context).await;
    let a = answered(out.unwrap().outcome);
    // Only numbered claims can be cited.
    assert_eq!(a.citations.len(), 1);
    assert_eq!(a.citations[0].index, 1);

    let compose = t.requests_for(Purpose::Answer);
    let sent = serde_json::to_string(&compose[0]).unwrap();
    for needle in ["HISTORYQ", "HISTORYA", "SUMMARYTEXT", "MEMORYTEXT"] {
        assert!(sent.contains(needle), "{needle} missing from compose");
    }
    let system = compose[0].system.clone().unwrap();
    assert!(system.contains("Only the numbered statements are evidence"));
    assert!(sent.contains("About the person you are answering"));
    let router_sent = serde_json::to_string(&t.requests_for(Purpose::Router)[0]).unwrap();
    for needle in ["HISTORYQ", "SUMMARYTEXT", "MEMORYTEXT"] {
        assert!(router_sent.contains(needle), "{needle} missing from router");
    }
}

#[tokio::test]
async fn statement_only_message_is_noted_without_retrieval() {
    let (t, _acme, grace) = tenant_with(
        router("", "statement", json!("Acme moved to net 45"), &["Acme"]),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (out, steps) = t
        .ask_with(
            &t.ctx(grace),
            "FYI Acme moved to net 45 terms.",
            &ctx_with(vec![], vec![]),
        )
        .await;
    let asked = out.unwrap();
    assert_eq!(asked.intent, Intent::Statement);
    assert_eq!(asked.noted.as_deref(), Some("Acme moved to net 45"));
    let Outcome::Noted { text } = &asked.outcome else {
        panic!("expected Noted");
    };
    assert!(!text.is_empty());
    assert_eq!(steps.len(), 2);
    assert!(matches!(steps[0], Step::Ack { .. }));
    assert_eq!(
        steps[1],
        Step::Noted {
            text: text.clone(),
            kind: ko_answer::NotedKind::Knowledge
        }
    );
    assert!(t.requests_for(Purpose::Answer).is_empty());
    assert_eq!(t.chat.requests().len(), 1);
    assert!(t.questions().await.is_empty());

    // A router that "notes" words the person never wrote is not trusted: the message is used.
    let (t, _acme, grace) = tenant_with(
        router("", "correction", json!("Acme is bankrupt"), &[]),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (out, _) = t
        .ask_with(
            &t.ctx(grace),
            "Actually Acme pays net 45",
            &ctx_with(vec![], vec![]),
        )
        .await;
    let asked = out.unwrap();
    assert_eq!(asked.intent, Intent::Correction);
    assert_eq!(asked.noted.as_deref(), Some("Actually Acme pays net 45"));
}

#[tokio::test]
async fn statement_plus_question_answers_and_returns_noted() {
    let (t, _acme, grace) = tenant_with(
        router(
            "What is the Acme rebate?",
            "statement",
            json!("Acme moved to net 45"),
            &["Acme"],
        ),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (out, steps) = t
        .ask_with(
            &t.ctx(grace),
            "Acme moved to net 45, what is their rebate?",
            &ctx_with(vec![], vec![]),
        )
        .await;
    let asked = out.unwrap();
    assert_eq!(asked.intent, Intent::Statement);
    assert_eq!(asked.noted.as_deref(), Some("Acme moved to net 45"));
    assert_eq!(asked.standalone_question, "What is the Acme rebate?");
    answered(asked.outcome);
    assert!(matches!(steps.last(), Some(Step::Answer(_))));
}

#[tokio::test]
async fn repeated_gap_increments_asks() {
    let t = T::scripted(
        router("What is the Zed rebate?", "question", Value::Null, &["zed"]),
        answer_reply(&[], 0.0),
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let hank = t.add_person("Hank Rearden", &["member"]).await;
    let asks = |t: &T| {
        let graph = t.graph.clone();
        let sys = t.sys();
        async move {
            let v = graph.view(&sys, &ko_store::Ref::main()).await.unwrap();
            let nodes = v.nodes_of_type(&TypeName::new("Question")).await.unwrap();
            assert_eq!(nodes.len(), 1);
            nodes[0].props.get("asks").cloned()
        }
    };
    for (i, who) in [grace, hank, grace].into_iter().enumerate() {
        let (out, _) = t
            .ask_with(&t.ctx(who), "zed rebate?", &ctx_with(vec![], vec![]))
            .await;
        assert!(matches!(out.unwrap().outcome, Outcome::Unanswered { .. }));
        assert_eq!(asks(&t).await, Some(json!(i as u64 + 1)));
    }
    assert_eq!(t.questions().await.len(), 1);

    // Read-only asks neither queue nor count.
    let (out, _) = t
        .ask_with(&t.ctx(grace), "zed rebate?", &AskContext::empty(false))
        .await;
    let Outcome::Unanswered { question, .. } = out.unwrap().outcome else {
        panic!("expected Unanswered");
    };
    assert!(question.is_none());
    assert_eq!(asks(&t).await, Some(json!(3)));
}

#[tokio::test]
async fn conversation_nodes_are_never_seeds_or_focus() {
    let (t, acme, grace) = tenant_with(
        router(
            "What is the Acme rebate?",
            "question",
            Value::Null,
            &["Acme"],
        ),
        answer_reply(&[1], 0.9),
    )
    .await;
    // A stored chat turn that mentions Acme and is readable by the asker.
    let turn = Node {
        id: NodeId::new(),
        ty: TypeName::new("Turn"),
        props: [("message".to_owned(), json!("Acme rebate chat"))]
            .into_iter()
            .collect(),
        labels: Default::default(),
        scopes: Default::default(),
    };
    let turn_id = turn.id;
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    tx.put_node(turn).unwrap();
    tx.commit_at(Cause::Human, "turn", Vec::new(), ts())
        .await
        .unwrap();
    let (out, _) = t
        .ask_with(&t.ctx(grace), "rebate?", &ctx_with(vec![], vec![turn_id]))
        .await;
    let asked = out.unwrap();
    assert!(asked.focus.contains(&acme));
    assert!(!asked.focus.contains(&turn_id));
}

// ---- spec 0034: classifying what people say --------------------------------------------------

#[tokio::test]
async fn preference_is_noted_never_queued_even_if_the_model_fills_a_standalone_question() {
    // What the real model did on 2026-12-02: a preference with a rewritten "question".
    let msg = "I run renewals for the EMEA accounts, keep answers short.";
    let (t, _acme, grace) = tenant_with(
        router(
            "I could not find anything about how I run renewals",
            "preference",
            json!("I run renewals for the EMEA accounts, keep answers short."),
            &["renewals"],
        ),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (out, steps) = t
        .ask_with(&t.ctx(grace), msg, &ctx_with(vec![], vec![]))
        .await;
    let asked = out.unwrap();
    assert_eq!(asked.intent, Intent::Preference);
    assert!(
        matches!(asked.outcome, Outcome::Noted { .. }),
        "{:?}",
        asked.outcome
    );
    assert!(matches!(
        steps.last(),
        Some(Step::Noted {
            kind: ko_answer::NotedKind::Preference,
            ..
        })
    ));
    assert!(t.requests_for(Purpose::Answer).is_empty());
    assert!(t.questions().await.is_empty());
}

#[tokio::test]
async fn a_standing_instruction_the_model_calls_a_question_is_still_a_preference() {
    // What gpt-5.4-mini did once on 2026-12-03: "Always answer in one sentence." came back as
    // intent question with the message as its standalone question, and was answered.
    let msg = "Always answer in one sentence.";
    let (t, _acme, grace) = tenant_with(
        router(msg, "question", json!(null), &["answer"]),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (out, steps) = t
        .ask_with(&t.ctx(grace), msg, &ctx_with(vec![], vec![]))
        .await;
    let asked = out.unwrap();
    assert_eq!(asked.intent, Intent::Preference);
    assert!(
        matches!(asked.outcome, Outcome::Noted { .. }),
        "{:?}",
        asked.outcome
    );
    assert!(matches!(
        steps.last(),
        Some(Step::Noted {
            kind: ko_answer::NotedKind::Preference,
            ..
        })
    ));
    assert!(t.requests_for(Purpose::Answer).is_empty());
    assert!(t.questions().await.is_empty());
}

#[tokio::test]
async fn a_standing_instruction_is_not_answered_as_the_previous_question() {
    // Captured 2026-12-03: after "and what about their rebate?" the model read "I run renewals
    // for the EMEA accounts, keep answers short." as intent question with the standalone
    // question "What about Contoso's rebate?", and answered the rebate again.
    let msg = "I run renewals for the EMEA accounts, keep answers short.";
    let (t, _acme, grace) = tenant_with(
        router(
            "What about Contoso's rebate?",
            "question",
            json!(null),
            &["Contoso rebate"],
        ),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (out, _) = t
        .ask_with(&t.ctx(grace), msg, &ctx_with(vec![], vec![]))
        .await;
    let asked = out.unwrap();
    assert_eq!(asked.intent, Intent::Preference);
    assert!(
        matches!(asked.outcome, Outcome::Noted { .. }),
        "{:?}",
        asked.outcome
    );
    assert!(t.requests_for(Purpose::Answer).is_empty());
    assert!(t.questions().await.is_empty());
}

#[tokio::test]
async fn a_question_about_answers_is_not_taken_for_a_preference() {
    let msg = "Can you answer in German?";
    let (t, _acme, grace) = tenant_with(
        router(msg, "question", json!(null), &["German"]),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (out, _) = t
        .ask_with(&t.ctx(grace), msg, &ctx_with(vec![], vec![]))
        .await;
    assert_eq!(out.unwrap().intent, Intent::Question);
}

#[tokio::test]
async fn the_router_is_told_to_name_what_a_follow_up_refers_to() {
    let (t, _acme, grace) = tenant_with(
        router(
            "What about Vantage Corp's earlier contract?",
            "question",
            json!(null),
            &["Vantage"],
        ),
        answer_reply(&[1], 0.9),
    )
    .await;
    let _ = t
        .ask_with(
            &t.ctx(grace),
            "What about before that?",
            &ctx_with(vec![], vec![]),
        )
        .await;
    let system = t.requests_for(Purpose::Router)[0]
        .system
        .clone()
        .unwrap_or_default();
    for rule in [
        "must name in full the companies, products or topics the history supplies",
        "each of them when the message says \"the two\"",
        "A message that names its own subject stands alone",
    ] {
        assert!(system.contains(rule), "missing {rule:?}: {system}");
    }
}

#[tokio::test]
async fn noting_message_with_interrogative_standalone_is_answered() {
    // A `?`-free message whose standalone question opens with an interrogative word is a question.
    let (t, _acme, grace) = tenant_with(
        router(
            "What is the Acme rebate",
            "statement",
            json!("Acme moved to net 45"),
            &["Acme"],
        ),
        answer_reply(&[1], 0.9),
    )
    .await;
    let (out, _) = t
        .ask_with(
            &t.ctx(grace),
            "Acme moved to net 45 tell me the rebate",
            &ctx_with(vec![], vec![]),
        )
        .await;
    assert!(matches!(out.unwrap().outcome, Outcome::Answered(_)));
}
