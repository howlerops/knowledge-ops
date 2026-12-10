#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn search_text_ranking() {
    let (store, ctx) = setup().await;
    let both = node(
        "Doc",
        &[("t", json!("The Quick brown fox")), ("n", json!(5))],
    );
    let one = node("Doc", &[("t", json!("quick start guide"))]);
    let one_b = node("Note", &[("nested", json!({"x": ["QUICK thing"]}))]);
    let none = node("Doc", &[("t", json!("unrelated"))]);
    let numeric = node("Doc", &[("n", json!("quick".len()))]);
    put(&store, &ctx, &main(), 1, |c| {
        c.put_node(both.clone())
            .put_node(one.clone())
            .put_node(one_b.clone())
            .put_node(none.clone())
            .put_node(numeric.clone());
    })
    .await;
    let at = Ref::main();
    let hits = store
        .search_text(&ctx, &at, "quick FOX", None, 10)
        .await
        .unwrap();
    assert_eq!(hits[0].node, both.id);
    assert!(hits[0].score > hits[1].score);
    // The two single-token matches tie and are ordered by node id.
    let mut tied = vec![one.id, one_b.id];
    tied.sort();
    assert_eq!(
        hits.iter().skip(1).map(|h| h.node).collect::<Vec<_>>(),
        tied
    );
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().all(|h| h.score > 0.0));
    // Deterministic.
    assert_eq!(
        hits,
        store
            .search_text(&ctx, &at, "quick FOX", None, 10)
            .await
            .unwrap()
    );
    // Limit, type filter, empty query, no match.
    assert_eq!(
        store
            .search_text(&ctx, &at, "quick", None, 1)
            .await
            .unwrap()
            .len(),
        1
    );
    let only_notes = [TypeName::new("Note")];
    let h = store
        .search_text(&ctx, &at, "quick", Some(&only_notes), 10)
        .await
        .unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].node, one_b.id);
    assert!(
        store
            .search_text(&ctx, &at, "  ", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .search_text(&ctx, &at, "zebra", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    // Time travel applies to search.
    let root = Ref::Commit(store.log(&ctx, &at, 5).await.unwrap().pop().unwrap().id);
    assert!(
        store
            .search_text(&ctx, &root, "quick", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
}
