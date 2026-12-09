#![allow(clippy::unwrap_used)]
//! Spec 0176: which commits of `ko-chat` the re-pin rule lets through. The commits here are
//! hand-built with the shape of the real ones (`ko-chat` is a higher layer; the worker's tests
//! use the real thing): what each writes is in `crates/conflict/AGENTS.md`.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::*;
use ko_conflict::DetectConfig;
use ko_conflict::repin::only_adds_unread;
use ko_kernel::*;
use ko_store::Ref;
use serde_json::json;

fn node(ty: &str, id: NodeId, props: &[(&str, serde_json::Value)], scope: ScopeId) -> Node {
    Node {
        id,
        ty: TypeName::new(ty),
        props: props
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
        labels: LabelSet::empty(),
        scopes: BTreeSet::from([scope]),
    }
}

/// `create chat thread`: a scope of the thread's people, private to itself, and the thread.
async fn create_thread(w: &World, thread: NodeId, scope: ScopeId) {
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.put(
        Record::new(Scope {
            id: scope,
            kind: ScopeKind::People(BTreeSet::from([w.admin])),
            name: format!("thread:{thread}"),
        })
        .with_scope(scope),
    )
    .unwrap();
    tx.put_node(node("Thread", thread, &[("title", json!("T"))], scope))
        .unwrap();
    tx.commit_at(Cause::Human, "create chat thread", Vec::new(), ts())
        .await
        .unwrap();
}

/// `summarise chat thread`: the summary (a new node the first time, the same id after) and the
/// thread's `summarised_through`.
async fn summarise(w: &World, thread: NodeId, scope: ScopeId, summary: NodeId, through: u32) {
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.put_node(node(
        "ThreadSummary",
        summary,
        &[("text", json!(format!("summary through {through}")))],
        scope,
    ))
    .unwrap();
    tx.put_node(node(
        "Thread",
        thread,
        &[("summarised_through", json!(through))],
        scope,
    ))
    .unwrap();
    tx.commit_at(Cause::Human, "summarise chat thread", Vec::new(), ts())
        .await
        .unwrap();
}

/// `chat turn`: a turn linked to its thread, the thread's `updated_at`.
async fn chat_turn(w: &World, thread: NodeId, scope: ScopeId) {
    let turn = NodeId::new();
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.put_node(node("Turn", turn, &[("message", json!("hi"))], scope))
        .unwrap();
    tx.link("turn_of", turn, thread);
    tx.put_node(node("Thread", thread, &[("updated_at", json!(1))], scope))
        .unwrap();
    // The topic counter of a cited subject: replaced in place each time.
    tx.put_node(node(
        "TopicStats",
        NodeId::from_uuid(uuid::Uuid::from_u128(5)),
        &[("count", json!(1))],
        scope,
    ))
    .unwrap();
    tx.commit_at(Cause::Human, "chat turn", Vec::new(), ts())
        .await
        .unwrap();
}

async fn verdict(w: &World, base: &CommitId, watched: &BTreeSet<NodeId>) -> bool {
    let store = w.store();
    let head = store.resolve(&w.sys(), &Ref::main()).await.unwrap();
    only_adds_unread(&*store, &w.sys(), base, &head, watched)
        .await
        .unwrap()
}

#[tokio::test]
async fn thread_summaries_written_and_rewritten_are_harmless() {
    let w = world(DetectConfig::default()).await;
    let (thread, scope, summary) = (NodeId::new(), ScopeId::new(), NodeId::new());
    create_thread(&w, thread, scope).await;
    let base = w.head().await;
    let acme = w.subject("Acme", None).await;
    let claim = w
        .assert(claim(acme, "terms", "net30", "Acme pays net 30."))
        .await;
    let base_after_claim = w.head().await;
    let watched = BTreeSet::from([NodeId::from(claim)]);

    for n in 1..=6 {
        summarise(&w, thread, scope, summary, n).await;
        assert!(verdict(&w, &base_after_claim, &watched).await, "{n}");
    }
    // The first write of the summary alone, before the claim: the claim is in the commits
    // between, so it is not harmless.
    assert!(!verdict(&w, &base, &watched).await);
    // Turns and a rename-like rewrite of the thread in between stay harmless.
    chat_turn(&w, thread, scope).await;
    assert!(verdict(&w, &base_after_claim, &watched).await);
}

#[tokio::test]
async fn a_new_thread_scope_that_nothing_the_job_reads_is_in_is_harmless() {
    let w = world(DetectConfig::default()).await;
    let acme = w.subject("Acme", None).await;
    let claim = w
        .assert(claim(acme, "terms", "net30", "Acme pays net 30."))
        .await;
    let base = w.head().await;
    let watched = BTreeSet::from([NodeId::from(claim)]);
    for _ in 0..3 {
        create_thread(&w, NodeId::new(), ScopeId::new()).await;
    }
    assert!(verdict(&w, &base, &watched).await);
}

#[tokio::test]
async fn a_new_scope_a_watched_node_is_in_is_not_harmless() {
    let w = world(DetectConfig::default()).await;
    // A source (the system may write a scope id that no scope node carries yet).
    let scope = ScopeId::new();
    let source = {
        let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
        let id = tx
            .add_source(
                Record::new(Source {
                    id: SourceId::new(),
                    kind: SourceKind::Message,
                    uri: None,
                    content: SourceContent::Inline {
                        text: "in a scope that does not exist yet".into(),
                        language: "en".into(),
                    },
                    author: None,
                    captured_at: ts(),
                })
                .with_scope(scope),
            )
            .unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), ts())
            .await
            .unwrap();
        id
    };
    let other = {
        let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
        let id = tx
            .add_source(Record::new(Source {
                id: SourceId::new(),
                kind: SourceKind::Message,
                uri: None,
                content: SourceContent::Inline {
                    text: "in no scope".into(),
                    language: "en".into(),
                },
                author: None,
                captured_at: ts(),
            }))
            .unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), ts())
            .await
            .unwrap();
        id
    };
    let base = w.head().await;
    create_thread(&w, NodeId::new(), scope).await;
    assert!(!verdict(&w, &base, &BTreeSet::from([NodeId::from(source)])).await);
    // The same commit is harmless to a job whose sources are not in that scope.
    assert!(verdict(&w, &base, &BTreeSet::from([NodeId::from(other)])).await);
    // A watched node that cannot be read is never harmless.
    assert!(!verdict(&w, &base, &BTreeSet::from([NodeId::new()])).await);
}

#[tokio::test]
async fn a_changed_existing_scope_is_not_harmless() {
    let w = world(DetectConfig::default()).await;
    let (thread, scope) = (NodeId::new(), ScopeId::new());
    create_thread(&w, thread, scope).await;
    let base = w.head().await;
    // `share chat thread`: the same scope with one more person.
    let other = w.add("Bo", &[]).await;
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.put(
        Record::new(Scope {
            id: scope,
            kind: ScopeKind::People(BTreeSet::from([w.admin, other])),
            name: format!("thread:{thread}"),
        })
        .with_scope(scope),
    )
    .unwrap();
    tx.put_node(node("Thread", thread, &[("viewers", json!(1))], scope))
        .unwrap();
    tx.commit_at(Cause::Human, "share chat thread", Vec::new(), ts())
        .await
        .unwrap();
    assert!(!verdict(&w, &base, &BTreeSet::new()).await);
}

#[tokio::test]
async fn only_a_new_people_scope_is_let_through() {
    let w = world(DetectConfig::default()).await;
    for (what, kind) in [
        ("tenant", ScopeKind::Tenant),
        ("team", ScopeKind::Team(TeamId::new())),
        ("private", ScopeKind::PersonPrivate(w.admin)),
        ("profile", ScopeKind::PersonProfile(w.admin)),
        ("people", ScopeKind::People(BTreeSet::from([w.admin]))),
    ] {
        let base = w.head().await;
        let id = ScopeId::new();
        let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
        tx.put(
            Record::new(Scope {
                id,
                kind,
                name: what.into(),
            })
            .with_scope(id),
        )
        .unwrap();
        tx.commit_at(Cause::Human, "scope", Vec::new(), ts())
            .await
            .unwrap();
        assert_eq!(verdict(&w, &base, &BTreeSet::new()).await, what == "people");
    }
}

#[tokio::test]
async fn a_deleted_thread_and_the_chat_types_that_are_not_on_the_list_are_not_harmless() {
    let w = world(DetectConfig::default()).await;
    let (thread, scope) = (NodeId::new(), ScopeId::new());
    create_thread(&w, thread, scope).await;
    // What the other chat commits write; none is on the list (see AGENTS.md).
    for (message, ty) in [
        ("add memory", "Memory"),
        ("chat settings", "ChatSettings"),
        ("rate chat turn", "Feedback"),
    ] {
        let base = w.head().await;
        let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
        tx.put_node(node(ty, NodeId::new(), &[("n", json!(1))], scope))
            .unwrap();
        tx.commit_at(Cause::Human, message, Vec::new(), ts())
            .await
            .unwrap();
        assert!(!verdict(&w, &base, &BTreeSet::new()).await, "{ty}");
    }
    let base = w.head().await;
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.delete_node(thread);
    tx.commit_at(Cause::Human, "delete chat thread", Vec::new(), ts())
        .await
        .unwrap();
    assert!(!verdict(&w, &base, &BTreeSet::new()).await);
}

#[tokio::test]
async fn a_domain_type_named_like_a_chat_type_or_scope_is_read() {
    // The name guard applies to every name on the list, `ThreadSummary` included.
    for name in ["ThreadSummary", "TopicStats", "Scope"] {
        let w = world(DetectConfig::default()).await;
        let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
        tx.put_node(Node {
            id: NodeId::new(),
            ty: TypeName::new("OntologyType"),
            props: BTreeMap::from([("name".to_owned(), json!(name))]),
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        })
        .unwrap();
        tx.commit_at(Cause::Human, "ontology", Vec::new(), ts())
            .await
            .unwrap();
        let (thread, scope) = (NodeId::new(), ScopeId::new());
        // Each commit alone: only the one that writes the shadowed name is read.
        let base = w.head().await;
        create_thread(&w, thread, scope).await;
        assert_eq!(verdict(&w, &base, &BTreeSet::new()).await, name != "Scope");
        let base = w.head().await;
        summarise(&w, thread, scope, NodeId::new(), 1).await;
        assert_eq!(
            verdict(&w, &base, &BTreeSet::new()).await,
            name != "ThreadSummary"
        );
        let base = w.head().await;
        chat_turn(&w, thread, scope).await;
        assert_eq!(
            verdict(&w, &base, &BTreeSet::new()).await,
            name != "TopicStats"
        );
    }
}
