#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn commit_and_read() {
    let (store, ctx) = setup().await;
    let root = store.resolve(&ctx, &Ref::main()).await.unwrap();
    let (a, b) = (node("Doc", &[("x", json!(1))]), node("Doc", &[]));
    let other = node("Other", &[]);
    let e1 = Edge::new("about", a.id, b.id);
    let e2 = Edge::new("supports", b.id, a.id);
    let c = store
        .commit(
            &ctx,
            &main(),
            Some(&root),
            cs(|c| {
                c.put_node(a.clone())
                    .put_node(b.clone())
                    .put_node(other.clone())
                    .put_edge(e1.clone())
                    .put_edge(e2.clone());
            }),
            meta(1),
        )
        .await
        .unwrap();
    assert_eq!(c.parents, vec![root.clone()]);
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), c.id);
    let mut want = vec![a.id, b.id, other.id];
    want.sort();
    assert_eq!(c.changed_nodes, want);
    assert_eq!(c.changed_edges.len(), 2);
    assert_eq!(store.get_commit(&ctx, &c.id).await.unwrap(), c);

    let at = Ref::main();
    assert_eq!(
        store.get_node(&ctx, &at, a.id).await.unwrap(),
        Some(a.clone())
    );
    assert_eq!(
        store.get_edge(&ctx, &at, e1.id).await.unwrap(),
        Some(e1.clone())
    );
    assert!(
        store
            .get_node(&ctx, &at, NodeId::new())
            .await
            .unwrap()
            .is_none()
    );
    let docs = store
        .nodes_by_type(&ctx, &at, &TypeName::new("Doc"))
        .await
        .unwrap();
    let mut ids: Vec<_> = docs.iter().map(|n| n.id).collect();
    let sorted = {
        let mut s = ids.clone();
        s.sort();
        s
    };
    assert_eq!(ids, sorted);
    ids.sort();
    let mut dd = vec![a.id, b.id];
    dd.sort();
    assert_eq!(ids, dd);
    let from_a = store.edges_from(&ctx, &at, a.id, None).await.unwrap();
    assert_eq!(from_a, vec![e1.clone()]);
    assert!(
        store
            .edges_from(&ctx, &at, a.id, Some("supports"))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .edges_to(&ctx, &at, a.id, Some("supports"))
            .await
            .unwrap(),
        vec![e2.clone()]
    );

    // Replace, delete edge, delete node in one commit; deleting a missing item is a no-op.
    let mut a2 = a.clone();
    a2.props.insert("x".into(), json!(2));
    let c2 = put(&store, &ctx, &main(), 2, |c| {
        c.put_node(a2.clone())
            .delete_edge(e1.id)
            .delete_edge(e2.id)
            .delete_node(b.id)
            .delete_node(NodeId::new());
    })
    .await;
    assert!(c2.changed_nodes.contains(&b.id));
    assert_eq!(store.get_node(&ctx, &at, a.id).await.unwrap(), Some(a2));
    assert!(store.get_node(&ctx, &at, b.id).await.unwrap().is_none());
    assert!(store.get_edge(&ctx, &at, e1.id).await.unwrap().is_none());
    // Unknown branch.
    assert!(matches!(
        store
            .commit(
                &ctx,
                &br("nope"),
                None,
                cs(|c| {
                    c.delete_node(a.id);
                }),
                meta(3)
            )
            .await,
        Err(StoreError::BranchNotFound(_))
    ));
}
