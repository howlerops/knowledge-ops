#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn empty_commit_rejected() {
    let (store, ctx) = setup().await;
    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
    let r = store
        .commit(&ctx, &main(), None, ChangeSet::new(), meta(1))
        .await;
    assert!(matches!(r, Err(StoreError::EmptyCommit)));
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), head);
}
