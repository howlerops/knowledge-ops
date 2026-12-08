//! Two tenants with the same node and edge ids never see each other's rows, on every read method
//! and every write method. A third tenant without a graph sees nothing and gets `GraphNotFound`.
#![allow(clippy::unwrap_used)]

mod common;

use ko_kernel::{BranchName, CommitId, Edge, EdgeId, LabelSet, Node, NodeId, TenantId, TypeName};
use ko_store::{ChangeSet, Purge, Ref, Replacement, Store, StoreError};
use serde_json::json;
use uuid::Uuid;

use common::{ctx, meta};

fn nid(i: u128) -> NodeId {
    NodeId::from_uuid(Uuid::from_u128(0x1000 + i))
}

fn node(i: u128, ty: &str, text: &str) -> Node {
    Node {
        id: nid(i),
        ty: TypeName::new(ty),
        props: [("t".to_owned(), json!(text))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn edge(i: u128, from: u128, to: u128) -> Edge {
    Edge {
        id: EdgeId::from_uuid(Uuid::from_u128(0x9000 + i)),
        ty: TypeName::new("rel"),
        from: nid(from),
        to: nid(to),
        props: Default::default(),
    }
}

fn changes(f: impl FnOnce(&mut ChangeSet)) -> ChangeSet {
    let mut cs = ChangeSet::new();
    f(&mut cs);
    cs
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_tenants_with_the_same_ids_never_see_each_other() {
    let Some(db) = common::test_db("two_tenants_with_the_same_ids_never_see_each_other").await
    else {
        return;
    };
    let store = db.store().await;
    let (ta, tb, tc) = (TenantId::new(), TenantId::new(), TenantId::new());
    let (a, b, c) = (ctx(ta), ctx(tb), ctx(tc));
    let main = BranchName::main();

    store.create_graph(&a, meta(0)).await.unwrap();
    store.create_graph(&b, meta(0)).await.unwrap();
    // Same ids 1 and 2 and edge 1 in both; different text. A alone has node 3, edge 2, branch
    // "side" and the word "onlyalpha".
    let a1 = store
        .commit(
            &a,
            &main,
            None,
            changes(|s| {
                s.put_node(node(1, "Doc", "shared alpha onlyalpha"))
                    .put_node(node(2, "Doc", "second alpha"))
                    .put_node(node(3, "Solo", "onlyalpha solo"))
                    .put_edge(edge(1, 1, 2))
                    .put_edge(edge(2, 1, 3));
            }),
            meta(1),
        )
        .await
        .unwrap();
    let b1 = store
        .commit(
            &b,
            &main,
            None,
            changes(|s| {
                s.put_node(node(1, "Doc", "shared beta"))
                    .put_node(node(2, "Doc", "second beta"))
                    .put_edge(edge(1, 1, 2));
            }),
            meta(1),
        )
        .await
        .unwrap();
    assert_ne!(a1.id, b1.id, "commit ids are tenant scoped");
    store
        .create_branch(&a, &BranchName::new("side").unwrap(), &Ref::main())
        .await
        .unwrap();
    let a2 = store
        .commit(
            &a,
            &BranchName::new("side").unwrap(),
            None,
            changes(|s| {
                s.put_node(node(1, "Doc", "side alpha onlyalpha"));
            }),
            meta(2),
        )
        .await
        .unwrap();

    // get_node: B's node 1 is B's, node 3 does not exist for B.
    let n1 = store
        .get_node(&b, &Ref::main(), nid(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n1.props["t"], json!("shared beta"));
    assert!(
        store
            .get_node(&b, &Ref::main(), nid(3))
            .await
            .unwrap()
            .is_none()
    );
    // A commit id of another tenant names nothing.
    let foreign = Ref::Commit(a1.id.clone());
    assert!(matches!(
        store.get_node(&b, &foreign, nid(1)).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store.get_edge(&b, &foreign, edge(1, 1, 2).id).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store.resolve(&b, &foreign).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store.get_commit(&b, &a1.id).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store.log(&b, &foreign, 10).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store
            .nodes_by_type(&b, &foreign, &TypeName::new("Doc"))
            .await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store.edges_from(&b, &foreign, nid(1), None).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store.edges_to(&b, &foreign, nid(2), None).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store.search_text(&b, &foreign, "alpha", None, 10).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store.diff(&b, &Ref::main(), &foreign).await,
        Err(StoreError::CommitNotFound(_))
    ));
    assert!(matches!(
        store
            .create_branch(&b, &BranchName::new("x").unwrap(), &foreign)
            .await,
        Err(StoreError::CommitNotFound(_))
    ));
    let side = Ref::Branch(BranchName::new("side").unwrap());
    assert!(matches!(
        store.get_node(&b, &side, nid(1)).await,
        Err(StoreError::BranchNotFound(_))
    ));
    // The same id in A at its own commit is A's.
    let at_a2 = store
        .get_node(&a, &Ref::Commit(a2.id.clone()), nid(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(at_a2.props["t"], json!("side alpha onlyalpha"));

    // get_edge, edges_from, edges_to.
    assert!(
        store
            .get_edge(&b, &Ref::main(), edge(2, 1, 3).id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store
            .edges_from(&b, &Ref::main(), nid(1), None)
            .await
            .unwrap(),
        vec![edge(1, 1, 2)]
    );
    assert_eq!(
        store
            .edges_from(&a, &Ref::main(), nid(1), None)
            .await
            .unwrap()
            .len(),
        2
    );
    assert!(
        store
            .edges_to(&b, &Ref::main(), nid(3), None)
            .await
            .unwrap()
            .is_empty()
    );
    // nodes_by_type.
    assert!(
        store
            .nodes_by_type(&b, &Ref::main(), &TypeName::new("Solo"))
            .await
            .unwrap()
            .is_empty()
    );
    let docs = store
        .nodes_by_type(&b, &Ref::main(), &TypeName::new("Doc"))
        .await
        .unwrap();
    assert!(
        docs.iter()
            .all(|n| !n.props["t"].as_str().unwrap().contains("alpha"))
    );
    assert_eq!(docs.len(), 2);
    // nodes_by_prop (spec 0128): B never finds A's value or A's nodes, and a commit id of A names
    // nothing for B; A's own read finds its node.
    for (ty, text) in [
        ("Doc", "shared alpha onlyalpha"),
        ("Solo", "onlyalpha solo"),
    ] {
        assert!(
            store
                .nodes_by_prop(&b, &Ref::main(), &TypeName::new(ty), "t", &json!(text))
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert_eq!(
        store
            .nodes_by_prop(
                &a,
                &Ref::main(),
                &TypeName::new("Solo"),
                "t",
                &json!("onlyalpha solo")
            )
            .await
            .unwrap()
            .len(),
        1
    );
    let ids: Vec<_> = store
        .nodes_by_prop(
            &b,
            &Ref::main(),
            &TypeName::new("Doc"),
            "t",
            &json!("shared beta"),
        )
        .await
        .unwrap()
        .iter()
        .map(|n| n.id)
        .collect();
    assert_eq!(ids, vec![nid(1)]);
    assert!(matches!(
        store
            .nodes_by_prop(&b, &foreign, &TypeName::new("Doc"), "t", &json!("x"))
            .await,
        Err(StoreError::CommitNotFound(_))
    ));
    // search_text: B never finds A's words or A's node ids.
    assert!(
        store
            .search_text(&b, &Ref::main(), "onlyalpha", None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let hits = store
        .search_text(&b, &Ref::main(), "shared alpha beta", None, 10)
        .await
        .unwrap();
    assert!(hits.iter().all(|h| h.node == nid(1) || h.node == nid(2)));
    assert_eq!(hits[0].node, nid(1));
    assert_eq!(
        store
            .search_text(&a, &Ref::main(), "onlyalpha", None, 10)
            .await
            .unwrap()
            .len(),
        2
    );
    // Log, branches, redacted commits, node history, commit_at, diff.
    let log_b: Vec<CommitId> = store
        .log(&b, &Ref::main(), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(log_b.len(), 2);
    assert!(!log_b.contains(&a1.id));
    let names: Vec<String> = store
        .branches(&b)
        .await
        .unwrap()
        .into_iter()
        .map(|x| x.name.to_string())
        .collect();
    assert_eq!(names, ["main"]);
    assert!(store.redacted_commits(&b).await.unwrap().is_empty());
    let hist = store
        .node_history(&b, &Ref::main(), nid(1), 10)
        .await
        .unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].0, b1.id);
    assert_eq!(
        store.commit_at(&b, &main, meta(5).at).await.unwrap(),
        Some(b1.id.clone())
    );
    let d = store
        .diff(&b, &Ref::Branch(main.clone()), &Ref::Branch(main.clone()))
        .await
        .unwrap();
    assert!(d.entries.is_empty());
    let first = log_b.last().unwrap().clone();
    let d = store
        .diff(&b, &Ref::Commit(first), &Ref::main())
        .await
        .unwrap();
    assert_eq!(
        d.entries.len(),
        3,
        "B's own changes only: 2 nodes and 1 edge"
    );

    // A tenant with no graph: every method says so.
    assert!(!store.graph_exists(&c).await.unwrap());
    assert!(matches!(
        store.get_node(&c, &Ref::main(), nid(1)).await,
        Err(StoreError::GraphNotFound)
    ));
    assert!(matches!(
        store.branches(&c).await,
        Err(StoreError::GraphNotFound)
    ));
    assert!(matches!(
        store.log(&c, &Ref::main(), 5).await,
        Err(StoreError::GraphNotFound)
    ));
    assert!(matches!(
        store.get_commit(&c, &a1.id).await,
        Err(StoreError::GraphNotFound)
    ));
    assert!(matches!(
        store
            .commit(
                &c,
                &main,
                None,
                changes(|s| {
                    s.put_node(node(1, "Doc", "x"));
                }),
                meta(1)
            )
            .await,
        Err(StoreError::GraphNotFound)
    ));
    assert!(matches!(
        store.purge_history(&c, &Purge::new(a1.id.clone())).await,
        Err(StoreError::GraphNotFound)
    ));
    assert!(store.scrub(&c).await.is_err());
    assert!(
        store
            .search_text(&c, &Ref::main(), "alpha", None, 5)
            .await
            .is_err()
    );

    // Writes in B (a commit, a purge, a merge) leave A's rows alone.
    let a_before = store
        .get_node(&a, &Ref::main(), nid(1))
        .await
        .unwrap()
        .unwrap();
    store
        .commit(
            &b,
            &main,
            None,
            changes(|s| {
                s.put_node(node(1, "Doc", "erased"));
                s.delete_node(nid(2));
                s.delete_edge(edge(1, 1, 2).id);
            }),
            meta(2),
        )
        .await
        .unwrap();
    let b_head = store.resolve(&b, &Ref::main()).await.unwrap();
    let mut purge = Purge::new(b_head);
    purge.nodes.insert(
        nid(1),
        Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
    );
    purge.nodes.insert(nid(2), Replacement::Remove);
    let done = common::purge_history(&store, &b, &purge).await.unwrap();
    assert_eq!(
        done.versions, 2,
        "B's node 1 and node 2 at its first commit"
    );
    assert_eq!(
        store
            .get_node(&a, &Ref::main(), nid(1))
            .await
            .unwrap()
            .unwrap(),
        a_before
    );
    assert_eq!(
        store
            .get_node(&a, &Ref::Commit(a1.id.clone()), nid(2))
            .await
            .unwrap()
            .unwrap()
            .props["t"],
        json!("second alpha")
    );
    assert!(store.redacted_commits(&a).await.unwrap().is_empty());
    assert_eq!(
        store.redacted_commits(&b).await.unwrap(),
        vec![b1.id.clone()]
    );
    assert_eq!(
        store
            .search_text(&a, &Ref::main(), "alpha", None, 10)
            .await
            .unwrap()
            .len(),
        2,
        "A's text is still searchable after B's purge"
    );
    let m = store
        .merge(
            &b,
            &BranchName::new("nothere").unwrap(),
            &main,
            &[],
            meta(3),
        )
        .await;
    assert!(matches!(m, Err(StoreError::BranchNotFound(_))));
    // Creating a graph for B again does not touch A.
    assert!(matches!(
        store.create_graph(&b, meta(0)).await,
        Err(StoreError::GraphExists)
    ));
    db.cleanup().await;
}
