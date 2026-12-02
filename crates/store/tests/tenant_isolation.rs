#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn tenant_isolation() {
    let store = MemoryStore::new();
    let (a, b) = (ctx(), ctx());
    assert!(!store.graph_exists(&a).await.unwrap());
    // No graph yet.
    assert!(matches!(
        store.branches(&a).await,
        Err(StoreError::GraphNotFound)
    ));
    assert!(matches!(
        store.get_node(&a, &Ref::main(), NodeId::new()).await,
        Err(StoreError::GraphNotFound)
    ));
    let ra = store.create_graph(&a, meta(0)).await.unwrap();
    // B still has no graph.
    assert!(matches!(
        store.resolve(&b, &Ref::main()).await,
        Err(StoreError::GraphNotFound)
    ));
    let rb = store.create_graph(&b, meta(0)).await.unwrap();
    assert_ne!(ra.id, rb.id);

    // Same node and edge ids under both tenants.
    let mut n1 = node("Doc", &[("t", json!("alpha secret"))]);
    let n2 = node("Doc", &[]);
    let mut e = Edge::new("about", n1.id, n2.id);
    let (ca, cb);
    {
        ca = put(&store, &a, &main(), 1, |c| {
            c.put_node(n1.clone())
                .put_node(n2.clone())
                .put_edge(e.clone());
        })
        .await;
    }
    // Tenant B has only a differently-valued n1.
    n1.props.insert("t".into(), json!("beta"));
    e.props.insert("k".into(), json!(1));
    {
        cb = put(&store, &b, &main(), 1, |c| {
            c.put_node(n1.clone());
        })
        .await;
    }
    let at = Ref::main();
    assert_eq!(
        store.get_node(&b, &at, n1.id).await.unwrap().unwrap().props["t"],
        json!("beta")
    );
    assert!(store.get_node(&b, &at, n2.id).await.unwrap().is_none());
    assert!(store.get_edge(&b, &at, e.id).await.unwrap().is_none());
    assert!(store.get_edge(&a, &at, e.id).await.unwrap().is_some());
    assert_eq!(
        store
            .nodes_by_type(&b, &at, &TypeName::new("Doc"))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        store
            .edges_from(&b, &at, n1.id, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .edges_to(&b, &at, n2.id, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .search_text(&b, &at, "alpha", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .search_text(&a, &at, "alpha", None, 10)
            .await
            .unwrap()
            .len(),
        1
    );
    // Commit ids and history do not cross tenants.
    assert!(matches!(
        store.get_commit(&b, &ca.id).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store.resolve(&b, &Ref::Commit(ca.id.clone())).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store.diff(&b, &Ref::Commit(ca.id.clone()), &at).await,
        Err(StoreError::CommitNotFound(_))
    ));
    let log_b = store.log(&b, &at, 100).await.unwrap();
    assert_eq!(log_b.len(), 2);
    assert!(log_b.iter().all(|c| c.id != ca.id && c.id != ra.id));
    assert_eq!(log_b[0].id, cb.id);
    // Branches are per tenant.
    store
        .create_branch(&a, &br("only-a"), &Ref::main())
        .await
        .unwrap();
    assert_eq!(store.branches(&b).await.unwrap().len(), 1);
    assert!(matches!(
        store.delete_branch(&b, &br("only-a")).await,
        Err(StoreError::BranchNotFound(_))
    ));
}
