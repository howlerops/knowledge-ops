#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn create_graph_and_root() {
    let store = MemoryStore::new();
    let ctx = ctx();
    let root = store.create_graph(&ctx, meta(0)).await.unwrap();
    assert!(store.graph_exists(&ctx).await.unwrap());
    assert!(root.parents.is_empty());
    assert!(root.changed_nodes.is_empty() && root.changed_edges.is_empty());
    let branches = store.branches(&ctx).await.unwrap();
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].name, main());
    assert_eq!(branches[0].head, root.id);
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), root.id);
    assert_eq!(store.get_commit(&ctx, &root.id).await.unwrap(), root);
    assert!(matches!(
        store.create_graph(&ctx, meta(1)).await,
        Err(StoreError::GraphExists)
    ));
    // Clones share state.
    assert!(store.clone().graph_exists(&ctx).await.unwrap());
}
