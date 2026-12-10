#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn commit_ids_deterministic_and_tenant_scoped() {
    let tenant = TenantId::new();
    let n = node("Doc", &[("k", json!({"b": 1, "a": [1, 2]}))]);
    let run = |tenant: TenantId| {
        let n = n.clone();
        async move {
            let store = MemoryStore::new();
            let ctx = ctx_for(tenant);
            let root = store.create_graph(&ctx, meta(0)).await.unwrap();
            let c = store
                .commit(
                    &ctx,
                    &main(),
                    None,
                    cs(|c| {
                        c.put_node(n);
                    }),
                    meta(1),
                )
                .await
                .unwrap();
            (root.id, c.id)
        }
    };
    let (r1, c1) = run(tenant).await;
    let (r2, c2) = run(tenant).await;
    assert_eq!((&r1, &c1), (&r2, &c2));
    assert_eq!(c1.as_str().len(), 64);
    assert!(
        c1.as_str()
            .chars()
            .all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    );
    let (r3, c3) = run(TenantId::new()).await;
    assert_ne!(r1, r3);
    assert_ne!(c1, c3);

    // Different meta or changes give different ids.
    let (store, ctx) = setup().await;
    let a = put(&store, &ctx, &main(), 1, |c| {
        c.put_node(n.clone());
    })
    .await;
    let (store2, ctx2) = (MemoryStore::new(), ctx.clone());
    store2.create_graph(&ctx2, meta(0)).await.unwrap();
    let b = put(&store2, &ctx2, &main(), 2, |c| {
        c.put_node(n.clone());
    })
    .await;
    assert_ne!(a.id, b.id);
}
