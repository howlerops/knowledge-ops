#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn branch_lifecycle() {
    let (store, ctx) = setup().await;
    let c1 = put(&store, &ctx, &main(), 1, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await;
    let feat = br("feat/x");
    let info = store
        .create_branch(&ctx, &feat, &Ref::main())
        .await
        .unwrap();
    assert_eq!(info.head, c1.id);
    assert!(matches!(
        store.create_branch(&ctx, &feat, &Ref::main()).await,
        Err(StoreError::BranchExists(_))
    ));
    // Branch from a commit (the root), and from another branch.
    let root = store
        .log(&ctx, &Ref::main(), 10)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let old = store
        .create_branch(&ctx, &br("old"), &Ref::Commit(root.id.clone()))
        .await
        .unwrap();
    assert_eq!(old.head, root.id);
    assert!(matches!(
        store
            .create_branch(&ctx, &br("bad"), &Ref::Branch(br("missing")))
            .await,
        Err(StoreError::BranchNotFound(_))
    ));
    let c2 = put(&store, &ctx, &feat, 2, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await;
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), c1.id);
    let names: Vec<_> = store
        .branches(&ctx)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.name.to_string())
        .collect();
    assert_eq!(names, vec!["feat/x", "main", "old"]);

    // Log is newest first, first-parent, and respects the limit.
    let log: Vec<_> = store
        .log(&ctx, &Ref::Branch(feat.clone()), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(log, vec![c2.id.clone(), c1.id.clone(), root.id.clone()]);
    assert_eq!(
        store
            .log(&ctx, &Ref::Branch(feat.clone()), 2)
            .await
            .unwrap()
            .len(),
        2
    );
    assert!(store.log(&ctx, &Ref::main(), 0).await.unwrap().is_empty());

    assert!(matches!(
        store.delete_branch(&ctx, &main()).await,
        Err(StoreError::ProtectedBranch(_))
    ));
    store.delete_branch(&ctx, &feat).await.unwrap();
    assert!(matches!(
        store.delete_branch(&ctx, &feat).await,
        Err(StoreError::BranchNotFound(_))
    ));
    assert!(matches!(
        store.resolve(&ctx, &Ref::Branch(feat)).await,
        Err(StoreError::BranchNotFound(_))
    ));
    // The commit survives branch deletion.
    assert_eq!(store.get_commit(&ctx, &c2.id).await.unwrap().id, c2.id);
}
