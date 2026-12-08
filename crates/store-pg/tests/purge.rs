//! The purge rule (spec 0118, point 3), against the rule of the persistent store and the trait.
//!
//! The rule: a stored version is rewritten when the commit that wrote it is neither `before` nor
//! a descendant of `before`, on any branch. Versions written by `before` or its descendants are
//! never touched. A read at a kept commit of a node whose newest version was written earlier
//! sees the erased form (`backends/omnigraph/src/purge.rs` replays rewritten rows, so its state
//! at a kept commit is the same).
#![allow(clippy::unwrap_used)]

mod common;

use ko_kernel::{BranchName, Edge, LabelSet, Node, NodeId, TenantId, TypeName};
use ko_store::{
    ChangeSet, Commit, MemoryStore, Purge, Ref, Replacement, Store, StoreError, VersionPurge,
};
use serde_json::json;

use common::{ctx, meta};

fn node(ty: &str, text: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: [
            ("t".to_owned(), json!(text)),
            ("keep".to_owned(), json!("kept")),
        ]
        .into_iter()
        .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn with(n: &Node, text: &str) -> Node {
    let mut m = n.clone();
    m.props.insert("t".to_owned(), json!(text));
    m
}

async fn put(
    s: &dyn Store,
    c: &ko_kernel::TenantCtx,
    branch: &str,
    i: i64,
    nodes: &[&Node],
) -> Commit {
    let mut cs = ChangeSet::new();
    for n in nodes {
        cs.put_node((*n).clone());
    }
    s.commit(c, &BranchName::new(branch).unwrap(), None, cs, meta(i))
        .await
        .unwrap()
}

fn erased() -> Replacement {
    Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect())
}

async fn texts(s: &dyn Store, c: &ko_kernel::TenantCtx, at: &Ref, ty: &str) -> String {
    let mut out = String::new();
    for n in s.nodes_by_type(c, at, &TypeName::new(ty)).await.unwrap() {
        out.push_str(&format!("{:?};", n.props));
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_rewrites_versions_written_before_the_boundary_and_only_those() {
    let Some(db) =
        common::test_db("purge_rewrites_versions_written_before_the_boundary_and_only_those").await
    else {
        return;
    };
    // Scrub is not under test here (erasure_files.rs): rows only.
    let store = db.store().await.with_auto_scrub(false);
    let c = ctx(TenantId::new());
    store.create_graph(&c, meta(0)).await.unwrap();

    let a = node("Claim", "the zebrafish is blue");
    let b = node("Claim", "marmalade only in an old commit");
    let late_text = node("Claim", "zebrafish written exactly at the boundary");
    let c1 = put(&store, &c, "main", 1, &[&a, &b]).await;
    store
        .create_branch(
            &c,
            &BranchName::new("side").unwrap(),
            &Ref::Commit(c1.id.clone()),
        )
        .await
        .unwrap();
    let c2 = put(
        &store,
        &c,
        "main",
        2,
        &[&with(&a, "now the zebrafish is red")],
    )
    .await;
    // A side branch that does not descend from the boundary keeps writing the old text.
    let c_side = put(
        &store,
        &c,
        "side",
        3,
        &[&with(&a, "zebrafish on a side branch")],
    )
    .await;
    // The boundary: the erasure rewrites `a` but, by mistake, writes text for another node.
    let a3 = with(&a, "[erased]");
    let c3 = put(&store, &c, "main", 4, &[&a3, &late_text]).await;
    let c4 = put(
        &store,
        &c,
        "main",
        5,
        &[&with(&late_text, "zebrafish in a descendant")],
    )
    .await;

    let mut purge = Purge::new(c3.id.clone());
    purge.nodes.insert(a.id, erased());
    purge.nodes.insert(b.id, erased());
    purge.nodes.insert(late_text.id, erased());
    let done = store.purge_history(&c, &purge).await.unwrap();
    // a: c1, c2, side (3 older versions, c3 is the boundary and its row already says [erased]);
    // b: c1 (1). late_text is first written at c3 and c4: both kept.
    assert_eq!(done.versions, 4, "{done:?}");
    assert_eq!(
        done.commits
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        [c1.id.clone(), c2.id.clone(), c_side.id.clone()]
            .into_iter()
            .collect()
    );
    assert!(!done.commits.contains(&c3.id) && !done.commits.contains(&c4.id));

    // Older versions: erased text, everything else stays.
    for at in [&c1.id, &c2.id, &c_side.id] {
        let n = store
            .get_node(&c, &Ref::Commit(at.clone()), a.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(n.props["t"], json!("[erased]"));
        assert_eq!(n.props["keep"], json!("kept"));
        assert_eq!(n.ty, TypeName::new("Claim"));
    }
    let side = store
        .get_node(&c, &Ref::Branch(BranchName::new("side").unwrap()), a.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(side.props["t"], json!("[erased]"));
    // The rule: versions written by the boundary and its descendants are not touched, even
    // though they hold the text.
    let at_boundary = store
        .get_node(&c, &Ref::Commit(c3.id.clone()), late_text.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        at_boundary.props["t"],
        json!("zebrafish written exactly at the boundary")
    );
    let at_c4 = store
        .get_node(&c, &Ref::Commit(c4.id.clone()), late_text.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(at_c4.props["t"], json!("zebrafish in a descendant"));
    // A node whose newest version before the boundary was rewritten reads erased at the boundary
    // and at the head (b was written by c1 only: its one stored version is the erased form).
    for at in [Ref::Commit(c3.id.clone()), Ref::main()] {
        let n = store.get_node(&c, &at, b.id).await.unwrap().unwrap();
        assert_eq!(n.props["t"], json!("[erased]"));
    }
    // Search no longer finds the old words anywhere, and still finds what was kept.
    for at in [
        Ref::Commit(c1.id.clone()),
        Ref::Commit(c2.id.clone()),
        Ref::main(),
    ] {
        assert!(
            store
                .search_text(&c, &at, "marmalade", None, 10)
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        store
            .search_text(&c, &Ref::Commit(c1.id.clone()), "zebrafish", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .search_text(&c, &Ref::Commit(c3.id.clone()), "zebrafish", None, 10)
            .await
            .unwrap()
            .len(),
        1,
        "the boundary commit's own text is searchable"
    );
    // Redacted commits are listed, idempotent, no id or order changed.
    assert_eq!(store.redacted_commits(&c).await.unwrap().len(), 3);
    let again = store.purge_history(&c, &purge).await.unwrap();
    assert_eq!((again.versions, again.commits.len()), (0, 0));
    assert_eq!(store.redacted_commits(&c).await.unwrap().len(), 3);
    let log: Vec<_> = store
        .log(&c, &Ref::main(), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|x| x.id)
        .collect();
    assert_eq!(
        log,
        vec![
            c4.id.clone(),
            c3.id.clone(),
            c2.id.clone(),
            c1.id.clone(),
            log[4].clone()
        ]
    );
    // Unknown boundary: an error, nothing rewritten.
    assert!(matches!(
        store
            .purge_history(&c, &Purge::new(ko_kernel::CommitId::new("nope")))
            .await,
        Err(StoreError::CommitNotFound(_))
    ));
    // The purge asked for a scrub: it is still due.
    assert!(store.scrub_pending(&c).await.unwrap());
    db.cleanup().await;
}

/// The flow `ko-graph` uses: the erasure commit rewrites the node, then the purge names it. For
/// that flow `MemoryStore` and `PgStore` agree on every read at every commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_after_an_erasure_commit_agrees_with_memory_store() {
    let Some(db) = common::test_db("purge_after_an_erasure_commit_agrees_with_memory_store").await
    else {
        return;
    };
    let pg = common::Settled(db.store().await);
    let mem = MemoryStore::new();
    let c = ctx(TenantId::new());
    pg.create_graph(&c, meta(0)).await.unwrap();
    mem.create_graph(&c, meta(0)).await.unwrap();

    let a = node("Claim", "the zebrafish is blue");
    let b = node("Doc", "zebrafish elsewhere");
    let plain = node("Doc", "plain");
    let e = Edge::new("about", a.id, plain.id);
    let mut commits = Vec::new();
    for s in [&pg as &dyn Store, &mem as &dyn Store] {
        let mut cs = ChangeSet::new();
        cs.put_node(a.clone())
            .put_node(b.clone())
            .put_node(plain.clone())
            .put_edge(e.clone());
        let c1 = s
            .commit(&c, &BranchName::main(), None, cs, meta(1))
            .await
            .unwrap();
        s.create_branch(
            &c,
            &BranchName::new("side").unwrap(),
            &Ref::Commit(c1.id.clone()),
        )
        .await
        .unwrap();
        let c2 = put(s, &c, "main", 2, &[&with(&a, "now the zebrafish is red")]).await;
        let c3 = put(s, &c, "side", 3, &[&with(&b, "zebrafish on a side branch")]).await;
        // The erasure commit: both nodes rewritten, so they are first-class kept state.
        let c4 = put(
            s,
            &c,
            "main",
            4,
            &[&with(&a, "[erased]"), &with(&b, "[erased]")],
        )
        .await;
        let c5 = put(s, &c, "main", 5, &[&with(&plain, "later")]).await;
        let mut purge = Purge::new(c4.id.clone());
        purge.nodes.insert(a.id, erased());
        purge.versions.push(VersionPurge {
            node: b.id,
            old: b.props.clone(),
            new: [
                ("t".to_owned(), json!("[erased]")),
                ("keep".to_owned(), json!("kept")),
            ]
            .into_iter()
            .collect(),
        });
        let done = s.purge_history(&c, &purge).await.unwrap();
        commits.push((c1, c2, c3, c4, c5, done));
    }
    let (p, m) = (&commits[0], &commits[1]);
    assert_eq!(p.0.id, m.0.id);
    assert_eq!(p.5, m.5, "same Purged from both stores");
    assert_eq!(
        pg.redacted_commits(&c).await.unwrap(),
        mem.redacted_commits(&c).await.unwrap()
    );
    let refs = [&p.0, &p.1, &p.2, &p.3, &p.4]
        .iter()
        .map(|x| Ref::Commit(x.id.clone()))
        .chain([Ref::main(), Ref::Branch(BranchName::new("side").unwrap())])
        .collect::<Vec<_>>();
    for at in &refs {
        for ty in ["Claim", "Doc"] {
            assert_eq!(
                texts(&pg, &c, at, ty).await,
                texts(&mem, &c, at, ty).await,
                "{at:?} {ty}"
            );
        }
        for n in [a.id, b.id, plain.id] {
            assert_eq!(
                pg.get_node(&c, at, n).await.unwrap(),
                mem.get_node(&c, at, n).await.unwrap()
            );
        }
        assert_eq!(
            pg.search_text(&c, at, "zebrafish red blue", None, 10)
                .await
                .unwrap(),
            mem.search_text(&c, at, "zebrafish red blue", None, 10)
                .await
                .unwrap()
        );
        assert_eq!(
            pg.edges_from(&c, at, a.id, None).await.unwrap(),
            mem.edges_from(&c, at, a.id, None).await.unwrap()
        );
    }
    db.cleanup().await;
}
