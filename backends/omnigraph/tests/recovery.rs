//! What a crash between engine commits leaves, and how the next open puts it right.
//!
//! Before spec 0117 every commit was two engine commits (data and ledger row, then the index row
//! on `ko/index`), so a crash between them lost the head's index row and the next open rebuilt it
//! from the commit's actor tag and its `Ledger` row. On `main` there is now one engine commit:
//! the commit's own index row is written by the *next* commit on `main` (which writes its
//! parent's), so the head of `main` has no index row at all by design and a reader takes the
//! record from the head's `Ledger` row. The rebuild survives on branches, which keep the two
//! engine commits.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, LabelSet, Node, NodeId, Region, TenantCtx, TenantId,
    TypeName,
};
use ko_store::{ChangeSet, Commit, Ref, Store};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use omnigraph::Session;
use omnigraph::db::{Omnigraph, ReadTarget};
use omnigraph::settings::SessionSettings;
use omnigraph_compiler::query::ast::Literal;

const DELETE_INDEX: &str = "query drop($k: String) { delete Index where key = $k }";
const ONE_INDEX: &str =
    "query one($k: String) { match { $i: Index { key: $k } } return { $i.key } }";

fn meta(s: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{s}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + s, 0).unwrap(),
    }
}

fn node() -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Doc"),
        props: Default::default(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn put(n: &Node) -> ChangeSet {
    let mut c = ChangeSet::new();
    c.put_node(n.clone());
    c
}

async fn raw(root: &str, tenant: TenantId) -> Session {
    let uri = format!("{root}/{tenant}/graph.omni");
    let db = Omnigraph::open(&uri).await.unwrap();
    Session::from_defaults(Arc::new(db), SessionSettings::default())
}

/// Whether the `Index` table of the engine branch `branch` has a row for `commit`.
async fn has_row(session: &Session, branch: &str, commit: &Commit) -> bool {
    let params = [("k".to_owned(), Literal::String(commit.id.to_string()))]
        .into_iter()
        .collect();
    let r = session
        .query(
            ReadTarget::Branch(branch.to_owned()),
            ONE_INDEX,
            "one",
            &params,
        )
        .await
        .unwrap();
    let v = r.to_rust_json().unwrap();
    let rows = v
        .as_array()
        .cloned()
        .or_else(|| v.get("rows").and_then(|r| r.as_array().cloned()))
        .unwrap();
    !rows.is_empty()
}

/// The invariant that replaces the crash window on `main`: the head's index row is on no branch
/// of the bucket, and nothing is wrong. A fresh store reads the head, its commit and its log
/// from the `Ledger` row, and the next commit writes the row (with its own commit).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_index_row_is_rebuilt_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap().to_owned();
    let tenant = TenantId::new();
    let ctx = TenantCtx::new(tenant, Region::new("us-east"), Actor::System);
    let (n1, n2) = (node(), node());
    let main = BranchName::main();
    let (first, second) = {
        let store = OmnigraphStore::open(OmnigraphConfig::new(&root))
            .await
            .unwrap();
        store.create_graph(&ctx, meta(0)).await.unwrap();
        let first = store
            .commit(&ctx, &main, None, put(&n1), meta(1))
            .await
            .unwrap();
        let second = store
            .commit(&ctx, &main, None, put(&n2), meta(2))
            .await
            .unwrap();
        (first, second)
    };

    // On disk: the head's row is nowhere, its parent's is in `main`'s own `Index` table (written
    // by the head's engine commit) and not on `ko/index`.
    {
        let s = raw(&root, tenant).await;
        assert!(!has_row(&s, "main", &second).await);
        assert!(!has_row(&s, "ko/index", &second).await);
        assert!(has_row(&s, "main", &first).await);
        assert!(!has_row(&s, "ko/index", &first).await);
    }

    // A restart reads everything, the head included.
    let store = OmnigraphStore::open(OmnigraphConfig::new(&root))
        .await
        .unwrap();
    assert_eq!(store.get_commit(&ctx, &second.id).await.unwrap(), second);
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), second.id);
    assert_eq!(
        store
            .get_node(&ctx, &Ref::Commit(second.id.clone()), n2.id)
            .await
            .unwrap(),
        Some(n2.clone())
    );
    let log = store.log(&ctx, &Ref::main(), 10).await.unwrap();
    assert_eq!(log.len(), 3);
    assert_eq!(log[0], second);

    // The next commit writes the head's row, with its own data.
    let third = store
        .commit(&ctx, &main, None, put(&node()), meta(3))
        .await
        .unwrap();
    drop(store);
    let s = raw(&root, tenant).await;
    assert!(has_row(&s, "main", &second).await);
    assert!(!has_row(&s, "main", &third).await);
}

/// The crash window that remains: a commit on a branch is still two engine commits, and the
/// index row of its head can be lost. The next open rebuilds it from the `Ledger` row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_branch_index_row_is_rebuilt_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap().to_owned();
    let tenant = TenantId::new();
    let ctx = TenantCtx::new(tenant, Region::new("us-east"), Actor::System);
    let n = node();
    let topic = BranchName::new("topic").unwrap();
    let commit = {
        let store = OmnigraphStore::open(OmnigraphConfig::new(&root))
            .await
            .unwrap();
        store.create_graph(&ctx, meta(0)).await.unwrap();
        store
            .create_branch(&ctx, &topic, &Ref::main())
            .await
            .unwrap();
        store
            .commit(&ctx, &topic, None, put(&n), meta(1))
            .await
            .unwrap()
    };

    // Simulate the crash: remove the index row of the branch head, behind the store's back.
    {
        let session = raw(&root, tenant).await;
        assert!(has_row(&session, "ko/index", &commit).await);
        let params = [("k".to_owned(), Literal::String(commit.id.to_string()))]
            .into_iter()
            .collect();
        let dropped = session
            .mutate_as("ko/index", DELETE_INDEX, "drop", &params, Some("test"))
            .await
            .unwrap();
        assert_eq!(dropped.affected_nodes, 1, "the index row must have existed");
    }

    let store = OmnigraphStore::open(OmnigraphConfig::new(&root))
        .await
        .unwrap();
    assert_eq!(store.get_commit(&ctx, &commit.id).await.unwrap(), commit);
    assert_eq!(
        store.resolve(&ctx, &Ref::Branch(topic)).await.unwrap(),
        commit.id
    );
    assert_eq!(
        store
            .get_node(&ctx, &Ref::Commit(commit.id.clone()), n.id)
            .await
            .unwrap(),
        Some(n)
    );
    drop(store);
    let session = raw(&root, tenant).await;
    assert!(
        has_row(&session, "ko/index", &commit).await,
        "the open must have written the row back"
    );
}
