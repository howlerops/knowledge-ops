#![allow(clippy::unwrap_used)]

//! Candidates through the text index (spec 0143): the lexical step and the subject-name step
//! ask the graph's `TextSearch` when it has one, and the store otherwise.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use ko_conflict::DetectConfig;
use ko_models::MockChat;
use serde_json::json;

fn flagging(needle: &'static str) -> MockChat {
    MockChat::new().with_handler(move |req| {
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .map(|(i, t)| {
                let rel = if t.contains(needle) {
                    "contradicts"
                } else {
                    "unrelated"
                };
                json!({"index": i, "relation": rel, "explanation": "judged"})
            })
            .collect();
        Ok(reply(json!({ "results": results })))
    })
}

/// Two claims about unlinked subjects that share words: only the lexical step offers one to
/// the model as a candidate for the other. Returns the candidate statements the model saw.
async fn lexical(text: bool) -> Vec<String> {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    let model = MockChat::new().with_handler(move |req| {
        let mut log = log.lock().unwrap();
        log.extend(candidates_of(req).into_iter().map(|(_, t)| t));
        Ok(reply(json!({ "results": [] })))
    });
    let w = world_with_text(model, DetectConfig::default(), text).await;
    let a = w.subject("Hangar", None).await;
    let b = w.subject("Depot", None).await;
    w.assert(claim(
        a,
        "cadence",
        "q",
        "Zeppelin deliveries happen quarterly",
    ))
    .await;
    // The new claim was committed by this process just before detection: it is in the index
    // through the commit hook, with no search in between.
    let n = w
        .assert(claim(
            b,
            "cadence",
            "m",
            "Zeppelin deliveries happen monthly",
        ))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    let out = seen.lock().unwrap();
    out.clone()
}

#[tokio::test]
async fn the_lexical_step_offers_the_same_candidate_with_and_without_the_index() {
    let wanted = vec!["Zeppelin deliveries happen quarterly".to_owned()];
    assert_eq!(lexical(false).await, wanted);
    assert_eq!(lexical(true).await, wanted);
}

#[tokio::test]
async fn a_claim_committed_by_this_process_is_in_the_index_when_detection_runs() {
    // The index is built by the first search; commits after that are applied by the commit
    // hook alone. Detect once (builds it), then commit two more claims and detect again.
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    let model = MockChat::new().with_handler(move |req| {
        log.lock()
            .unwrap()
            .extend(candidates_of(req).into_iter().map(|(_, t)| t));
        Ok(reply(json!({ "results": [] })))
    });
    let w = world_with_text(model, DetectConfig::default(), true).await;
    let a = w.subject("Hangar", None).await;
    let b = w.subject("Depot", None).await;
    let first = w
        .assert(claim(
            a,
            "cadence",
            "q",
            "Zeppelin deliveries happen quarterly",
        ))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[first], ts())
        .await
        .unwrap();
    seen.lock().unwrap().clear();
    let n = w
        .assert(claim(
            b,
            "cadence",
            "m",
            "Zeppelin deliveries happen monthly",
        ))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec!["Zeppelin deliveries happen quarterly".to_owned()]
    );
}

/// A claim that names the subject only inside a longer word, and shares no word with the new
/// claim.
async fn name_inside_a_word(text: bool) -> usize {
    let w = world_with_text(flagging("thirty"), DetectConfig::default(), text).await;
    let initech = w.subject("Initech", None).await;
    let maria = w.subject("Maria", None).await;
    w.assert(claim(
        maria,
        "reports",
        "x",
        "Maria from finance reports InitechCorp contract specifies thirty days",
    ))
    .await;
    let n = w
        .assert(claim(
            initech,
            "terms",
            "y",
            "Tom cited price list basis saying terms sixty",
        ))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    d.conflicts.len()
}

#[tokio::test]
async fn the_name_step_can_miss_what_the_full_scan_finds() {
    // The documented difference: the scan tests every statement for the name as a substring;
    // the index only offers claims that share a whole word with the name.
    assert_eq!(name_inside_a_word(false).await, 1, "full scan");
    assert_eq!(
        name_inside_a_word(true).await,
        0,
        "index: a longer word is not the name"
    );
}

/// A claim that names the subject as a word, sharing no other word with the new claim.
async fn name_as_a_word(text: bool) -> usize {
    let w = world_with_text(flagging("thirty"), DetectConfig::default(), text).await;
    let initech = w.subject("Initech", None).await;
    let maria = w.subject("Maria", None).await;
    w.assert(claim(
        maria,
        "reports",
        "x",
        "Maria from finance reports Initech contract specifies thirty days",
    ))
    .await;
    let n = w
        .assert(claim(
            initech,
            "terms",
            "y",
            "Tom cited price list basis saying terms sixty",
        ))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    d.conflicts.len()
}

#[tokio::test]
async fn the_name_step_finds_a_statement_that_names_the_subject_with_or_without_the_index() {
    assert_eq!(name_as_a_word(false).await, 1);
    assert_eq!(name_as_a_word(true).await, 1);
}
