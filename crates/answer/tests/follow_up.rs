#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use ko_answer::{AskContext, PriorTurn};
use ko_kernel::*;
use ko_models::Purpose;
use serde_json::{Value, json};

fn router(standalone: &str) -> Value {
    json!({
        "ack": "Got it Grace.", "plan": "answer", "clarifying_question": null,
        "search_terms": ["renewal"], "types": [],
        "standalone_question": standalone, "intent": "question", "noted": null
    })
}

/// A tenant with Vantage Corp and Orbit Systems; the router returns `replies` in turn (the last
/// repeats). Returns the tenant, the two ids and the number of router calls made.
async fn tenant(replies: Vec<Value>) -> (T, NodeId, NodeId, PersonId, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let t = T::with_handler(move |req| match req.purpose {
        Purpose::Router => {
            let i = c.fetch_add(1, Ordering::SeqCst);
            json_reply(replies[i.min(replies.len() - 1)].clone())
        }
        Purpose::Answer => json_reply(answer_reply(&[1], 0.9)),
        _ => Err(ko_models::ModelError::Scripted("unexpected purpose".into())),
    })
    .await;
    let vantage = t.node("Customer", "Vantage Corp").await;
    let orbit = t.node("Customer", "Orbit Systems").await;
    t.claim(vantage, "Vantage Corp renews every May", 0.9, &[], &[])
        .await;
    t.claim(orbit, "Orbit Systems renews every November", 0.9, &[], &[])
        .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    (t, vantage, orbit, grace, calls)
}

fn convo(focus: Vec<NodeId>, last: Vec<NodeId>) -> AskContext {
    AskContext {
        history: vec![PriorTurn {
            question: "When does Vantage Corp renew?".into(),
            answer: "Every May [1].".into(),
        }],
        focus,
        last_subjects: last,
        queue_unanswered: true,
        ..AskContext::default()
    }
}

#[tokio::test]
async fn unchanged_router_output_gets_a_second_attempt_listing_candidates() {
    let msg = "Which of the two renews first in the year?";
    let (t, v, o, grace, calls) = tenant(vec![
        router(msg),
        router("Which of Vantage Corp and Orbit Systems renews first in the year?"),
    ])
    .await;
    let (out, _) = t
        .ask_with(&t.ctx(grace), msg, &convo(vec![v, o], vec![]))
        .await;
    let asked = out.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(asked.standalone_question.contains("Vantage Corp"));
    assert!(asked.standalone_question.contains("Orbit Systems"));
    let reqs = t.requests_for(Purpose::Router);
    let second = serde_json::to_string(&reqs[1]).unwrap();
    assert!(second.contains("Vantage Corp; Orbit Systems"), "{second}");
    let first = serde_json::to_string(&reqs[0]).unwrap();
    assert!(!first.contains("Subjects the conversation has been about"));
}

#[tokio::test]
async fn a_router_that_fails_twice_gets_the_last_subjects_appended() {
    let msg = "Which of the two renews first in the year?";
    let (t, v, o, grace, calls) = tenant(vec![router(msg)]).await;
    let (out, _) = t
        .ask_with(&t.ctx(grace), msg, &convo(vec![v, o], vec![v, o]))
        .await;
    let asked = out.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        asked.standalone_question,
        format!("{msg} (about Vantage Corp and Orbit Systems)")
    );
}

#[tokio::test]
async fn a_fine_standalone_question_costs_no_second_call() {
    let msg = "Which of the two renews first in the year?";
    let (t, v, o, grace, calls) = tenant(vec![router(
        "Which of Vantage Corp and Orbit Systems renews first in the year?",
    )])
    .await;
    let (out, _) = t
        .ask_with(&t.ctx(grace), msg, &convo(vec![v, o], vec![]))
        .await;
    out.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_topic_switch_is_untouched() {
    let msg = "How long is the standard pallet warranty?";
    let (t, v, o, grace, calls) = tenant(vec![router(msg)]).await;
    let (out, _) = t
        .ask_with(&t.ctx(grace), msg, &convo(vec![v, o], vec![v, o]))
        .await;
    assert_eq!(out.unwrap().standalone_question, msg);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_message_naming_its_subject_is_untouched() {
    let msg = "And Orbit Systems' payment terms?";
    let (t, v, o, grace, calls) = tenant(vec![router(msg)]).await;
    let (out, _) = t
        .ask_with(&t.ctx(grace), msg, &convo(vec![v, o], vec![v]))
        .await;
    assert_eq!(out.unwrap().standalone_question, msg);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn german_and_spanish_referring_words_trigger_the_guard() {
    for msg in [
        "Welche der beiden erneuert zuerst im Jahr?",
        "¿Cuál de los dos renueva primero?",
    ] {
        let (t, v, o, grace, calls) = tenant(vec![router(msg)]).await;
        let (out, _) = t
            .ask_with(&t.ctx(grace), msg, &convo(vec![v, o], vec![v, o]))
            .await;
        let q = out.unwrap().standalone_question;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "{msg}");
        assert!(q.ends_with("(about Vantage Corp and Orbit Systems)"), "{q}");
    }
}

#[tokio::test]
async fn without_conversation_nothing_is_guarded() {
    let msg = "Which of the two renews first?";
    let (t, _v, _o, grace, calls) = tenant(vec![router(msg)]).await;
    let (out, _) = t
        .ask_with(&t.ctx(grace), msg, &AskContext::empty(true))
        .await;
    assert_eq!(out.unwrap().standalone_question, msg);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
