//! Spec 0204: composed answers have a voice. Offline: the model is scripted.

#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_answer::{BLOCKS_VOICE, VOICE, check_voice};
use ko_kernel::*;
use ko_models::Purpose;
use serde_json::json;

const MARKDOWN: &str = "Two rivals are recorded.\n\n### Acme\n- **Acme**: about $900 a month [3]\n\
- Slow to implement [2, 3]\n\n| Rival | Price |\n|---|---|\n| Acme | $900 [3] |\n| Beta | $700 [2] |\n";

#[tokio::test]
async fn the_composer_is_told_the_voice_and_markdown_comes_back_intact_and_renumbered() {
    let t = T::scripted(
        router_reply("Got it Grace.", &["Acme", "Beta"]),
        json!({ "answerable": true, "answer": MARKDOWN, "used": [2, 3], "confidence": 0.9 }),
    )
    .await;
    let acme = t.node("Competitor", "Acme").await;
    let beta = t.node("Competitor", "Beta").await;
    t.claim(acme, "Acme costs about $900 a month", 0.9, &[], &[])
        .await;
    t.claim(beta, "Beta costs about $700 a month", 0.9, &[], &[])
        .await;
    t.claim(acme, "Acme is slow to implement", 0.9, &[], &[])
        .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "Compare Acme and Beta").await;
    let a = answered(out.unwrap());

    let system = t.requests_for(Purpose::Answer)[0].system.clone().unwrap();
    // Spec 0206: with blocks on (the default) the voice is followed by the blocks rule, which is
    // then the last thing the composer reads; the 0204 voice text itself is unchanged.
    assert!(
        system.ends_with(BLOCKS_VOICE) && system.contains(VOICE),
        "the voice is the last thing the composer reads"
    );
    assert!(system.contains("Put the answer to the question first"));

    // Headings, bullets and the table are as written; only the marks were renumbered in order
    // of first appearance (3 became 1, 2 became 2).
    let expected = MARKDOWN.replace("[3]", "[1]").replace("[2, 3]", "[2, 1]");
    assert_eq!(a.text, expected);
    assert_eq!(
        a.citations.iter().map(|c| c.index).collect::<Vec<_>>(),
        vec![1, 2]
    );
    let report = check_voice(&a.text);
    assert!(report.well_formed(), "{report:?}");
    assert_eq!((report.headings, report.tables), (1, 1));
    assert!(report.max_marks_in_a_row <= 2);
}

#[tokio::test]
async fn the_voice_comes_after_the_context_rule() {
    // A conversation adds the context rule; the voice still comes last.
    let t = T::scripted(
        router_reply("Got it.", &["Acme"]),
        json!({ "answerable": true, "answer": "Acme is slow [1].", "used": [1], "confidence": 0.9 }),
    )
    .await;
    let acme = t.node("Competitor", "Acme").await;
    t.claim_full(
        acme,
        ClaimObject::Value(json!(1)),
        "Acme is slow",
        0.9,
        ClaimKind::Fact,
        &[],
        &[],
    )
    .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let ctx = ko_answer::AskContext {
        summary: Some("They asked about rivals.".into()),
        ..ko_answer::AskContext::empty(true)
    };
    let (out, _) = t.ask_with(&t.ctx(grace), "Is Acme slow?", &ctx).await;
    out.unwrap();
    let system = t.requests_for(Purpose::Answer)[0].system.clone().unwrap();
    assert!(system.contains("context only"));
    assert!(system.ends_with(BLOCKS_VOICE) && system.contains(VOICE));
}
