#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use std::collections::BTreeSet;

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
            // About Alpha under Omega's node: the statement names Alpha, so the two are about
            // one matter, but only the index brings the candidate.
            .assert(claim(s2, "q", "b", "Alpha: kiwi monthly billing applies"))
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

/// Five claims on one subject and one attribute, with different values and different
/// labels and scopes; only the model links them (verdicts by statement). Conflicts merge
/// only when they are about one subject and one attribute (spec 0054), hence the shared ones.
async fn four(w: &World) -> [ClaimId; 5] {
    let mut ids = Vec::new();
    let (sc1, sc2) = (w.scope("one").await, w.scope("two").await);
    let s = w.subject("Subject", None).await;
    for (name, labels) in [
        ("a", "confidential"),
        ("b", "confidential"),
        ("c", ""),
        ("d", ""),
        ("e", ""),
    ] {
        let ls: Vec<&str> = if labels.is_empty() {
            vec![]
        } else {
            vec![labels]
        };
        let c = claim(s, "attr", name, &format!("S-{name} wording"));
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

// ---- spec 0054 part C --------------------------------------------------------------------

/// The "mega-conflict": ten customers' renewal statements, alike in wording and different in
/// their dates, found as neighbours of each other and (wrongly) judged to contradict.
#[tokio::test]
async fn claims_about_different_customers_never_form_a_conflict() {
    let w = world_with(flagging(&["renews"]), DetectConfig::default()).await;
    let months = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
    ];
    let mut ids = Vec::new();
    for (i, month) in months.iter().enumerate() {
        let customer = w
            .subject(
                &format!(
                    "Customer {}",
                    ['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J'][i]
                ),
                None,
            )
            .await;
        ids.push(
            w.assert(claim(
                customer,
                "contract_end_date",
                &format!("2025-{:02}-28", i + 1),
                &format!(
                    "Account {i} renews every {month}, so its contract end date is recorded as 2025-{:02}-28",
                    i + 1
                ),
            ))
            .await,
        );
    }
    let d = w
        .engine
        .detect(&w.sys(), &main(), &ids, ts())
        .await
        .unwrap();
    assert!(!w.model.requests().is_empty(), "the judge was asked");
    assert!(d.conflicts.is_empty() && d.questions.is_empty(), "{d:?}");
    assert!(w.conflicts().await.is_empty());
    assert!(w.questions().await.is_empty());
    for id in &ids {
        assert!(w.edges(CONTRADICTS, *id).await.is_empty());
    }
}

/// Alike claims judged to support each other across customers do not lend each other belief.
#[tokio::test]
async fn claims_about_different_customers_never_support_each_other() {
    let model = MockChat::new().with_handler(|req| {
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .map(|(i, _)| json!({"index": i, "relation": "supports", "explanation": "alike"}))
            .collect();
        Ok(reply(json!({ "results": results })))
    });
    let w = world_with(model, DetectConfig::default()).await;
    let a = w.subject("Customer A", None).await;
    let b = w.subject("Customer B", None).await;
    w.assert(claim(
        a,
        "renewal",
        "march",
        "Account one renews every March",
    ))
    .await;
    let n = w
        .assert(claim(
            b,
            "renewal",
            "march",
            "Account two renews every March",
        ))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert!(!w.model.requests().is_empty());
    assert!(d.supports.is_empty());
    assert!(w.edges(SUPPORTS, n).await.is_empty());
}

#[tokio::test]
async fn conflicts_on_different_attributes_of_one_subject_do_not_merge() {
    // Terms: a vs b. Rebate: c vs d. The new claim e "contradicts" one claim of each.
    let model = MockChat::new().with_handler(|req| {
        let new = new_statement(req);
        let flags: &[&str] = if new.starts_with("Acme pays net 60") {
            &["Acme pays net 30"]
        } else if new.starts_with("Acme gets a 4 percent rebate") {
            &["Acme gets a 2 percent rebate"]
        } else if new.starts_with("Acme is a difficult account") {
            &["Acme pays net 30", "Acme gets a 2 percent rebate"]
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
    });
    let w = world_with(model, DetectConfig::default()).await;
    let acme = w.subject("Acme", None).await;
    w.assert(claim(acme, "terms", "net30", "Acme pays net 30"))
        .await;
    let b = w
        .assert(claim(acme, "terms", "net60", "Acme pays net 60"))
        .await;
    w.assert(claim(acme, "rebate", "2", "Acme gets a 2 percent rebate"))
        .await;
    let d = w
        .assert(claim(acme, "rebate", "4", "Acme gets a 4 percent rebate"))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[b], at(1))
        .await
        .unwrap();
    w.engine
        .detect(&w.sys(), &main(), &[d], at(2))
        .await
        .unwrap();
    assert_eq!(w.conflicts().await.len(), 2);
    // A claim bridging both attributes is judged against one claim of each conflict.
    let e = w
        .assert(claim(
            acme,
            "standing",
            "difficult",
            "Acme is a difficult account",
        ))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[e], at(3))
        .await
        .unwrap();
    let confs = w.conflicts().await;
    assert_eq!(confs.len(), 2, "terms and rebate stay separate: {confs:?}");
    assert_eq!(w.questions().await.len(), 2);
    for c in &confs {
        let predicates: BTreeSet<String> = {
            let mut p = BTreeSet::new();
            for id in &c.value.claims {
                p.insert(w.claim_rec(*id).await.value.predicate);
            }
            p
        };
        assert!(
            !(predicates.contains("terms") && predicates.contains("rebate")),
            "{predicates:?}"
        );
    }
}

#[tokio::test]
async fn the_prompt_treats_a_self_correction_as_a_supersession() {
    let w = world_with(flagging(&[]), DetectConfig::default()).await;
    let acme = w.subject("Acme", None).await;
    w.assert(claim(acme, "region", "emea", "Acme sells in Europe"))
        .await;
    let n = w
        .assert(claim(acme, "markets", "global", "Acme sells everywhere"))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    let system = w.model.requests()[0].system.clone().unwrap();
    assert!(
        system.contains("an earlier account and then corrects it")
            || system.contains("then corrects it")
    );
    assert!(system.contains("a supersession, not a disagreement between people"));
    assert!(system.contains("answer unrelated"));
    assert!(system.contains("Two different people or documents that give different values"));
    assert!(system.contains("Different customers or other different things never contradict"));
}
