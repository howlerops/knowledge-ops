#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

#[tokio::test]
async fn diff_between_refs() {
    let (store, ctx) = setup().await;
    let (a, b, c) = (
        node("Doc", &[("v", json!(1))]),
        node("Doc", &[]),
        node("Doc", &[]),
    );
    let e = Edge::new("about", a.id, b.id);
    let c1 = put(&store, &ctx, &main(), 1, |s| {
        s.put_node(a.clone())
            .put_node(b.clone())
            .put_edge(e.clone());
    })
    .await;
    let mut a2 = a.clone();
    a2.props.insert("v".into(), json!(2));
    let c2 = put(&store, &ctx, &main(), 2, |s| {
        s.put_node(a2.clone()).put_node(c.clone()).delete_edge(e.id);
    })
    .await;
    let from = Ref::Commit(c1.id.clone());
    let to = Ref::Commit(c2.id.clone());
    let d = store.diff(&ctx, &from, &to).await.unwrap();
    assert_eq!(d.entries.len(), 3);
    let find = |item: Item| d.entries.iter().find(|x| x.item == item).unwrap();
    let ea = find(Item::Node(a.id));
    assert_eq!(ea.before, Some(ItemValue::Node(a.clone())));
    assert_eq!(ea.after, Some(ItemValue::Node(a2)));
    let ec = find(Item::Node(c.id));
    assert!(ec.before.is_none() && ec.after.is_some());
    let ee = find(Item::Edge(e.id));
    assert!(ee.before.is_some() && ee.after.is_none());
    // Sorted: nodes first by id, then edges.
    let items: Vec<Item> = d.entries.iter().map(|x| x.item).collect();
    let mut sorted = items.clone();
    sorted.sort();
    assert_eq!(items, sorted);
    // Reverse and identity diffs.
    let rev = store.diff(&ctx, &to, &from).await.unwrap();
    assert_eq!(rev.entries.len(), 3);
    assert!(
        store
            .diff(&ctx, &to, &Ref::main())
            .await
            .unwrap()
            .entries
            .is_empty()
    );
    // Against the root: everything is an addition.
    let root = Ref::Commit(store.log(&ctx, &from, 5).await.unwrap().pop().unwrap().id);
    let all = store.diff(&ctx, &root, &from).await.unwrap();
    assert_eq!(all.entries.len(), 3);
    assert!(
        all.entries
            .iter()
            .all(|x| x.before.is_none() && x.after.is_some())
    );
}
