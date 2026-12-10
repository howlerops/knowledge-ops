#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn time_travel_and_commit_at() {
    let (store, ctx) = setup().await;
    let n = node("Doc", &[("v", json!(1))]);
    let c1 = put(&store, &ctx, &main(), 10, |c| {
        c.put_node(n.clone());
    })
    .await;
    let mut n2 = n.clone();
    n2.props.insert("v".into(), json!(2));
    let c2 = put(&store, &ctx, &main(), 20, |c| {
        c.put_node(n2.clone());
    })
    .await;
    let c3 = put(&store, &ctx, &main(), 30, |c| {
        c.delete_node(n.id);
    })
    .await;

    let v = |c: &Commit| Ref::Commit(c.id.clone());
    assert_eq!(
        store.get_node(&ctx, &v(&c1), n.id).await.unwrap(),
        Some(n.clone())
    );
    assert_eq!(
        store.get_node(&ctx, &v(&c2), n.id).await.unwrap(),
        Some(n2.clone())
    );
    assert!(store.get_node(&ctx, &v(&c3), n.id).await.unwrap().is_none());
    assert!(
        store
            .get_node(&ctx, &Ref::main(), n.id)
            .await
            .unwrap()
            .is_none()
    );
    // Still the same later.
    put(&store, &ctx, &main(), 40, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await;
    assert_eq!(
        store.get_node(&ctx, &v(&c1), n.id).await.unwrap(),
        Some(n.clone())
    );

    let m = main();
    // Before the root (t=0) nothing exists.
    assert_eq!(store.commit_at(&ctx, &m, ts(-1)).await.unwrap(), None);
    assert_eq!(
        store.commit_at(&ctx, &m, ts(10)).await.unwrap(),
        Some(c1.id.clone())
    );
    assert_eq!(
        store.commit_at(&ctx, &m, ts(19)).await.unwrap(),
        Some(c1.id.clone())
    );
    assert_eq!(
        store.commit_at(&ctx, &m, ts(20)).await.unwrap(),
        Some(c2.id.clone())
    );
    assert_eq!(
        store.commit_at(&ctx, &m, ts(35)).await.unwrap(),
        Some(c3.id.clone())
    );
    assert!(matches!(
        store.commit_at(&ctx, &br("zzz"), ts(0)).await,
        Err(StoreError::BranchNotFound(_))
    ));
    assert!(matches!(
        store
            .get_node(&ctx, &Ref::Commit(CommitId::new("deadbeef")), n.id)
            .await,
        Err(StoreError::CommitNotFound(_))
    ));
}
