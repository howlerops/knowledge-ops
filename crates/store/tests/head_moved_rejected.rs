#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn head_moved_rejected() {
    let (store, ctx) = setup().await;
    let root = store.resolve(&ctx, &Ref::main()).await.unwrap();
    let first = put(&store, &ctx, &main(), 1, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await;
    let n = node("Doc", &[]);
    let r = store
        .commit(
            &ctx,
            &main(),
            Some(&root),
            cs(|c| {
                c.put_node(n.clone());
            }),
            meta(2),
        )
        .await;
    match r {
        Err(StoreError::HeadMoved { expected, actual }) => {
            assert_eq!(expected, root.as_str());
            assert_eq!(actual, first.id.as_str());
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), first.id);
    assert!(
        store
            .get_node(&ctx, &Ref::main(), n.id)
            .await
            .unwrap()
            .is_none()
    );
    // The correct head succeeds.
    store
        .commit(
            &ctx,
            &main(),
            Some(&first.id),
            cs(|c| {
                c.put_node(n.clone());
            }),
            meta(2),
        )
        .await
        .unwrap();
}
