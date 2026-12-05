#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_commits_single_winner() {
    let (store, ctx) = setup().await;
    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
    let mut tasks = Vec::new();
    for i in 0..32 {
        let (store, ctx, head) = (store.clone(), ctx.clone(), head.clone());
        tasks.push(tokio::spawn(async move {
            store
                .commit(
                    &ctx,
                    &main(),
                    Some(&head),
                    cs(|c| {
                        c.put_node(node("Doc", &[("i", json!(i))]));
                    }),
                    meta(i),
                )
                .await
        }));
    }
    let (mut ok, mut moved) = (0, 0);
    for t in tasks {
        match t.await.unwrap() {
            Ok(_) => ok += 1,
            Err(StoreError::HeadMoved { .. }) => moved += 1,
            Err(e) => panic!("unexpected {e:?}"),
        }
    }
    assert_eq!((ok, moved), (1, 31));
    assert_eq!(store.log(&ctx, &Ref::main(), 10).await.unwrap().len(), 2);
    assert_eq!(
        store
            .nodes_by_type(&ctx, &Ref::main(), &TypeName::new("Doc"))
            .await
            .unwrap()
            .len(),
        1
    );
}
