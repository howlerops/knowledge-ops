#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_conflict::{ConflictError, DetectConfig, structurally_contradict};
use ko_kernel::*;
use ko_models::{MockChat, Purpose};
use serde_json::json;

fn c(subject: NodeId, pred: &str, obj: &str) -> Claim {
    claim(subject, pred, obj, &format!("{pred} is {obj}"))
}

#[test]
fn structural_rule_cases() {
    let s = NodeId::new();
    let a = c(s, "payment terms", "net30");
    // different object, same subject+predicate
    assert!(structurally_contradict(&a, &c(s, "payment terms", "net60")));
    // predicate compared trimmed and case-insensitively
    assert!(structurally_contradict(
        &a,
        &c(s, "  Payment Terms ", "net60")
    ));
    // same object: no contradiction
    assert!(!structurally_contradict(
        &a,
        &c(s, "payment terms", "net30")
    ));
    // different predicate or subject
    assert!(!structurally_contradict(&a, &c(s, "region", "net60")));
    assert!(!structurally_contradict(
        &a,
        &c(NodeId::new(), "payment terms", "net60")
    ));
    // node vs value objects differ
    let mut n = c(s, "payment terms", "x");
    n.object = ClaimObject::Node(NodeId::new());
    assert!(structurally_contradict(&a, &n));
    // perceptions and inactive claims never take part
    let mut p = c(s, "payment terms", "net60");
    p.kind = ClaimKind::Perception;
    assert!(!structurally_contradict(&a, &p));
    assert!(!structurally_contradict(&p, &a));
    for st in [ClaimStatus::Retracted, ClaimStatus::Superseded] {
        let mut i = c(s, "payment terms", "net60");
        i.status = st;
        assert!(!structurally_contradict(&a, &i));
    }
}

#[tokio::test]
async fn detect_structural_creates_conflict_question_and_edge() {
    let w = world(no_model()).await;
    let subj = w.subject("Acme", None).await;
    let e = w
        .assert(claim(subj, "payment terms", "net30", "Acme pays net 30"))
        .await;
    let n = w
        .assert(claim(subj, "Payment Terms", "net60", "Acme pays net 60"))
        .await;

    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert_eq!(d.conflicts.len(), 1);
    assert_eq!(d.questions.len(), 1);
    assert!(d.supports.is_empty());
    let commit = d.commit.unwrap();
    assert_eq!(
        commit.meta.cause,
        Cause::System {
            job: "conflict-detect".into()
        }
    );
    assert!(w.model.requests().is_empty());

    let edges = w.edges(CONTRADICTS, n).await;
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].to, NodeId::from(e));

    let confs = w.conflicts().await;
    assert_eq!(confs.len(), 1);
    let conf = &confs[0].value;
    assert_eq!(conf.id, d.conflicts[0]);
    assert_eq!(conf.claims, vec![e, n]);
    assert_eq!(conf.status, ConflictStatus::Open);
    assert_eq!(conf.owner, None);
    assert_eq!(conf.opened_at, ts());
    assert!(conf.resolution.is_none());

    let qs = w.questions().await;
    assert_eq!(qs.len(), 1);
    let q = &qs[0].value;
    assert_eq!(q.id, d.questions[0]);
    assert_eq!(q.status, QuestionStatus::Open);
    assert_eq!(q.priority, 1.0);
    assert_eq!(q.target, Some(subj));
    assert_eq!(
        q.text,
        "Two statements about \"Acme\" disagree: (1) \"Acme pays net 30\" (2) \"Acme pays net 60\". \
         Which is correct, or are both true in different situations?"
    );
    let spawned = w.edges(SPAWNED_BY, q.id).await;
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].to, NodeId::from(conf.id));
    // both claims are kept active
    assert_eq!(w.claim_rec(e).await.value.status, ClaimStatus::Active);
    assert_eq!(w.claim_rec(n).await.value.status, ClaimStatus::Active);
}

#[tokio::test]
async fn detect_model_contradiction_and_support() {
    let model = MockChat::new().with_handler(|req| {
        let results: Vec<_> = common::candidates_of(req)
            .into_iter()
            .map(|(i, text)| {
                let rel = if text.contains("alpha") {
                    "contradicts"
                } else if text.contains("beta") {
                    "supports"
                } else {
                    "unrelated"
                };
                json!({"index": i, "relation": rel, "explanation": "because"})
            })
            .chain([
                json!({"index": 99, "relation": "contradicts", "explanation": "out of range"}),
                json!({"index": -1, "relation": "supports", "explanation": "negative"}),
            ])
            .collect();
        Ok(reply(json!({ "results": results })))
    });
    let w = world_with(model, DetectConfig::default()).await;
    let acme = w.subject("Acme", None).await;
    let other = w.subject("Zed", None).await;
    let alpha = w
        .assert(claim(
            acme,
            "region",
            "emea",
            "Acme sells only in alpha markets",
        ))
        .await;
    let beta = w
        .assert(claim(
            acme,
            "tier",
            "gold",
            "Acme is a beta customer in good standing",
        ))
        .await;
    // different subject, found lexically
    let lex = w
        .assert(claim(
            other,
            "note",
            "x",
            "Zed unrelated trivia about Acme sells",
        ))
        .await;
    let n = w
        .assert(claim(
            acme,
            "markets",
            "global",
            "Acme sells in every market",
        ))
        .await;

    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();

    // exactly one request, with the right purpose and schema, listing the new statement
    let reqs = w.model.requests();
    assert_eq!(reqs.len(), 1);
    let req = &reqs[0];
    assert_eq!(req.purpose, Purpose::ConflictCheck);
    let schema = req.json_schema.as_ref().unwrap();
    assert_eq!(schema["properties"]["results"]["type"], "array");
    let prompt = &req.messages[0].content;
    assert!(prompt.contains("Acme sells in every market"));
    let cands: Vec<String> = candidates_of(req).into_iter().map(|(_, t)| t).collect();
    assert_eq!(cands.len(), 3);
    assert!(cands.iter().any(|t| t.contains("alpha")));
    assert!(cands.iter().any(|t| t.contains("beta")));
    assert!(cands.iter().any(|t| t.contains("Zed unrelated")));
    // same-subject candidates come before lexical-only ones
    assert!(cands[2].contains("Zed unrelated"));

    assert_eq!(d.supports, vec![(n, beta)]);
    assert_eq!(d.conflicts.len(), 1);
    let confs = w.conflicts().await;
    assert_eq!(confs[0].value.claims, vec![alpha, n]);
    assert_eq!(w.edges(CONTRADICTS, n).await.len(), 1);
    let sup = w.edges(SUPPORTS, n).await;
    assert_eq!(sup.len(), 1);
    assert_eq!(sup[0].to, NodeId::from(beta));
    assert!(w.edges(SUPPORTS, lex).await.is_empty());
}

#[tokio::test]
async fn detect_ignores_perceptions_and_inactive() {
    // an empty mock fails any call, so a model call here would error
    let w = world(DetectConfig::default()).await;
    let s = w.subject("Acme", None).await;
    let mut perception = claim(s, "mood", "happy", "Acme seems happy");
    perception.kind = ClaimKind::Perception;
    let p = w.assert(perception).await;
    let mut old = claim(s, "mood", "angry", "Acme was angry");
    old.status = ClaimStatus::Superseded;
    w.assert(old).await;
    let mut gone = claim(s, "mood", "sad", "Acme was sad");
    gone.status = ClaimStatus::Retracted;
    w.assert(gone).await;
    let fact = w
        .assert(claim(s, "mood", "neutral", "Acme is neutral"))
        .await;

    // fact against inactive claims and a perception: nothing to compare
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[fact], ts())
        .await
        .unwrap();
    assert!(d.conflicts.is_empty() && d.questions.is_empty() && d.commit.is_none());
    // a perception as the new claim never conflicts
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[p], ts())
        .await
        .unwrap();
    assert!(d.conflicts.is_empty() && d.commit.is_none());
    assert!(w.model.requests().is_empty());
    assert!(w.conflicts().await.is_empty());
}

#[tokio::test]
async fn detect_extends_existing_open_conflict() {
    let w = world(no_model()).await;
    let s = w.subject("Acme", None).await;
    let e = w
        .assert(claim(s, "terms", "net30", "Acme pays net 30"))
        .await;
    let n1 = w
        .assert(claim(s, "terms", "net60", "Acme pays net 60"))
        .await;
    let d1 = w
        .engine
        .detect(&w.sys(), &main(), &[n1], ts())
        .await
        .unwrap();
    let n2 = w
        .assert(claim(s, "terms", "net90", "Acme pays net 90"))
        .await;
    let d2 = w
        .engine
        .detect(&w.sys(), &main(), &[n2], ts())
        .await
        .unwrap();

    assert_eq!(d2.conflicts, d1.conflicts);
    assert!(d2.questions.is_empty());
    let confs = w.conflicts().await;
    assert_eq!(confs.len(), 1);
    // n2 contradicts both e and n1, but it joins the one open conflict
    assert_eq!(confs[0].value.claims, vec![e, n1, n2]);
    assert_eq!(w.questions().await.len(), 1);
    assert_eq!(w.edges(CONTRADICTS, n2).await.len(), 2);
}

#[tokio::test]
async fn detect_between_new_claims() {
    let w = world(no_model()).await;
    let s = w.subject("Acme", None).await;
    let n1 = w
        .assert(claim(s, "terms", "net30", "Acme pays net 30"))
        .await;
    let n2 = w
        .assert(claim(s, "terms", "net60", "Acme pays net 60"))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n1, n2, n1], ts())
        .await
        .unwrap();
    assert_eq!(d.conflicts.len(), 1);
    assert_eq!(d.questions.len(), 1);
    let confs = w.conflicts().await;
    assert_eq!(confs[0].value.claims, vec![n1, n2]);
    // one edge for the pair, whichever direction
    let total = w.edges(CONTRADICTS, n1).await.len() + w.edges(CONTRADICTS, n2).await.len();
    assert_eq!(total, 1);
}

#[tokio::test]
async fn detect_idempotent_and_no_commit_when_clean() {
    let model = MockChat::new().with_handler(|req| {
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .map(|(i, t)| {
                // The structural match is only a candidate now: the model gives the verdict.
                let rel = if t.contains("net 30") {
                    "contradicts"
                } else {
                    "supports"
                };
                json!({"index": i, "relation": rel, "explanation": "judged"})
            })
            .collect();
        Ok(reply(json!({ "results": results })))
    });
    let w = world_with(model, DetectConfig::default()).await;
    let s = w.subject("Acme", None).await;
    let e = w
        .assert(claim(s, "terms", "net30", "Acme pays net 30"))
        .await;
    let sup = w
        .assert(claim(s, "billing", "monthly", "Acme is billed monthly"))
        .await;
    let n = w
        .assert(claim(s, "terms", "net60", "Acme pays net 60"))
        .await;

    let d1 = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert!(d1.commit.is_some());
    assert_eq!(d1.conflicts.len(), 1);
    assert_eq!(d1.supports, vec![(n, sup)]);
    let head = w.head().await;

    let d2 = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert!(d2.commit.is_none());
    assert!(d2.conflicts.is_empty() && d2.questions.is_empty() && d2.supports.is_empty());
    assert_eq!(w.head().await, head);
    assert_eq!(w.conflicts().await.len(), 1);
    assert_eq!(w.questions().await.len(), 1);

    // a claim with nothing to compare against writes nothing
    let lonely = w
        .assert(claim(w.subject("Solo", None).await, "x", "1", "Zork quux"))
        .await;
    let head = w.head().await;
    let d3 = w
        .engine
        .detect(&w.sys(), &main(), &[lonely], ts())
        .await
        .unwrap();
    assert!(d3.commit.is_none());
    assert_eq!(w.head().await, head);
    let _ = e;
}

#[tokio::test]
async fn detect_model_error_writes_nothing() {
    let w = world(DetectConfig::default()).await;
    let s = w.subject("Acme", None).await;
    w.assert(claim(s, "terms", "net30", "Acme pays net 30"))
        .await;
    w.assert(claim(s, "billing", "monthly", "Acme is billed monthly"))
        .await;
    let n = w
        .assert(claim(s, "terms", "net60", "Acme pays net 60"))
        .await;
    w.model.push_error("provider down");
    let head = w.head().await;

    let err = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap_err();
    assert!(matches!(err, ConflictError::Model(_)), "{err:?}");
    // the structural contradiction found before the failure was not written either
    assert_eq!(w.head().await, head);
    assert!(w.conflicts().await.is_empty());
    assert!(w.questions().await.is_empty());
}

#[tokio::test]
async fn detect_requires_system_ctx() {
    let w = world(no_model()).await;
    let s = w.subject("Acme", None).await;
    let n = w
        .assert(claim(s, "terms", "net30", "Acme pays net 30"))
        .await;
    let err = w
        .engine
        .detect(&w.admin_ctx(), &main(), &[n], ts())
        .await
        .unwrap_err();
    assert!(matches!(err, ConflictError::Graph(_)), "{err:?}");
}

#[tokio::test]
async fn conflict_inherits_labels_and_scopes_and_owner() {
    let w = world(no_model()).await;
    let olive = w.add("Olive", &["member"]).await;
    let s = w.subject("Acme", Some(olive)).await;
    let s1 = w.scope("one").await;
    let s2 = w.scope("two").await;
    let e = w
        .assert_with(claim(s, "terms", "net30", "Acme pays net 30"), &[], &[s1])
        .await;
    let n = w
        .assert_with(
            claim(s, "terms", "net60", "Acme pays net 60"),
            &["confidential"],
            &[s2],
        )
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    let confs = w.conflicts().await;
    assert_eq!(confs.len(), 1);
    assert_eq!(confs[0].value.claims, vec![e, n]);
    assert_eq!(confs[0].value.owner, Some(olive));
    assert_eq!(confs[0].labels, labels(&["confidential"]));
    assert_eq!(confs[0].scopes, [s1, s2].into_iter().collect());
    let q = &w.questions().await[0];
    assert_eq!(q.value.id, d.questions[0]);
    assert_eq!(q.labels, confs[0].labels);
    assert_eq!(q.scopes, confs[0].scopes);

    // extending with a claim in a further scope widens the conflict's scopes
    let s3 = w.scope("three").await;
    let n2 = w
        .assert_with(claim(s, "terms", "net90", "Acme pays net 90"), &[], &[s3])
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[n2], ts())
        .await
        .unwrap();
    let confs = w.conflicts().await;
    assert_eq!(confs.len(), 1);
    assert_eq!(confs[0].value.claims, vec![e, n, n2]);
    assert_eq!(confs[0].scopes, [s1, s2, s3].into_iter().collect());
}

/// Two claims on one subject with different predicates: not structural contradictions, so
/// the only way to a finding is through the model.
async fn model_only_pair(w: &World) -> ClaimId {
    let acme = w.subject("Acme", None).await;
    w.assert(claim(acme, "region", "emea", "Acme sells in Europe"))
        .await;
    w.assert(claim(acme, "markets", "global", "Acme sells everywhere"))
        .await
}

#[tokio::test]
async fn missing_results_means_no_findings() {
    // The model's reply has no `results` at all.
    let model = MockChat::new().with_handler(|_| Ok(reply(json!({}))));
    let w = world_with(model, DetectConfig::default()).await;
    let n = model_only_pair(&w).await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert_eq!(w.model.requests().len(), 1);
    assert!(d.conflicts.is_empty());
    assert!(d.questions.is_empty());
    assert!(d.supports.is_empty());
    assert!(d.commit.is_none());
}

#[tokio::test]
async fn a_schema_violation_after_retries_means_no_findings_too() {
    // What a `ResilientChat` returns once its attempts are used up.
    let model = MockChat::new().with_handler(|_| {
        Err(ko_models::ModelError::SchemaViolation(
            "missing or invalid: results".into(),
        ))
    });
    let w = world_with(model, DetectConfig::default()).await;
    let n = model_only_pair(&w).await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    assert!(d.conflicts.is_empty());
    assert!(d.commit.is_none());

    // Other model errors still fail the detection.
    let model = MockChat::new().with_handler(|_| {
        Err(ko_models::ModelError::Status {
            status: 502,
            body: String::new(),
        })
    });
    let w = world_with(model, DetectConfig::default()).await;
    let n = model_only_pair(&w).await;
    let e = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap_err();
    assert!(matches!(e, ConflictError::Model(_)), "{e:?}");
}
