//! What the in-memory backend cannot do: survive a restart.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, Edge, LabelSet, Node, NodeId, Region, TenantCtx,
    TenantId, TypeName,
};
use ko_store::{ChangeSet, MemoryStore, MergeOutcome, Ref, Store};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use serde_json::json;

fn meta(secs: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{secs}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap(),
    }
}

fn node(v: i64) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Doc"),
        props: [("v".to_owned(), json!(v))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn cs(f: impl FnOnce(&mut ChangeSet)) -> ChangeSet {
    let mut c = ChangeSet::new();
    f(&mut c);
    c
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap().to_owned();
    let ctx = TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System);
    let (a, b, c) = (node(1), node(2), node(3));
    let e = Edge::new("about", a.id, b.id);
    let feat = BranchName::new("feat/x").unwrap();

    let (root_commit, c1, c2, merged, dead_head) = {
        let store = OmnigraphStore::open(OmnigraphConfig::new(&root))
            .await
            .unwrap();
        let root_commit = store.create_graph(&ctx, meta(0)).await.unwrap();
        let c1 = store
            .commit(
                &ctx,
                &BranchName::main(),
                None,
                cs(|s| {
                    s.put_node(a.clone())
                        .put_node(b.clone())
                        .put_edge(e.clone());
                }),
                meta(1),
            )
            .await
            .unwrap();
        store
            .create_branch(&ctx, &feat, &Ref::main())
            .await
            .unwrap();
        let c2 = store
            .commit(
                &ctx,
                &feat,
                None,
                cs(|s| {
                    s.put_node(c.clone());
                }),
                meta(2),
            )
            .await
            .unwrap();
        let other = BranchName::new("other").unwrap();
        store
            .create_branch(&ctx, &other, &Ref::main())
            .await
            .unwrap();
        let dead = store
            .commit(
                &ctx,
                &other,
                None,
                cs(|s| {
                    s.put_node(node(9));
                }),
                meta(3),
            )
            .await
            .unwrap();
        store.delete_branch(&ctx, &other).await.unwrap();
        store
            .commit(
                &ctx,
                &BranchName::main(),
                None,
                cs(|s| {
                    s.put_node(node(4));
                }),
                meta(4),
            )
            .await
            .unwrap();
        let merged = match store
            .merge(&ctx, &feat, &BranchName::main(), &[], meta(5))
            .await
            .unwrap()
        {
            MergeOutcome::Merged(m) => m,
            other => panic!("expected Merged, got {other:?}"),
        };
        (root_commit, c1, c2, merged, dead.id)
    };

    let store = OmnigraphStore::open(OmnigraphConfig::new(&root))
        .await
        .unwrap();
    assert!(store.graph_exists(&ctx).await.unwrap());
    let names: Vec<_> = store
        .branches(&ctx)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.name.to_string())
        .collect();
    assert_eq!(names, vec!["feat/x", "main"]);
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), merged.id);
    assert_eq!(store.get_commit(&ctx, &merged.id).await.unwrap(), merged);
    assert_eq!(store.get_commit(&ctx, &c1.id).await.unwrap(), c1);
    assert_eq!(
        store.get_commit(&ctx, &root_commit.id).await.unwrap(),
        root_commit
    );
    let log = store.log(&ctx, &Ref::main(), 10).await.unwrap();
    assert_eq!(log.first().map(|c| &c.id), Some(&merged.id));
    assert_eq!(log.last().map(|c| &c.id), Some(&root_commit.id));
    assert_eq!(merged.parents.len(), 2);
    // Nodes, edges, and a historical read.
    for n in [&a, &b, &c] {
        assert_eq!(
            store
                .get_node(&ctx, &Ref::main(), n.id)
                .await
                .unwrap()
                .as_ref(),
            Some(n)
        );
    }
    assert_eq!(
        store
            .get_edge(&ctx, &Ref::main(), e.id)
            .await
            .unwrap()
            .as_ref(),
        Some(&e)
    );
    assert!(
        store
            .get_node(&ctx, &Ref::Commit(c1.id.clone()), c.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_node(&ctx, &Ref::Commit(c2.id.clone()), c.id)
            .await
            .unwrap()
            .is_some()
    );
    // A commit that lived only on a deleted branch is still addressable.
    assert_eq!(
        store.get_commit(&ctx, &dead_head).await.unwrap().id,
        dead_head
    );
    // And the store keeps working: a new commit after the reopen.
    let c5 = store
        .commit(
            &ctx,
            &BranchName::main(),
            Some(&merged.id),
            cs(|s| {
                s.put_node(node(5));
            }),
            meta(6),
        )
        .await
        .unwrap();
    assert_eq!(c5.parents, vec![merged.id.clone()]);

    // The same history on MemoryStore gives the same commit ids (rule 5 is reproduced exactly).
    let mem = MemoryStore::new();
    let r = mem.create_graph(&ctx, meta(0)).await.unwrap();
    assert_eq!(r.id, root_commit.id);
    let m1 = mem
        .commit(
            &ctx,
            &BranchName::main(),
            None,
            cs(|s| {
                s.put_node(a.clone())
                    .put_node(b.clone())
                    .put_edge(e.clone());
            }),
            meta(1),
        )
        .await
        .unwrap();
    assert_eq!(m1.id, c1.id);
}
