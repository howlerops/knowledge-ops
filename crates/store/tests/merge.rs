#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;
use serde_json::json;

fn merged(o: MergeOutcome) -> Commit {
    match o {
        MergeOutcome::Merged(c) => c,
        other => panic!("expected Merged, got {other:?}"),
    }
}

fn conflicts(o: MergeOutcome) -> Vec<MergeConflict> {
    match o {
        MergeOutcome::Conflicts(c) => c,
        other => panic!("expected Conflicts, got {other:?}"),
    }
}

#[tokio::test]
async fn merge_up_to_date_and_fast_forward() {
    let (store, ctx) = setup().await;
    let (feat, m) = (br("feat"), main());
    store
        .create_branch(&ctx, &feat, &Ref::main())
        .await
        .unwrap();
    // Same head.
    let out = store.merge(&ctx, &feat, &m, &[], meta(1)).await.unwrap();
    assert_eq!(out, MergeOutcome::UpToDate);

    let c1 = put(&store, &ctx, &feat, 1, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await;
    // Source (main) is an ancestor of target (feat): up to date, nothing moves.
    let out = store.merge(&ctx, &m, &feat, &[], meta(2)).await.unwrap();
    assert_eq!(out, MergeOutcome::UpToDate);
    // Target (main) is the base: fast-forward, no new commit.
    let out = store.merge(&ctx, &feat, &m, &[], meta(3)).await.unwrap();
    assert_eq!(out, MergeOutcome::FastForward(c1.id.clone()));
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), c1.id);
    assert_eq!(store.log(&ctx, &Ref::main(), 10).await.unwrap().len(), 2);
    // Again: up to date.
    assert_eq!(
        store.merge(&ctx, &feat, &m, &[], meta(4)).await.unwrap(),
        MergeOutcome::UpToDate
    );
    // Missing branches.
    assert!(matches!(
        store.merge(&ctx, &br("nope"), &m, &[], meta(5)).await,
        Err(StoreError::BranchNotFound(_))
    ));
}

#[tokio::test]
async fn merge_disjoint_changes() {
    let base = node("Doc", &[("k", json!(0))]);
    let (store, ctx) = base_with_branches(base.clone(), &["a", "b"]).await;
    let (a, b) = (br("a"), br("b"));
    let (na, nb) = (
        node("Doc", &[("from", json!("a"))]),
        node("Doc", &[("from", json!("b"))]),
    );
    let mut base2 = base.clone();
    base2.props.insert("k".into(), json!(1));
    let e = Edge::new("about", na.id, base.id);
    put(&store, &ctx, &a, 2, |c| {
        c.put_node(na.clone()).put_edge(e.clone());
    })
    .await;
    put(&store, &ctx, &b, 3, |c| {
        c.put_node(nb.clone()).put_node(base2.clone());
    })
    .await;
    // Same change on both sides (identical add) is fine too.
    let same = node("Doc", &[("same", json!(true))]);
    put(&store, &ctx, &a, 4, |c| {
        c.put_node(same.clone());
    })
    .await;
    put(&store, &ctx, &b, 5, |c| {
        c.put_node(same.clone());
    })
    .await;
    let tb = store.resolve(&ctx, &Ref::Branch(a.clone())).await.unwrap();
    let sb = store.resolve(&ctx, &Ref::Branch(b.clone())).await.unwrap();

    let c = merged(store.merge(&ctx, &b, &a, &[], meta(6)).await.unwrap());
    assert_eq!(c.parents, vec![tb, sb.clone()]);
    assert_eq!(
        store.resolve(&ctx, &Ref::Branch(a.clone())).await.unwrap(),
        c.id
    );
    let at = Ref::Branch(a);
    assert_eq!(store.get_node(&ctx, &at, na.id).await.unwrap(), Some(na));
    assert_eq!(
        store.get_node(&ctx, &at, nb.id).await.unwrap(),
        Some(nb.clone())
    );
    assert_eq!(
        store.get_node(&ctx, &at, base.id).await.unwrap(),
        Some(base2)
    );
    assert_eq!(store.get_edge(&ctx, &at, e.id).await.unwrap(), Some(e));
    assert_eq!(
        store.get_node(&ctx, &at, same.id).await.unwrap(),
        Some(same)
    );
    // Merge commit records what changed relative to the target's old head.
    assert!(c.changed_nodes.contains(&nb.id));
    assert!(c.changed_edges.is_empty());
    // Source branch untouched.
    assert_eq!(store.resolve(&ctx, &Ref::Branch(b)).await.unwrap(), sb);
    // Merging again: source is now an ancestor.
    assert_eq!(
        store
            .merge(&ctx, &br("b"), &br("a"), &[], meta(7))
            .await
            .unwrap(),
        MergeOutcome::UpToDate
    );
}

#[tokio::test]
async fn merge_fieldwise_props_and_label_sets() {
    let (hr, fin, pii, ext) = (label("hr"), label("finance"), label("pii"), label("ext"));
    let (s1, s2, s3) = (ScopeId::new(), ScopeId::new(), ScopeId::new());
    let mut base = node(
        "Doc",
        &[
            ("a", json!(1)),
            ("b", json!(2)),
            ("c", json!(3)),
            ("d", json!(4)),
            ("e", json!(5)),
        ],
    );
    base.labels = LabelSet::from_labels([hr.clone(), fin.clone()]);
    base.scopes = [s1, s2].into_iter().collect();
    let (store, ctx) = base_with_branches(base.clone(), &["ours", "theirs"]).await;
    let (ours, theirs) = (br("ours"), br("theirs"));

    let mut o = base.clone();
    o.props.insert("a".into(), json!(10)); // only ours
    o.props.remove("b"); // ours deletes
    o.props.insert("c".into(), json!(30)); // both, identical
    o.props.insert("new_o".into(), json!("o"));
    o.props.insert("both_new".into(), json!(1)); // both add, identical
    o.labels = LabelSet::from_labels([hr.clone(), fin.clone(), pii.clone()]); // +pii
    o.scopes = [s1, s2, s3].into_iter().collect(); // +s3
    put(&store, &ctx, &ours, 2, |c| {
        c.put_node(o.clone());
    })
    .await;

    let mut t = base.clone();
    t.props.insert("d".into(), json!(40)); // only theirs
    t.props.insert("c".into(), json!(30));
    t.props.insert("new_t".into(), json!("t"));
    t.props.insert("both_new".into(), json!(1));
    t.labels = LabelSet::from_labels([hr.clone(), ext.clone()]); // -finance +ext
    t.scopes = [s2].into_iter().collect(); // -s1
    put(&store, &ctx, &theirs, 3, |c| {
        c.put_node(t.clone());
    })
    .await;

    merged(
        store
            .merge(&ctx, &theirs, &ours, &[], meta(4))
            .await
            .unwrap(),
    );
    let n = store
        .get_node(&ctx, &Ref::Branch(ours), base.id)
        .await
        .unwrap()
        .unwrap();
    let want_props = [
        ("a", json!(10)),
        ("c", json!(30)),
        ("d", json!(40)),
        ("e", json!(5)),
        ("new_o", json!("o")),
        ("new_t", json!("t")),
        ("both_new", json!(1)),
    ];
    assert_eq!(
        n.props,
        want_props
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    );
    assert_eq!(n.labels, LabelSet::from_labels([hr, pii, ext]));
    assert_eq!(n.scopes, [s2, s3].into_iter().collect());
}

#[tokio::test]
async fn merge_conflict_reports_fields_and_writes_nothing() {
    let base = node("Doc", &[("x", json!(0)), ("y", json!(0)), ("z", json!(0))]);
    let (store, ctx) = base_with_branches(base.clone(), &["ours", "theirs"]).await;
    let (ours, theirs) = (br("ours"), br("theirs"));
    let (mut o, mut t) = (base.clone(), base.clone());
    o.props.insert("x".into(), json!("o"));
    o.props.insert("y".into(), json!("o"));
    o.props.insert("z".into(), json!("same"));
    t.props.insert("x".into(), json!("t"));
    t.props.remove("y"); // changed vs removed: conflict
    t.props.insert("z".into(), json!("same"));
    // A whole-item type conflict on another node.
    let tnode = node("Doc", &[]);
    let mut tn_o = tnode.clone();
    tn_o.ty = TypeName::new("A");
    let mut tn_t = tnode.clone();
    tn_t.ty = TypeName::new("B");
    // And an edge changed differently on both sides.
    let (p, q) = (node("Doc", &[]), node("Doc", &[]));
    let e = Edge::new("about", p.id, q.id);
    put(&store, &ctx, &main(), 2, |c| {
        c.put_node(tnode.clone())
            .put_node(p.clone())
            .put_node(q.clone())
            .put_edge(e.clone());
    })
    .await;
    // Re-branch so that both branches contain these (fast-forward both).
    store.delete_branch(&ctx, &ours).await.unwrap();
    store.delete_branch(&ctx, &theirs).await.unwrap();
    for n in [&ours, &theirs] {
        store.create_branch(&ctx, n, &Ref::main()).await.unwrap();
    }
    let (mut e_o, mut e_t) = (e.clone(), e.clone());
    e_o.props.insert("w".into(), json!(1));
    e_t.props.insert("w".into(), json!(2));
    put(&store, &ctx, &ours, 3, |c| {
        c.put_node(o.clone())
            .put_node(tn_o.clone())
            .put_edge(e_o.clone());
    })
    .await;
    put(&store, &ctx, &theirs, 4, |c| {
        c.put_node(t.clone())
            .put_node(tn_t.clone())
            .put_edge(e_t.clone());
    })
    .await;

    let before_o = store
        .resolve(&ctx, &Ref::Branch(ours.clone()))
        .await
        .unwrap();
    let before_t = store
        .resolve(&ctx, &Ref::Branch(theirs.clone()))
        .await
        .unwrap();
    let cs_ = conflicts(
        store
            .merge(&ctx, &theirs, &ours, &[], meta(5))
            .await
            .unwrap(),
    );
    assert_eq!(cs_.len(), 3);
    // Sorted by item (nodes first, then edges).
    let items: Vec<Item> = cs_.iter().map(|c| c.item).collect();
    let mut sorted = items.clone();
    sorted.sort();
    assert_eq!(items, sorted);
    assert_eq!(items[2], Item::Edge(e.id));
    let field = cs_.iter().find(|c| c.item == Item::Node(base.id)).unwrap();
    assert_eq!(field.fields, vec!["x".to_owned(), "y".to_owned()]);
    assert_eq!(field.base, Some(ItemValue::Node(base)));
    assert_eq!(field.ours, Some(ItemValue::Node(o)));
    assert_eq!(field.theirs, Some(ItemValue::Node(t)));
    let ty = cs_.iter().find(|c| c.item == Item::Node(tnode.id)).unwrap();
    assert!(ty.fields.is_empty());
    let ed = cs_.iter().find(|c| c.item == Item::Edge(e.id)).unwrap();
    assert!(ed.fields.is_empty());
    assert_eq!(ed.ours, Some(ItemValue::Edge(e_o)));
    // Nothing written.
    assert_eq!(
        store
            .resolve(&ctx, &Ref::Branch(ours.clone()))
            .await
            .unwrap(),
        before_o
    );
    assert_eq!(
        store.resolve(&ctx, &Ref::Branch(theirs)).await.unwrap(),
        before_t
    );
    assert!(
        store
            .diff(&ctx, &Ref::Branch(ours), &Ref::Commit(before_o))
            .await
            .unwrap()
            .entries
            .is_empty()
    );
}

#[tokio::test]
async fn merge_with_resolutions() {
    let base = node("Doc", &[("x", json!(0)), ("y", json!(0))]);
    let other = node("Doc", &[("v", json!(0))]);
    let p = node("Doc", &[]);
    let e = Edge::new("about", base.id, p.id);
    let (store, ctx) = setup().await;
    put(&store, &ctx, &main(), 1, |c| {
        c.put_node(base.clone())
            .put_node(other.clone())
            .put_node(p.clone())
            .put_edge(e.clone());
    })
    .await;
    let (ours, theirs) = (br("ours"), br("theirs"));
    for n in [&ours, &theirs] {
        store.create_branch(&ctx, n, &Ref::main()).await.unwrap();
    }
    let (mut bo, mut bt) = (base.clone(), base.clone());
    bo.props.insert("x".into(), json!("o"));
    bt.props.insert("x".into(), json!("t"));
    let (mut oo, mut ot) = (other.clone(), other.clone());
    oo.props.insert("v".into(), json!("o"));
    ot.props.insert("v".into(), json!("t"));
    let (mut eo, mut et) = (e.clone(), e.clone());
    eo.props.insert("w".into(), json!(1));
    et.props.insert("w".into(), json!(2));
    put(&store, &ctx, &ours, 2, |c| {
        c.put_node(bo.clone())
            .put_node(oo.clone())
            .put_edge(eo.clone());
    })
    .await;
    put(&store, &ctx, &theirs, 3, |c| {
        c.put_node(bt.clone())
            .put_node(ot.clone())
            .put_edge(et.clone());
    })
    .await;

    let custom = {
        let mut n = other.clone();
        n.props.insert("v".into(), json!("custom"));
        n
    };
    let unrelated = MergeResolution {
        item: Item::Node(NodeId::new()),
        choice: Choice::Theirs,
    };
    let resolutions = [
        MergeResolution {
            item: Item::Node(base.id),
            choice: Choice::Theirs,
        },
        MergeResolution {
            item: Item::Node(other.id),
            choice: Choice::Custom(Some(ItemValue::Node(custom.clone()))),
        },
        MergeResolution {
            item: Item::Edge(e.id),
            choice: Choice::Ours,
        },
        unrelated,
    ];
    // Partial resolutions still report the remaining conflicts.
    let partial = conflicts(
        store
            .merge(&ctx, &theirs, &ours, &resolutions[..1], meta(4))
            .await
            .unwrap(),
    );
    assert_eq!(partial.len(), 2);

    let c = merged(
        store
            .merge(&ctx, &theirs, &ours, &resolutions, meta(5))
            .await
            .unwrap(),
    );
    assert_eq!(c.parents.len(), 2);
    let at = Ref::Branch(ours.clone());
    assert_eq!(store.get_node(&ctx, &at, base.id).await.unwrap(), Some(bt));
    assert_eq!(
        store.get_node(&ctx, &at, other.id).await.unwrap(),
        Some(custom)
    );
    assert_eq!(store.get_edge(&ctx, &at, e.id).await.unwrap(), Some(eo));

    // Custom(None) deletes: redo with a second pair of branches.
    let (o2, t2) = (br("o2"), br("t2"));
    let base_c = store
        .resolve(&ctx, &Ref::Branch(theirs.clone()))
        .await
        .unwrap();
    for n in [&o2, &t2] {
        store
            .create_branch(&ctx, n, &Ref::Commit(base_c.clone()))
            .await
            .unwrap();
    }
    let mut x1 = oo.clone();
    x1.props.insert("v".into(), json!(1));
    let mut x2 = oo.clone();
    x2.props.insert("v".into(), json!(2));
    put(&store, &ctx, &o2, 6, |c| {
        c.put_node(x1.clone());
    })
    .await;
    put(&store, &ctx, &t2, 7, |c| {
        c.put_node(x2.clone());
    })
    .await;
    let res = [MergeResolution {
        item: Item::Node(other.id),
        choice: Choice::Custom(None),
    }];
    merged(store.merge(&ctx, &t2, &o2, &res, meta(8)).await.unwrap());
    assert!(
        store
            .get_node(&ctx, &Ref::Branch(o2), other.id)
            .await
            .unwrap()
            .is_none()
    );

    // A custom value of the wrong kind or id is rejected and writes nothing.
    let (o3, t3) = (br("o3"), br("t3"));
    for n in [&o3, &t3] {
        store
            .create_branch(&ctx, n, &Ref::Commit(base_c.clone()))
            .await
            .unwrap();
    }
    put(&store, &ctx, &o3, 9, |c| {
        c.put_node(x1.clone());
    })
    .await;
    put(&store, &ctx, &t3, 10, |c| {
        c.put_node(x2.clone());
    })
    .await;
    let head = store.resolve(&ctx, &Ref::Branch(o3.clone())).await.unwrap();
    let bad = [MergeResolution {
        item: Item::Node(other.id),
        choice: Choice::Custom(Some(ItemValue::Edge(e.clone()))),
    }];
    assert!(matches!(
        store.merge(&ctx, &t3, &o3, &bad, meta(11)).await,
        Err(StoreError::Backend(_))
    ));
    assert_eq!(store.resolve(&ctx, &Ref::Branch(o3)).await.unwrap(), head);
}

#[tokio::test]
async fn merge_delete_vs_modify_conflict() {
    let (n1, n2, n3) = (
        node("Doc", &[("v", json!(0))]),
        node("Doc", &[("v", json!(0))]),
        node("Doc", &[("v", json!(0))]),
    );
    let (store, ctx) = setup().await;
    put(&store, &ctx, &main(), 1, |c| {
        c.put_node(n1.clone())
            .put_node(n2.clone())
            .put_node(n3.clone());
    })
    .await;
    let (ours, theirs) = (br("ours"), br("theirs"));
    for n in [&ours, &theirs] {
        store.create_branch(&ctx, n, &Ref::main()).await.unwrap();
    }
    let mut m1 = n1.clone();
    m1.props.insert("v".into(), json!(1));
    let mut m2 = n2.clone();
    m2.props.insert("v".into(), json!(1));
    // n1: ours deletes, theirs modifies. n2: ours modifies, theirs deletes. n3: both delete.
    put(&store, &ctx, &ours, 2, |c| {
        c.delete_node(n1.id).put_node(m2.clone()).delete_node(n3.id);
    })
    .await;
    put(&store, &ctx, &theirs, 3, |c| {
        c.put_node(m1.clone()).delete_node(n2.id).delete_node(n3.id);
    })
    .await;

    let cs_ = conflicts(
        store
            .merge(&ctx, &theirs, &ours, &[], meta(4))
            .await
            .unwrap(),
    );
    assert_eq!(cs_.len(), 2);
    let c1 = cs_.iter().find(|c| c.item == Item::Node(n1.id)).unwrap();
    assert!(
        c1.ours.is_none() && c1.theirs == Some(ItemValue::Node(m1.clone())) && c1.base.is_some()
    );
    assert!(c1.fields.is_empty());
    let c2 = cs_.iter().find(|c| c.item == Item::Node(n2.id)).unwrap();
    assert!(c2.theirs.is_none() && c2.ours == Some(ItemValue::Node(m2.clone())));
    assert!(c2.fields.is_empty());

    // Resolve n1 by keeping the modification, n2 by deleting.
    let res = [
        MergeResolution {
            item: Item::Node(n1.id),
            choice: Choice::Theirs,
        },
        MergeResolution {
            item: Item::Node(n2.id),
            choice: Choice::Theirs,
        },
    ];
    merged(
        store
            .merge(&ctx, &theirs, &ours, &res, meta(5))
            .await
            .unwrap(),
    );
    let at = Ref::Branch(ours);
    assert_eq!(store.get_node(&ctx, &at, n1.id).await.unwrap(), Some(m1));
    assert!(store.get_node(&ctx, &at, n2.id).await.unwrap().is_none());
    assert!(store.get_node(&ctx, &at, n3.id).await.unwrap().is_none());
}

#[tokio::test]
async fn merge_rejects_dangling_edge_and_writes_nothing() {
    let (a, b) = (node("Doc", &[]), node("Doc", &[]));
    let (store, ctx) = setup().await;
    put(&store, &ctx, &main(), 1, |c| {
        c.put_node(a.clone()).put_node(b.clone());
    })
    .await;
    let (ours, theirs) = (br("ours"), br("theirs"));
    for n in [&ours, &theirs] {
        store.create_branch(&ctx, n, &Ref::main()).await.unwrap();
    }
    // Ours deletes b; theirs adds an edge to b. Each is valid alone, the merge is not.
    put(&store, &ctx, &ours, 2, |c| {
        c.delete_node(b.id);
    })
    .await;
    put(&store, &ctx, &theirs, 3, |c| {
        c.put_edge(Edge::new("about", a.id, b.id));
    })
    .await;
    let head = store
        .resolve(&ctx, &Ref::Branch(ours.clone()))
        .await
        .unwrap();
    let r = store.merge(&ctx, &theirs, &ours, &[], meta(4)).await;
    assert!(matches!(r, Err(StoreError::DanglingEdge { missing, .. }) if missing == b.id));
    assert_eq!(store.resolve(&ctx, &Ref::Branch(ours)).await.unwrap(), head);
}

#[tokio::test]
async fn merge_base_is_nearest_common_ancestor() {
    // After a first merge, a later merge must use the merge commit as the base so
    // already-merged changes do not conflict again.
    let base = node("Doc", &[("x", json!(0))]);
    let (store, ctx) = base_with_branches(base.clone(), &["a", "b"]).await;
    let (a, b) = (br("a"), br("b"));
    let mut v1 = base.clone();
    v1.props.insert("x".into(), json!(1));
    put(&store, &ctx, &a, 2, |c| {
        c.put_node(v1.clone());
    })
    .await;
    put(&store, &ctx, &b, 3, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await;
    merged(store.merge(&ctx, &a, &b, &[], meta(4)).await.unwrap());
    let mut v2 = base.clone();
    v2.props.insert("x".into(), json!(2));
    put(&store, &ctx, &b, 5, |c| {
        c.put_node(v2.clone());
    })
    .await;
    put(&store, &ctx, &a, 6, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await;
    merged(store.merge(&ctx, &b, &a, &[], meta(7)).await.unwrap());
    let n = store
        .get_node(&ctx, &Ref::Branch(a), base.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n.props["x"], json!(2));
}
