#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Duration;
use common::*;
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_index::{EmbeddingIndex, Indexer, MemoryIndex};
use ko_kernel::*;
use ko_models::{ChatRequest, Embedder, MockChat, ModelError, ProviderInfo};
use serde_json::json;

fn at(secs: i64) -> chrono::DateTime<chrono::Utc> {
    ts() + Duration::seconds(secs)
}

fn new_statement(req: &ChatRequest) -> String {
    let content = &req.messages[0].content;
    content.lines().nth(1).unwrap_or_default().trim().to_owned()
}

/// A model that calls `contradicts` for each candidate whose text contains one of `needles`.
fn flagging(needles: &'static [&'static str]) -> MockChat {
    MockChat::new().with_handler(move |req| {
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .map(|(i, t)| {
                let rel = if needles.iter().any(|n| t.contains(n)) {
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

async fn link(w: &World, a: NodeId, b: NodeId) {
    let mut tx = w.graph.tx(&w.admin_ctx(), &main()).await.unwrap();
    tx.link("HAS_CONTRACT", a, b);
    tx.commit_at(Cause::Human, "link", vec![], ts())
        .await
        .unwrap();
}

#[tokio::test]
async fn prompt_states_the_test_and_the_reported_speech_rule() {
    let w = world_with(flagging(&[]), DetectConfig::default()).await;
    let s = w.subject("Acme", None).await;
    w.assert(claim(s, "terms", "net30", "Acme pays net 30"))
        .await;
    let n = w
        .assert(claim(s, "terms", "net60", "Acme pays net 60"))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    let req = &w.model.requests()[0];
    let system = req.system.clone().unwrap();
    for needle in [
        "cannot both be true",
        "Different attributes",
        "Different time periods",
        "fact and an opinion",
        "Reported speech",
        "judge the underlying claims, not the act of saying",
        "does not make both true",
    ] {
        assert!(system.contains(needle), "prompt lacks: {needle}");
    }
}

#[tokio::test]
async fn structural_match_the_model_rejects_is_no_conflict_and_no_question() {
    let w = world_with(flagging(&[]), DetectConfig::default()).await;
    let s = w.subject("Zenith Logistics", None).await;
    w.assert(claim(
        s,
        "has",
        "net30",
        "Zenith Logistics has payment terms of net 30",
    ))
    .await;
    let n = w
        .assert(claim(
            s,
            "has",
            "12000",
            "Zenith Logistics pays an annual platform fee of 12,000 euros",
        ))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    // the structurally matching pair was put to the model...
    assert_eq!(w.model.requests().len(), 1);
    assert!(
        candidates_of(&w.model.requests()[0])
            .iter()
            .any(|(_, t)| t.contains("net 30"))
    );
    // ...which said unrelated
    assert!(d.conflicts.is_empty() && d.questions.is_empty());
    assert!(w.conflicts().await.is_empty());
    assert!(w.questions().await.is_empty());
    assert!(w.edges(CONTRADICTS, n).await.is_empty());
}

#[tokio::test]
async fn current_and_previous_contract_are_not_a_conflict() {
    let w = world_with(flagging(&[]), DetectConfig::default()).await;
    let s = w.subject("Zenith Logistics", None).await;
    w.assert(claim(
        s,
        "contract",
        "2024",
        "Zenith's previous contract ended in 2024",
    ))
    .await;
    let n = w
        .assert(claim(
            s,
            "contract",
            "2027",
            "Zenith's current contract runs to 2027",
        ))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert!(d.conflicts.is_empty() && d.questions.is_empty());
    assert!(w.questions().await.is_empty());
}

#[tokio::test]
async fn contradiction_across_linked_subjects_is_found() {
    let w = world_with(flagging(&["net 30"]), DetectConfig::default()).await;
    let customer = w.subject("Initech", None).await;
    let contract = w.subject("Contract 7731", None).await;
    link(&w, customer, contract).await;
    let e = w
        .assert(claim(
            customer,
            "terms",
            "net30",
            "Payment is due within thirty days, net 30",
        ))
        .await;
    // unrelated filler on a third subject, never a candidate by subject or link
    let other = w.subject("Hooli", None).await;
    w.assert(claim(other, "city", "x", "Zork quux")).await;
    let n = w
        .assert(claim(
            contract,
            "clause",
            "net60",
            "Clause 4: due in sixty days",
        ))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert_eq!(d.conflicts.len(), 1);
    let confs = w.conflicts().await;
    assert_eq!(confs[0].value.claims, vec![e, n]);
}

#[tokio::test]
async fn reported_speech_with_different_subjects_meets_through_the_subject_name() {
    let w = world_with(flagging(&["net 30"]), DetectConfig::default()).await;
    let initech = w.subject("Initech", None).await;
    let maria = w.subject("Maria", None).await;
    let e = w
        .assert(claim(
            maria,
            "reports",
            "net30",
            "Maria from finance reports that Initech's signed contract specifies net 30",
        ))
        .await;
    let n = w
        .assert(claim(
            initech,
            "terms",
            "net60",
            "Tom cited the price list as the basis for saying the terms are net 60",
        ))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert_eq!(d.conflicts.len(), 1, "one conflict from the name mention");
    assert_eq!(w.conflicts().await[0].value.claims, vec![e, n]);
    assert_eq!(w.questions().await.len(), 1);
}

struct Same;

#[async_trait]
impl Embedder for Same {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "same".into(),
            model: "same".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }
    fn dimensions(&self) -> usize {
        2
    }
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError> {
        Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
    }
}

#[tokio::test]
async fn index_supplied_candidates_are_used() {
    let build = |with_index: bool| async move {
        let w = world_with(flagging(&["zebra"]), DetectConfig::default()).await;
        let s1 = w.subject("Alpha", None).await;
        let s2 = w.subject("Omega", None).await;
        w.assert(claim(
            s1,
            "p",
            "a",
            "zebra stripes mark the invoice cadence",
        ))
        .await;
        let n = w
            .assert(claim(s2, "q", "b", "kiwi monthly billing applies"))
            .await;
        let engine = if with_index {
            let index = Arc::new(MemoryIndex::new());
            let embedder: Arc<dyn Embedder> = Arc::new(Same);
            Indexer::new(w.store(), embedder.clone(), index.clone())
                .rebuild(&w.sys())
                .await
                .unwrap();
            assert!(index.len(w.tenant).await.unwrap() > 0);
            ConflictEngine::new(w.graph.clone(), w.model.clone(), DetectConfig::default())
                .with_index(index, embedder)
        } else {
            ConflictEngine::new(w.graph.clone(), w.model.clone(), DetectConfig::default())
        };
        let d = engine.detect(&w.sys(), &main(), &[n], ts()).await.unwrap();
        (d, w)
    };
    let (without, w0) = build(false).await;
    assert!(without.conflicts.is_empty());
    assert!(w0.model.requests().is_empty(), "nothing to ask about");
    let (with, w1) = build(true).await;
    assert_eq!(with.conflicts.len(), 1);
    assert_eq!(w1.conflicts().await.len(), 1);
}

#[tokio::test]
async fn candidates_are_capped_at_neighbours() {
    let w = world_with(
        flagging(&[]),
        DetectConfig {
            neighbours: 3,
            use_model: true,
        },
    )
    .await;
    let s = w.subject("Acme", None).await;
    for i in 0..8 {
        w.assert(claim(s, "p", &i.to_string(), &format!("Acme fact {i}")))
            .await;
    }
    let n = w.assert(claim(s, "p", "n", "Acme fact new")).await;
    w.engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert_eq!(candidates_of(&w.model.requests()[0]).len(), 3);
    assert_eq!(DetectConfig::default().neighbours, 12);
}

#[tokio::test]
async fn a_truncated_check_is_no_findings() {
    let w = world_with(MockChat::new(), DetectConfig::default()).await;
    let s = w.subject("Acme", None).await;
    w.assert(claim(s, "terms", "net30", "Acme pays net 30"))
        .await;
    let n = w
        .assert(claim(s, "terms", "net60", "Acme pays net 60"))
        .await;
    w.model.push_truncated();
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert!(d.conflicts.is_empty());
}

/// Four claims on distinct subjects so only the model links them; verdicts by statement.
async fn four(w: &World) -> [ClaimId; 5] {
    let mut ids = Vec::new();
    let (sc1, sc2) = (w.scope("one").await, w.scope("two").await);
    for (name, labels) in [
        ("a", "confidential"),
        ("b", "confidential"),
        ("c", ""),
        ("d", ""),
        ("e", ""),
    ] {
        let s = w.subject(&format!("Subject {name}"), None).await;
        let ls: Vec<&str> = if labels.is_empty() {
            vec![]
        } else {
            vec![labels]
        };
        let c = claim(s, name, name, &format!("S-{name} wording"));
        let scopes = match name {
            "a" | "b" => vec![sc1],
            "c" | "d" => vec![sc2],
            _ => vec![],
        };
        ids.push(w.assert_with(c, &ls, &scopes).await);
    }
    [ids[0], ids[1], ids[2], ids[3], ids[4]]
}

/// Flags, per new statement, the candidates it contradicts.
fn pairwise() -> MockChat {
    MockChat::new().with_handler(|req| {
        let new = new_statement(req);
        let flags: &[&str] = if new.starts_with("S-b") {
            &["S-a "]
        } else if new.starts_with("S-d") {
            &["S-c "]
        } else if new.starts_with("S-e") {
            &["S-a ", "S-c "]
        } else {
            &[]
        };
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .map(|(i, t)| {
                let rel = if flags.iter().any(|f| t.starts_with(f)) {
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

#[tokio::test]
async fn two_conflicts_merge_into_the_older_across_calls() {
    let w = world_with(pairwise(), DetectConfig::default()).await;
    let [a, b, c, d, e] = four(&w).await;
    let d1 = w
        .engine
        .detect(&w.sys(), &main(), &[b], at(1))
        .await
        .unwrap();
    let d2 = w
        .engine
        .detect(&w.sys(), &main(), &[d], at(2))
        .await
        .unwrap();
    assert_eq!(w.conflicts().await.len(), 2);
    assert_eq!(w.questions().await.len(), 2);
    let older = d1.conflicts[0];
    let newer = d2.conflicts[0];
    let d3 = w
        .engine
        .detect(&w.sys(), &main(), &[e], at(3))
        .await
        .unwrap();

    assert_eq!(d3.conflicts, vec![older], "the older conflict survives");
    let confs = w.conflicts().await;
    assert_eq!(confs.len(), 1);
    let conf = &confs[0];
    assert_eq!(conf.value.id, older);
    let mut got = conf.value.claims.clone();
    got.sort();
    let mut want = vec![a, b, c, d, e];
    want.sort();
    assert_eq!(got, want);
    // labels are the union over the claims
    assert_eq!(conf.labels, labels(&["confidential"]));
    assert_eq!(conf.scopes.len(), 2, "scopes of both conflicts are unioned");
    // the newer conflict and its question are gone; one question remains, for the older
    let qs = w.questions().await;
    assert_eq!(qs.len(), 1);
    assert!(
        w.edges(SPAWNED_BY, qs[0].value.id)
            .await
            .iter()
            .all(|x| x.to == NodeId::from(older))
    );
    assert!(
        w.store()
            .get_node(&w.sys(), &ko_store::Ref::main(), newer.into())
            .await
            .unwrap()
            .is_none()
    );
    // idempotent
    let head = w.head().await;
    let d4 = w
        .engine
        .detect(&w.sys(), &main(), &[e], at(4))
        .await
        .unwrap();
    assert!(d4.commit.is_none());
    assert_eq!(w.head().await, head);
}

#[tokio::test]
async fn three_way_disagreement_ends_as_one_conflict_in_any_order() {
    // every pair contradicts: three claims, any arrival order, one conflict with three sides
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0], [0, 2, 1]] {
        let w = world_with(flagging(&["net "]), DetectConfig::default()).await;
        let s = w.subject("Initech", None).await;
        let mut ids = Vec::new();
        for (i, v) in ["30", "45", "60"].iter().enumerate() {
            let other = w.subject(&format!("Speaker {i}"), None).await;
            let subject = if i == 1 { other } else { s };
            ids.push(
                w.assert(claim(
                    subject,
                    "x",
                    v,
                    &format!("Initech terms are net {v}"),
                ))
                .await,
            );
        }
        for (step, i) in order.iter().enumerate() {
            w.engine
                .detect(&w.sys(), &main(), &[ids[*i]], at(step as i64))
                .await
                .unwrap();
        }
        let confs = w.conflicts().await;
        assert_eq!(confs.len(), 1, "order {order:?}");
        assert_eq!(confs[0].value.claims.len(), 3, "order {order:?}");
        assert_eq!(w.questions().await.len(), 1, "order {order:?}");
    }
}

#[tokio::test]
async fn merging_inside_one_call_leaves_one_conflict_and_one_question() {
    let w = world_with(pairwise(), DetectConfig::default()).await;
    let [_a, b, _c, d, e] = four(&w).await;
    let det = w
        .engine
        .detect(&w.sys(), &main(), &[b, d, e], at(1))
        .await
        .unwrap();
    assert_eq!(det.conflicts.len(), 1);
    assert_eq!(det.questions.len(), 1);
    assert_eq!(w.conflicts().await.len(), 1);
    assert_eq!(w.questions().await.len(), 1);
    assert_eq!(w.conflicts().await[0].value.claims.len(), 5);
}
