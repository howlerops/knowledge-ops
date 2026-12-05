//! Many tenants under one root; the LRU evicts and reopens handles without data loss.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, LabelSet, Node, NodeId, Region, TenantCtx, TenantId,
    TypeName,
};
use ko_store::{ChangeSet, Ref, Store, StoreError};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use serde_json::json;

fn meta(secs: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{secs}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lru_evicts_and_reopens_without_loss() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap().to_owned();
    let store = OmnigraphStore::open(OmnigraphConfig {
        max_open_graphs: 3,
        ..OmnigraphConfig::new(root)
    })
    .await
    .unwrap();

    let tenants: Vec<(TenantCtx, Node)> = (0..8)
        .map(|i| {
            let ctx = TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System);
            let n = Node {
                id: NodeId::new(),
                ty: TypeName::new("Doc"),
                props: [("t".to_owned(), json!(format!("tenant-{i}")))]
                    .into_iter()
                    .collect(),
                labels: LabelSet::empty(),
                scopes: Default::default(),
            };
            (ctx, n)
        })
        .collect();

    for (ctx, n) in &tenants {
        store.create_graph(ctx, meta(0)).await.unwrap();
        let mut c = ChangeSet::new();
        c.put_node(n.clone());
        store
            .commit(ctx, &BranchName::main(), None, c, meta(1))
            .await
            .unwrap();
        assert!(store.open_handles().await <= 3);
    }
    // Every tenant's data is still there after its handle was evicted, in a different order.
    for (ctx, n) in tenants.iter().rev() {
        let got = store.get_node(ctx, &Ref::main(), n.id).await.unwrap();
        assert_eq!(got.as_ref(), Some(n));
        assert_eq!(store.log(ctx, &Ref::main(), 10).await.unwrap().len(), 2);
        assert!(store.open_handles().await <= 3);
    }
    // No tenant sees another's node, and an unknown tenant has no graph.
    let (c0, _) = &tenants[0];
    let (_, other) = &tenants[7];
    assert!(
        store
            .get_node(c0, &Ref::main(), other.id)
            .await
            .unwrap()
            .is_none()
    );
    let stranger = TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System);
    assert!(!store.graph_exists(&stranger).await.unwrap());
    assert!(matches!(
        store.resolve(&stranger, &Ref::main()).await,
        Err(StoreError::GraphNotFound)
    ));
    // Writing after eviction continues the history.
    let mut c = ChangeSet::new();
    c.put_node(other.clone());
    let commit = store
        .commit(c0, &BranchName::main(), None, c, meta(2))
        .await
        .unwrap();
    assert_eq!(store.log(c0, &Ref::main(), 10).await.unwrap().len(), 3);
    assert_eq!(commit.parents.len(), 1);
}
