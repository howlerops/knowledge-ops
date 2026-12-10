#![allow(clippy::unwrap_used)]
//! Spec 0172: a detection whose commit loses the head race to a writer that only adds what
//! detection does not read (the API's save of a capture) writes the same result on the new head
//! and asks the model nothing again; a writer that changes what it read makes it plan again.

mod common;
#[path = "common/racing.rs"]
mod racing;

use std::sync::Arc;

use common::*;
use ko_conflict::{ConflictEngine, ConflictError, DetectConfig, repin};
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::{MockChat, Purpose};
use ko_policy::{Authorizer, PolicySet};
use ko_store::StoreError;
use racing::{Racer, Racing};
use serde_json::json;

async fn raced_world(config: DetectConfig) -> (World, Arc<Racing>) {
    let racing = Arc::new(Racing::default());
    let graph = Graph::new(
        racing.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".into(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    graph
        .bootstrap(
            &TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(admin_id)),
            admin,
        )
        .await
        .unwrap();
    // Every candidate contradicts.
    let model = Arc::new(MockChat::new().with_handler(|req| {
        assert_eq!(req.purpose, Purpose::ConflictCheck);
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .map(|(i, _)| json!({ "index": i, "relation": "contradicts", "explanation": "x" }))
            .collect();
        Ok(reply(json!({ "results": results })))
    }));
    let engine = ConflictEngine::new(graph.clone(), model.clone(), config);
    (
        World {
            graph,
            tenant,
            admin: admin_id,
            model,
            engine,
        },
        racing,
    )
}

/// The API's save of a capture: a new Source and a proposal marked saved, one commit.
fn save(w: &World, n: usize) -> Racer {
    let graph = w.graph.clone();
    let ctx = w.sys();
    Box::new(move || {
        Box::pin(async move {
            let source = Source {
                id: SourceId::new(),
                kind: SourceKind::Message,
                uri: None,
                content: SourceContent::Inline {
                    text: format!("an unrelated capture, number {n}"),
                    language: "en".into(),
                },
                author: None,
                captured_at: ts(),
            };
            let id = source.id;
            let mut tx = graph.tx(&ctx, &main()).await.unwrap();
            tx.add_source(Record::new(source)).unwrap();
            tx.put_node(Node {
                id: NodeId::new(),
                ty: TypeName::new("CaptureProposal"),
                props: Default::default(),
                labels: LabelSet::empty(),
                scopes: Default::default(),
            })
            .unwrap();
            tx.commit_at(Cause::Human, "save chat capture", vec![id], ts())
                .await
                .unwrap();
        })
    })
}

/// A writer that adds a claim about `subject`.
fn writer(w: &World, subject: NodeId, text: &'static str) -> Racer {
    let graph = w.graph.clone();
    let ctx = w.sys();
    Box::new(move || {
        Box::pin(async move {
            let mut tx = graph.tx(&ctx, &main()).await.unwrap();
            let source = Source {
                id: SourceId::new(),
                kind: SourceKind::Message,
                uri: None,
                content: SourceContent::Inline {
                    text: text.into(),
                    language: "en".into(),
                },
                author: None,
                captured_at: ts(),
            };
            let sid = tx.add_source(Record::new(source)).unwrap();
            tx.assert_claim(
                claim(subject, "payment terms", "net45", text),
                &[sid],
                None,
                &[],
            )
            .unwrap();
            tx.commit_at(Cause::Human, "racing claim", vec![sid], ts())
                .await
                .unwrap();
        })
    })
}

/// A subject with an old claim and two new ones that contradict it.
async fn setup(w: &World) -> Vec<ClaimId> {
    let acme = w.subject("Acme", None).await;
    w.assert(claim(acme, "payment terms", "net30", "Acme pays net 30."))
        .await;
    let a = w
        .assert(claim(acme, "payment terms", "net60", "Acme pays net 60."))
        .await;
    let b = w
        .assert(claim(acme, "payment terms", "net90", "Acme pays net 90."))
        .await;
    vec![a, b]
}

async fn outcome(w: &World) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in w.conflicts().await {
        let mut sides = Vec::new();
        for id in &c.value.claims {
            sides.push(w.claim_rec(*id).await.value.statement);
        }
        sides.sort();
        out.push(format!(
            "{:?} {sides:?} {}",
            c.value.status, c.value.summary
        ));
    }
    for q in w.questions().await {
        out.push(format!("question {}", q.value.text));
    }
    out.sort();
    out
}

fn head_moved(e: &ConflictError) -> bool {
    matches!(e, ConflictError::Store(StoreError::HeadMoved { .. }))
}

#[tokio::test]
async fn saves_before_the_detection_commit_cost_a_commit_and_no_model_call() {
    let (quiet, _) = raced_world(DetectConfig::default()).await;
    let new = setup(&quiet).await;
    let detection = quiet
        .engine
        .detect(&quiet.sys(), &main(), &new, ts())
        .await
        .unwrap();
    assert!(!detection.conflicts.is_empty());
    let expected = outcome(&quiet).await;
    let calls = quiet.model.requests().len();
    assert!(calls >= 2);

    for saves in [1usize, 6, 25] {
        let (w, racing) = raced_world(DetectConfig::default()).await;
        let new = setup(&w).await;
        for n in 0..saves {
            racing.push("detect conflicts", save(&w, n));
        }
        let detection = w
            .engine
            .detect(&w.sys(), &main(), &new, ts())
            .await
            .unwrap();
        assert_eq!(racing.waiting(), 0);
        assert_eq!(racing.attempts_of("detect conflicts"), saves + 1);
        assert_eq!(w.model.requests().len(), calls, "{saves} saves");
        assert_eq!(detection.conflicts.len(), 1, "{saves} saves");
        assert_eq!(outcome(&w).await, expected, "{saves} saves");
        // The commit of the detection is on the head, after the saves.
        let commit = detection.commit.unwrap();
        assert_eq!(commit.id, w.head().await);
    }
}

#[tokio::test]
async fn a_writer_that_changes_what_detection_read_makes_it_plan_again() {
    let (w, racing) = raced_world(DetectConfig::default()).await;
    let new = setup(&w).await;
    let subject = w.claim_rec(new[0]).await.value.subject;
    racing.push("detect conflicts", save(&w, 0));
    racing.push("detect conflicts", writer(&w, subject, "Acme pays net 45."));

    let err = w
        .engine
        .detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap_err();
    assert!(head_moved(&err), "{err:?}");
    assert!(w.conflicts().await.is_empty(), "nothing was written");
    let asked = w.model.requests().len();

    // Planned again from the new head: the new claim of the writer is a candidate too.
    let detection = w
        .engine
        .detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap();
    assert_eq!(detection.conflicts.len(), 1);
    assert!(w.model.requests().len() > asked);
    let racer_claim_in_a_request = w.model.requests().iter().skip(asked).any(|r| {
        r.messages
            .iter()
            .any(|m| m.content.contains("Acme pays net 45."))
    });
    assert!(racer_claim_in_a_request);
}

#[tokio::test]
async fn saves_that_never_stop_end_the_commit_after_its_bound() {
    let max = repin::MAX_REPINS;
    let (w, racing) = raced_world(DetectConfig::default()).await;
    let new = setup(&w).await;
    for n in 0..max + 3 {
        racing.push("detect conflicts", save(&w, n));
    }
    let err = w
        .engine
        .detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap_err();
    assert!(head_moved(&err), "{err:?}");
    assert_eq!(racing.attempts_of("detect conflicts"), max + 1);
    assert!(w.conflicts().await.is_empty(), "nothing partial");
    let calls = w.model.requests().len();

    // The three left are within the bound of the next run, which asks the model again.
    w.engine
        .detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap();
    assert_eq!(racing.waiting(), 0);
    assert_eq!(w.model.requests().len(), 2 * calls);
}

#[tokio::test]
async fn without_a_model_the_structural_checks_are_run_again_by_the_caller() {
    // The verdicts are recorded while planning and nothing is asked of a model: a lost race
    // is the caller's rerun, as before.
    let (w, racing) = raced_world(no_model()).await;
    let new = setup(&w).await;
    racing.push("detect conflicts", save(&w, 0));
    let err = w
        .engine
        .detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap_err();
    assert!(head_moved(&err), "{err:?}");
    assert!(w.conflicts().await.is_empty());
}

// ---- chat commits (spec 0176) ---------------------------------------------------------------

/// The commits of a chat exchange, with the shape `ko-chat` gives them (what each writes is in
/// `crates/conflict/AGENTS.md`): a thread and its own scope, then turns, a thread summary
/// written and rewritten. `n` picks which one, so a run of racers goes through all of them.
fn chat(w: &World, n: usize) -> Racer {
    let graph = w.graph.clone();
    let ctx = w.sys();
    let admin = w.admin;
    Box::new(move || {
        Box::pin(async move {
            let node = |ty: &str, id: NodeId, scope: ScopeId, k: usize| Node {
                id,
                ty: TypeName::new(ty),
                props: [("n".to_owned(), json!(k))].into_iter().collect(),
                labels: LabelSet::empty(),
                scopes: [scope].into(),
            };
            let mut tx = graph.tx(&ctx, &main()).await.unwrap();
            let message = match n % 3 {
                0 => {
                    let scope = ScopeId::new();
                    tx.put(
                        Record::new(Scope {
                            id: scope,
                            kind: ScopeKind::People([admin].into()),
                            name: format!("thread:{n}"),
                        })
                        .with_scope(scope),
                    )
                    .unwrap();
                    tx.put_node(node("Thread", NodeId::new(), scope, n))
                        .unwrap();
                    "create chat thread"
                }
                1 => {
                    let (scope, thread) = (ScopeId::new(), NodeId::new());
                    let turn = NodeId::new();
                    tx.put_node(node("Turn", turn, scope, n)).unwrap();
                    tx.link("turn_of", turn, thread);
                    tx.put_node(node("Thread", thread, scope, n)).unwrap();
                    "chat turn"
                }
                _ => {
                    // The same summary node each time: written the first time, rewritten after.
                    let (scope, thread) = (ScopeId::new(), NodeId::from_uuid(uuid_of(7)));
                    tx.put_node(node(
                        "ThreadSummary",
                        NodeId::from_uuid(uuid_of(8)),
                        scope,
                        n,
                    ))
                    .unwrap();
                    tx.put_node(node("Thread", thread, scope, n)).unwrap();
                    "summarise chat thread"
                }
            };
            tx.commit_at(Cause::Human, message, Vec::new(), ts())
                .await
                .unwrap();
        })
    })
}

fn uuid_of(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

#[tokio::test]
async fn chat_commits_before_the_detection_commit_cost_a_commit_and_no_model_call() {
    let (quiet, _) = raced_world(DetectConfig::default()).await;
    let new = setup(&quiet).await;
    quiet
        .engine
        .detect(&quiet.sys(), &main(), &new, ts())
        .await
        .unwrap();
    let expected = outcome(&quiet).await;
    let calls = quiet.model.requests().len();

    for racers in [1usize, 6, 25] {
        let (w, racing) = raced_world(DetectConfig::default()).await;
        let new = setup(&w).await;
        for n in 0..racers {
            racing.push("detect conflicts", chat(&w, n));
        }
        let detection = w
            .engine
            .detect(&w.sys(), &main(), &new, ts())
            .await
            .unwrap();
        assert_eq!(racing.waiting(), 0);
        assert_eq!(racing.attempts_of("detect conflicts"), racers + 1);
        assert_eq!(w.model.requests().len(), calls, "{racers} chat commits");
        assert_eq!(outcome(&w).await, expected, "{racers} chat commits");
        assert_eq!(detection.commit.unwrap().id, w.head().await);
    }
}

#[tokio::test]
async fn a_chat_commit_between_a_save_and_a_claim_still_plans_again() {
    let (w, racing) = raced_world(DetectConfig::default()).await;
    let new = setup(&w).await;
    let subject = w.claim_rec(new[0]).await.value.subject;
    racing.push("detect conflicts", chat(&w, 2));
    racing.push("detect conflicts", writer(&w, subject, "Acme pays net 45."));
    let err = w
        .engine
        .detect(&w.sys(), &main(), &new, ts())
        .await
        .unwrap_err();
    assert!(head_moved(&err), "{err:?}");
}
