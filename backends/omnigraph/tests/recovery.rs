//! A crash between a data commit and its index write loses only the `Index` row; the next open
//! rebuilds it from the commit's actor tag and its `Ledger` row.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, LabelSet, Node, NodeId, Region, TenantCtx, TenantId,
    TypeName,
};
use ko_store::{ChangeSet, Ref, Store};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use omnigraph::Session;
use omnigraph::db::Omnigraph;
use omnigraph::settings::SessionSettings;
use omnigraph_compiler::query::ast::Literal;

const DELETE_INDEX: &str = "query drop($k: String) { delete Index where key = $k }";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_index_row_is_rebuilt_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap().to_owned();
    let tenant = TenantId::new();
    let ctx = TenantCtx::new(tenant, Region::new("us-east"), Actor::System);
    let meta = |s: i64| CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{s}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + s, 0).unwrap(),
    };
    let n = Node {
        id: NodeId::new(),
        ty: TypeName::new("Doc"),
        props: Default::default(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    };
    let commit = {
        let store = OmnigraphStore::open(OmnigraphConfig::new(&root))
            .await
            .unwrap();
        store.create_graph(&ctx, meta(0)).await.unwrap();
        let mut c = ChangeSet::new();
        c.put_node(n.clone());
        store
            .commit(&ctx, &BranchName::main(), None, c, meta(1))
            .await
            .unwrap()
    };

    // Simulate the crash: remove the index row of the newest commit, behind the store's back.
    let uri = format!("{root}/{tenant}/graph.omni");
    {
        let db = Omnigraph::open(&uri).await.unwrap();
        let session = Session::from_defaults(Arc::new(db), SessionSettings::default());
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
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), commit.id);
    assert_eq!(
        store
            .get_node(&ctx, &Ref::Commit(commit.id.clone()), n.id)
            .await
            .unwrap(),
        Some(n)
    );
}
