#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_connectors::*;
use ko_graph::{Graph, GraphError, Vault};
use ko_kernel::*;
use ko_store::Ref;

#[tokio::test]
async fn sync_creates_documents_sources_and_edges() {
    let env = env().await;
    let mut it = item("acme/api#1", "Hello world", 10);
    it.author_email = Some("ada@example.COM".to_owned());
    let mut other = item("acme/api#2", "No author known", 20);
    other.author_email = Some("nobody@example.com".to_owned());
    other.kind = SourceKind::PullRequest;
    let c = Scripted::pages(vec![page(vec![it, other], Some("c1"), true)]);
    let report = env
        .engine
        .sync(&env.sys(), &c, &env.config(), ts(100))
        .await
        .unwrap();
    assert_eq!(report.documents_created, 2);
    assert_eq!(report.new_sources.len(), 2);
    assert!(report.done);
    assert_eq!(report.cursor.as_deref(), Some("c1"));

    let docs = env.documents().await;
    assert_eq!(docs.len(), 2);
    let sources = env.sources().await;
    assert_eq!(sources.len(), 2);
    let d1 = docs
        .iter()
        .find(|d| d.value.title == "title acme/api#1")
        .unwrap();
    assert_eq!(d1.value.connector.as_deref(), Some("github"));
    assert_eq!(
        d1.value.uri.as_deref(),
        Some("https://example.test/acme/api#1")
    );
    assert!(d1.scopes.contains(&env.boot.tenant_scope));
    assert!(d1.labels.is_empty());

    let s1 = sources
        .iter()
        .find(|s| s.value.uri.as_deref() == Some("https://example.test/acme/api#1"))
        .unwrap();
    assert_eq!(s1.value.kind, SourceKind::Issue);
    assert_eq!(s1.value.author, Some(env.boot.admin));
    assert_eq!(s1.value.captured_at, ts(10));
    assert_eq!(
        s1.value.content,
        SourceContent::Inline {
            text: "Hello world".to_owned(),
            language: "en".to_owned()
        }
    );
    assert!(s1.scopes.contains(&env.boot.tenant_scope));
    let s2 = sources.iter().find(|s| s.value.id != s1.value.id).unwrap();
    assert_eq!(s2.value.author, None);
    assert_eq!(s2.value.kind, SourceKind::PullRequest);

    // derived_from edge source -> document
    let store = env.graph.system_store(&env.sys()).unwrap();
    let edges = store
        .edges_from(
            &env.sys(),
            &Ref::main(),
            s1.value.id.into(),
            Some(DERIVED_FROM),
        )
        .await
        .unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].to, NodeId::from(d1.value.id));

    // deterministic ids: a fresh tenant computes the same ones
    let env2 = self::env().await;
    let c2 = Scripted::pages(vec![page(
        vec![item("acme/api#1", "Hello world", 10)],
        None,
        true,
    )]);
    env2.engine
        .sync(&env2.sys(), &c2, &env2.config(), ts(100))
        .await
        .unwrap();
    assert_eq!(env2.documents().await[0].value.id, d1.value.id);
    assert_eq!(env2.sources().await[0].value.id, s1.value.id);

    // commit cause
    let log = store.log(&env.sys(), &Ref::main(), 1).await.unwrap();
    assert_eq!(
        log[0].meta.cause,
        Cause::Connector {
            name: "github".to_owned()
        }
    );
    assert_eq!(log[0].meta.derived_from.len(), 2);
}

#[tokio::test]
async fn sync_chunks_long_text() {
    let env = env().await;
    let mut cfg = env.config();
    cfg.chunk_chars = 20;
    let c = Scripted::pages(vec![page(
        vec![item(
            "a#1",
            "one two three four five six seven eight nine ten",
            1,
        )],
        None,
        true,
    )]);
    let r = env.engine.sync(&env.sys(), &c, &cfg, ts(5)).await.unwrap();
    assert!(r.new_sources.len() >= 3);
    assert_eq!(env.sources().await.len(), r.new_sources.len());
    assert_eq!(env.documents().await.len(), 1);
}

#[tokio::test]
async fn sync_is_idempotent() {
    let env = env().await;
    let items = vec![item("a#1", "alpha", 1), item("a#2", "beta", 2)];
    let c = Scripted::pages(vec![
        page(items.clone(), Some("c1"), false),
        page(items, Some("c1"), true),
    ]);
    let r1 = env
        .engine
        .sync(&env.sys(), &c, &env.config(), ts(10))
        .await
        .unwrap();
    assert_eq!(r1.documents_created, 2);
    // the second page repeats the items with the same cursor: nothing is written
    assert_eq!(r1.unchanged, 2);
    assert_eq!(r1.new_sources.len(), 2);
    let commits = env.commit_count().await;

    let c2 = Scripted::pages(vec![page(
        vec![item("a#1", "alpha", 1), item("a#2", "beta", 2)],
        Some("c1"),
        true,
    )]);
    let r2 = env
        .engine
        .sync(&env.sys(), &c2, &env.config(), ts(20))
        .await
        .unwrap();
    assert_eq!(r2.unchanged, 2);
    assert_eq!(r2.documents_created + r2.documents_updated, 0);
    assert!(r2.new_sources.is_empty());
    assert_eq!(r2.shredded, 0);
    assert_eq!(
        env.commit_count().await,
        commits,
        "no commit for a no-op page"
    );
    assert_eq!(env.sources().await.len(), 2);
}

#[tokio::test]
async fn sync_updates_changed_items_and_shreds_old_chunks() {
    let env = env().await;
    let mut cfg = env.config();
    cfg.chunk_chars = 12;
    let old = "aaaa bbbb cccc dddd eeee ffff";
    let c = Scripted::pages(vec![page(vec![item("a#1", old, 1)], Some("c1"), true)]);
    let r1 = env.engine.sync(&env.sys(), &c, &cfg, ts(10)).await.unwrap();
    let old_ids = r1.new_sources.clone();
    assert!(old_ids.len() >= 3);

    let new = "aaaa bbbb cccc zzzz yyyy xxxx";
    let c = Scripted::pages(vec![page(vec![item("a#1", new, 2)], Some("c2"), true)]);
    let r2 = env.engine.sync(&env.sys(), &c, &cfg, ts(30)).await.unwrap();
    assert_eq!(r2.documents_updated, 1);
    assert_eq!(r2.documents_created, 0);
    assert!(!r2.new_sources.is_empty());
    assert!(r2.shredded > 0);
    for id in &r2.new_sources {
        assert!(!old_ids.contains(id));
    }
    let sources = env.sources().await;
    let inline: Vec<String> = sources
        .iter()
        .filter_map(|s| match &s.value.content {
            SourceContent::Inline { text, .. } => Some(text.clone()),
            SourceContent::Shredded { .. } | SourceContent::Sealed { .. } => None,
        })
        .collect();
    // sources are returned in id order, so compare the words as a set
    let words = |s: &str| {
        let mut w: Vec<String> = s.split_whitespace().map(str::to_owned).collect();
        w.sort();
        w
    };
    assert_eq!(words(&inline.join(" ")), words(new));
    let shredded: Vec<_> = sources
        .iter()
        .filter(|s| matches!(s.value.content, SourceContent::Shredded { at } if at == ts(30)))
        .collect();
    assert_eq!(shredded.len(), r2.shredded);
    assert!(shredded.iter().all(|s| old_ids.contains(&s.value.id)));
    // the unchanged leading chunk keeps its id
    assert!(old_ids.iter().any(|id| inline_has(&sources, *id)));
}

fn inline_has(sources: &[Record<Source>], id: SourceId) -> bool {
    sources
        .iter()
        .any(|s| s.value.id == id && matches!(s.value.content, SourceContent::Inline { .. }))
}

#[tokio::test]
async fn sync_deleted_item_shreds_sources() {
    let env = env().await;
    let c = Scripted::pages(vec![page(vec![item("a#1", "secret", 1)], Some("c1"), true)]);
    env.engine
        .sync(&env.sys(), &c, &env.config(), ts(10))
        .await
        .unwrap();

    let mut gone = item("a#1", "", 5);
    gone.deleted = true;
    let mut unknown = item("a#404", "", 5);
    unknown.deleted = true;
    let c = Scripted::pages(vec![page(vec![gone, unknown], Some("c2"), true)]);
    let r = env
        .engine
        .sync(&env.sys(), &c, &env.config(), ts(50))
        .await
        .unwrap();
    assert_eq!(r.shredded, 1);
    assert_eq!(r.documents_created + r.documents_updated, 0);
    assert!(r.new_sources.is_empty());
    let docs = env.documents().await;
    assert_eq!(docs.len(), 1, "tombstone document is kept, unknown ignored");
    let sources = env.sources().await;
    assert_eq!(sources.len(), 1);
    assert_eq!(
        sources[0].value.content,
        SourceContent::Shredded { at: ts(50) }
    );

    // deleting again is a no-op
    let mut gone = item("a#1", "", 6);
    gone.deleted = true;
    let c = Scripted::pages(vec![page(vec![gone], Some("c2"), true)]);
    let r = env
        .engine
        .sync(&env.sys(), &c, &env.config(), ts(60))
        .await
        .unwrap();
    assert_eq!((r.shredded, r.unchanged), (0, 1));
}

#[tokio::test]
async fn sync_restricted_items_are_labelled_and_hidden_from_uncleared_view() {
    let env = env().await;
    let mut secret = item("a#1", "private stuff", 1);
    secret.restricted = true;
    let public = item("a#2", "public stuff", 2);
    let c = Scripted::pages(vec![page(vec![secret, public], Some("c1"), true)]);
    env.engine
        .sync(&env.sys(), &c, &env.config(), ts(10))
        .await
        .unwrap();

    let label = restricted_label("github");
    assert_eq!(label.as_str(), "restricted:github");
    let docs = env.documents().await;
    let restricted_doc = docs.iter().find(|d| d.value.title == "title a#1").unwrap();
    let public_doc = docs.iter().find(|d| d.value.title == "title a#2").unwrap();
    assert!(restricted_doc.labels.contains(&label));
    assert!(public_doc.labels.is_empty());
    let sources = env.sources().await;
    assert_eq!(
        sources.iter().filter(|s| s.labels.contains(&label)).count(),
        1
    );

    // a member without clearance
    let member = Person {
        id: PersonId::new(),
        display_name: "Max".to_owned(),
        email: None,
        manager: None,
        locale: None,
    };
    let member_id = member.id;
    env.graph
        .add_person(&env.admin_ctx(), member, &["member"], &[])
        .await
        .unwrap();
    // a role cleared for the label
    let role = Role {
        id: RoleId::new(),
        name: "github-reader".to_owned(),
        clearances: LabelSet::from_labels([label.clone()]),
    };
    let mut tx = env.graph.tx(&env.sys(), &BranchName::main()).await.unwrap();
    tx.put(Record::new(role)).unwrap();
    tx.commit(Cause::Human, "role", vec![]).await.unwrap();
    let cleared = Person {
        id: PersonId::new(),
        display_name: "Cleo".to_owned(),
        email: None,
        manager: None,
        locale: None,
    };
    let cleared_id = cleared.id;
    env.graph
        .add_person(&env.admin_ctx(), cleared, &["member", "github-reader"], &[])
        .await
        .unwrap();

    let view = env
        .graph
        .view(&ctx_for(env.tenant, Actor::Person(member_id)), &Ref::main())
        .await
        .unwrap();
    assert!(
        view.node(restricted_doc.value.id.into())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        view.node(public_doc.value.id.into())
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(view.records::<Document>().await.unwrap().len(), 1);
    assert_eq!(view.records::<Source>().await.unwrap().len(), 1);

    let view = env
        .graph
        .view(
            &ctx_for(env.tenant, Actor::Person(cleared_id)),
            &Ref::main(),
        )
        .await
        .unwrap();
    assert_eq!(view.records::<Document>().await.unwrap().len(), 2);
    assert_eq!(view.records::<Source>().await.unwrap().len(), 2);
}

#[tokio::test]
async fn sync_stores_cursor_per_page_and_resumes() {
    let env = env().await;
    assert_eq!(env.engine.cursor(&env.sys(), "github").await.unwrap(), None);
    let mut cfg = env.config();
    cfg.max_pages = 2;
    let c = Scripted::pages(vec![
        page(vec![item("a#1", "one", 1)], Some("c1"), false),
        page(vec![item("a#2", "two", 2)], Some("c2"), false),
        page(vec![item("a#3", "three", 3)], Some("c3"), false),
    ]);
    let r = env.engine.sync(&env.sys(), &c, &cfg, ts(10)).await.unwrap();
    assert!(!r.done, "stopped by max_pages");
    assert_eq!(r.cursor.as_deref(), Some("c2"));
    assert_eq!(c.seen(), vec![None, Some("c1".to_owned())]);
    assert_eq!(
        env.engine.cursor(&env.sys(), "github").await.unwrap(),
        Some("c2".to_owned())
    );
    assert_eq!(
        env.commit_count().await,
        1 + 1 + 2,
        "graph, bootstrap, 2 pages"
    );

    // cursor node: internal label, deterministic
    let store = env.graph.system_store(&env.sys()).unwrap();
    let states = store
        .nodes_by_type(&env.sys(), &Ref::main(), &TypeName::new("ConnectorState"))
        .await
        .unwrap();
    assert_eq!(states.len(), 1);
    assert!(states[0].labels.contains(&Label::new("internal").unwrap()));

    // resume: the next run starts from c2
    let r = env.engine.sync(&env.sys(), &c, &cfg, ts(20)).await.unwrap();
    assert_eq!(c.seen()[2], Some("c2".to_owned()));
    assert_eq!(r.cursor.as_deref(), Some("c3"));
    assert_eq!(env.sources().await.len(), 3);

    // done page without next_cursor keeps the stored cursor
    let c = Scripted::pages(vec![page(vec![], None, true)]);
    let r = env.engine.sync(&env.sys(), &c, &cfg, ts(30)).await.unwrap();
    assert!(r.done);
    assert_eq!(r.cursor.as_deref(), Some("c3"));

    // a page without next_cursor stops the run even when not marked done
    let c = Scripted::pages(vec![
        page(vec![item("a#9", "nine", 9)], None, false),
        page(vec![item("a#10", "ten", 10)], Some("zz"), false),
    ]);
    let r = env.engine.sync(&env.sys(), &c, &cfg, ts(40)).await.unwrap();
    assert!(r.done);
    assert_eq!(c.seen().len(), 1);
}

#[tokio::test]
async fn sync_error_keeps_committed_pages() {
    let env = env().await;
    let c = Scripted::new(vec![
        Step::Page(page(vec![item("a#1", "one", 1)], Some("c1"), false)),
        Step::Fail,
    ]);
    let err = env
        .engine
        .sync(&env.sys(), &c, &env.config(), ts(10))
        .await
        .unwrap_err();
    assert!(matches!(err, ConnectorError::Http(_)));
    assert_eq!(env.sources().await.len(), 1);
    assert_eq!(
        env.engine.cursor(&env.sys(), "github").await.unwrap(),
        Some("c1".to_owned())
    );
}

#[tokio::test]
async fn sync_requires_system_ctx_and_known_scope() {
    let env = env().await;
    let c = Scripted::pages(vec![page(vec![item("a#1", "one", 1)], Some("c1"), true)]);
    let err = env
        .engine
        .sync(&env.admin_ctx(), &c, &env.config(), ts(10))
        .await
        .unwrap_err();
    assert!(matches!(err, ConnectorError::Graph(GraphError::NotSystem)));
    let err = env
        .engine
        .cursor(&env.admin_ctx(), "github")
        .await
        .unwrap_err();
    assert!(matches!(err, ConnectorError::Graph(GraphError::NotSystem)));

    let bogus = ScopeId::new();
    let err = env
        .engine
        .sync(&env.sys(), &c, &SyncConfig::new(bogus), ts(10))
        .await
        .unwrap_err();
    assert!(matches!(err, ConnectorError::UnknownScope(s) if s == bogus));
    // a node that exists but is not a scope is unknown too
    let not_scope = ScopeId::from_uuid(env.boot.admin.as_uuid());
    let err = env
        .engine
        .sync(&env.sys(), &c, &SyncConfig::new(not_scope), ts(10))
        .await
        .unwrap_err();
    assert!(matches!(err, ConnectorError::UnknownScope(_)));
    assert!(c.seen().is_empty(), "nothing was pulled");
    assert!(env.documents().await.is_empty());
}

/// Like `env()`, over a graph that seals sources in an in-memory vault.
async fn vault_env() -> Env {
    use std::sync::Arc;
    let graph = Graph::new(
        Arc::new(ko_store::MemoryStore::new()),
        Arc::new(ko_policy::Authorizer::new(
            ko_policy::PolicySet::default_policies(),
        )),
    )
    .with_vault(Vault::in_memory());
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".to_owned(),
        email: Some("ada@example.com".to_owned()),
        manager: None,
        locale: None,
    };
    let boot = graph
        .bootstrap(&ctx_for(tenant, Actor::Person(admin.id)), admin)
        .await
        .unwrap();
    let engine = SyncEngine::new(graph.clone());
    Env {
        graph,
        tenant,
        boot,
        engine,
    }
}

#[tokio::test]
async fn resync_of_unchanged_sealed_sources_writes_nothing() {
    let env = vault_env().await;
    let pages = || {
        Scripted::pages(vec![page(
            vec![item("a#1", "alpha", 1), item("a#2", "beta", 2)],
            Some("c1"),
            true,
        )])
    };
    let r1 = env
        .engine
        .sync(&env.sys(), &pages(), &env.config(), ts(10))
        .await
        .unwrap();
    assert_eq!(r1.new_sources.len(), 2);
    // the stored nodes really are sealed
    let stored = env.sources().await;
    assert!(
        stored
            .iter()
            .all(|s| matches!(s.value.content, SourceContent::Sealed { .. }))
    );
    let commits = env.commit_count().await;

    // The cursor is already at c1; reset it by syncing the same items under a new cursor.
    let again = Scripted::pages(vec![page(
        vec![item("a#1", "alpha", 1), item("a#2", "beta", 2)],
        Some("c2"),
        true,
    )]);
    let r2 = env
        .engine
        .sync(&env.sys(), &again, &env.config(), ts(20))
        .await
        .unwrap();
    assert_eq!(r2.unchanged, 2);
    assert_eq!(r2.documents_created + r2.documents_updated, 0);
    assert!(r2.new_sources.is_empty());
    assert_eq!(r2.shredded, 0);
    // only the cursor state moved: exactly one commit, and no source node was rewritten
    assert_eq!(env.commit_count().await, commits + 1);
    let store = env.graph.system_store(&env.sys()).unwrap();
    let log = store.log(&env.sys(), &Ref::main(), 1).await.unwrap();
    let head = &log[0];
    for src in &r1.new_sources {
        assert!(!head.changed_nodes.contains(&NodeId::from(*src)));
    }
}

#[tokio::test]
async fn deleted_item_is_shredded_with_a_vault() {
    let env = vault_env().await;
    let c = Scripted::pages(vec![page(vec![item("a#1", "secret", 1)], Some("c1"), true)]);
    let r1 = env
        .engine
        .sync(&env.sys(), &c, &env.config(), ts(10))
        .await
        .unwrap();
    let id = r1.new_sources[0];
    let opened = env
        .graph
        .open_source(&env.sys(), &Ref::main(), id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(opened.value.content, SourceContent::Inline { .. }));

    let mut gone = item("a#1", "", 5);
    gone.deleted = true;
    let c = Scripted::pages(vec![page(vec![gone], Some("c2"), true)]);
    let r = env
        .engine
        .sync(&env.sys(), &c, &env.config(), ts(50))
        .await
        .unwrap();
    assert_eq!(r.shredded, 1);
    let opened = env
        .graph
        .open_source(&env.sys(), &Ref::main(), id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(opened.value.content, SourceContent::Shredded { at: ts(50) });
    // The deletion is an erasure like any other: one commit per source, carrying the typed
    // marker (spec 0068), reported so the caller can settle it, and pending its purge.
    assert_eq!(r.erasures.len(), 1);
    assert_eq!(r.erasures[0].0, id);
    let records = env.graph.erasures(&env.sys()).await.unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].origin, ko_graph::ErasureOrigin::Connector);
    assert_eq!(records[0].sources, vec![id]);
    assert_eq!(records[0].commit, r.erasures[0].1);
    assert_eq!(records[0].purge, ko_graph::PurgeStatus::Pending);
    // deleting again is a no-op
    let mut gone = item("a#1", "", 6);
    gone.deleted = true;
    let c = Scripted::pages(vec![page(vec![gone], Some("c2"), true)]);
    let r = env
        .engine
        .sync(&env.sys(), &c, &env.config(), ts(60))
        .await
        .unwrap();
    assert_eq!((r.shredded, r.unchanged), (0, 1));
}
