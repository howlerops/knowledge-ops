#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn dangling_edge_rejected() {
    let (store, ctx) = setup().await;
    let (a, b) = (node("Doc", &[]), node("Doc", &[]));
    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
    // Edge with a missing endpoint.
    let e = Edge::new("about", a.id, b.id);
    let r = store
        .commit(
            &ctx,
            &main(),
            None,
            cs(|c| {
                c.put_node(a.clone()).put_edge(e.clone());
            }),
            meta(1),
        )
        .await;
    match r {
        Err(StoreError::DanglingEdge { edge, missing }) => {
            assert_eq!(edge, e.id);
            assert_eq!(missing, b.id);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), head);
    assert!(
        store
            .get_node(&ctx, &Ref::main(), a.id)
            .await
            .unwrap()
            .is_none()
    );

    // Edge ok when endpoints arrive in the same change set, in any order.
    put(&store, &ctx, &main(), 2, |c| {
        c.put_edge(e.clone())
            .put_node(a.clone())
            .put_node(b.clone());
    })
    .await;
    // Deleting a node without its edge is rejected; with it, accepted.
    let r = store
        .commit(
            &ctx,
            &main(),
            None,
            cs(|c| {
                c.delete_node(b.id);
            }),
            meta(3),
        )
        .await;
    assert!(matches!(r, Err(StoreError::DanglingEdge { missing, .. }) if missing == b.id));
    assert!(
        store
            .get_node(&ctx, &Ref::main(), b.id)
            .await
            .unwrap()
            .is_some()
    );
    put(&store, &ctx, &main(), 3, |c| {
        c.delete_node(b.id).delete_edge(e.id);
    })
    .await;
    assert!(
        store
            .get_node(&ctx, &Ref::main(), b.id)
            .await
            .unwrap()
            .is_none()
    );
}
