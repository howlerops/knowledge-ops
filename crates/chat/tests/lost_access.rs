#![allow(clippy::unwrap_used)]
//! Spec 0218: a turn's labels are fixed when it is written. When a claim its answer drew on is
//! relabelled (the asker can no longer read it), that answer is no longer shown to the model as
//! history, and the running summary that folds it in is left out too, at once.

mod common;

use common::*;
use ko_chat::ChatConfig;
use ko_graph::ROLE_MEMBER;
use ko_kernel::*;
use ko_store::Ref;
use serde_json::{Value, json};

/// What a file relabel does to a claim drawn from it, in one commit.
async fn relabel_claim(w: &W, claim: ClaimId, lbls: &[&str]) {
    let store = w.graph.system_store(&w.sys()).unwrap();
    let mut node = store
        .get_node(&w.sys(), &Ref::main(), claim.into())
        .await
        .unwrap()
        .unwrap();
    node.labels = labels(lbls);
    let mut tx = w.graph.tx(&w.sys(), &BranchName::main()).await.unwrap();
    tx.put_node(node).unwrap();
    tx.commit_at(Cause::Human, "relabel file", Vec::new(), ts(20))
        .await
        .unwrap();
}

/// The scripted composer writes `text` and cites the statements holding `cite`.
fn answer_with(w: &W, text: &str, cite: &str) {
    let mut s = w.script();
    s.answer = json!({ "answerable": true, "answer": text, "used": [1], "confidence": 0.9 });
    s.cite = cite.into();
}

#[tokio::test]
async fn a_turn_built_on_a_relabelled_claim_leaves_the_history() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    let secret = w
        .claim(
            acme,
            "discount",
            "40",
            "Acme gets the SECRETX discount",
            &[],
            &[],
        )
        .await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    w.script().router = Box::new(|m| {
        let terms: &[&str] = if m.contains("discount") {
            &["SECRETX"]
        } else {
            &["renews"]
        };
        router_reply(m, "question", Value::Null, terms)
    });
    let t = w.thread(mia).await;
    answer_with(&w, "Acme gets the SECRETX discount [1].", "SECRETX");
    w.ask(mia, t.id, "Which discount does Acme get?").await;

    // Control: while she can read the claim, the earlier answer is history.
    answer_with(&w, "Acme renews in January [1].", "renews");
    let mark = w.request_count();
    w.ask(mia, t.id, "When does Acme renew?").await;
    assert!(w.sent_for_asking_since(mark).contains("SECRETX"));

    // Relabelled: the next question, straight away, no longer carries it.
    relabel_claim(&w, secret, &["confidential"]).await;
    let mark = w.request_count();
    w.ask(mia, t.id, "And when again does Acme renew?").await;
    let sent = w.sent_for_asking_since(mark);
    assert!(!sent.contains("SECRETX"), "leak: {sent}");
    // The other turns are still history.
    assert!(sent.contains("When does Acme renew?"), "{sent}");
}

#[tokio::test]
async fn a_summary_that_folds_in_such_a_turn_is_left_out() {
    let config = ChatConfig {
        history_turns: 1,
        ..ChatConfig::default()
    };
    let w = W::with_config(config).await;
    let acme = w.entity("Customer", "Acme").await;
    let secret = w
        .claim(
            acme,
            "discount",
            "40",
            "Acme gets the SECRETX discount",
            &[],
            &[],
        )
        .await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    w.script().router = Box::new(|m| {
        let terms: &[&str] = if m.contains("discount") {
            &["SECRETX"]
        } else {
            &["renews"]
        };
        router_reply(m, "question", Value::Null, terms)
    });
    let t = w.thread(mia).await;
    answer_with(&w, "Acme gets the SECRETX discount [1].", "SECRETX");
    w.ask(mia, t.id, "Which discount does Acme get?").await;
    answer_with(&w, "Acme renews in January [1].", "renews");
    w.ask(mia, t.id, "When does Acme renew? one").await;
    w.ask(mia, t.id, "When does Acme renew? two").await; // turns 0 and 1 are folded

    // Control: the summary is used while every turn it covers is readable.
    let mark = w.request_count();
    w.ask(mia, t.id, "When does Acme renew? three").await;
    assert!(w.sent_for_asking_since(mark).contains("SUMMARYMARK"));

    relabel_claim(&w, secret, &["confidential"]).await;
    let mark = w.request_count();
    w.ask(mia, t.id, "When does Acme renew? four").await;
    let sent = w.sent_for_asking_since(mark);
    assert!(!sent.contains("SUMMARYMARK"), "{sent}");
    assert!(!sent.contains("SECRETX"), "leak: {sent}");
}
