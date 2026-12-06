//! Group commit (spec 0118, point 5): callers without an expected head are batched; callers with
//! one keep `HeadMoved`; an acknowledged commit is durable and complete.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;

use ko_kernel::{BranchName, CommitId, Edge, LabelSet, Node, NodeId, TenantId, TypeName};
use ko_store::{ChangeSet, Ref, Store, StoreError};
use ko_store_pg::PgStore;
use serde_json::json;
use uuid::Uuid;

use common::{ctx, meta};

fn node(i: u128, text: &str) -> Node {
    Node {
        id: NodeId::from_uuid(Uuid::from_u128(0x5000 + i)),
        ty: TypeName::new("Doc"),
        props: [("t".to_owned(), json!(text))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn one(i: u128) -> ChangeSet {
    let mut cs = ChangeSet::new();
    cs.put_node(node(i, &format!("text {i}")));
    cs
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn callers_without_a_head_are_batched_into_a_linear_history() {
    let Some(db) =
        common::test_db("callers_without_a_head_are_batched_into_a_linear_history").await
    else {
        return;
    };
    let store = db.store().await.with_group_commit(true);
    let c = ctx(TenantId::new());
    let root = store.create_graph(&c, meta(0)).await.unwrap();
    const N: u128 = 64;
    let mut tasks = Vec::new();
    for i in 0..N {
        let (s, c) = (store.clone(), c.clone());
        tasks.push(tokio::spawn(async move {
            s.commit(&c, &BranchName::main(), None, one(i), meta(i as i64 + 1))
                .await
        }));
    }
    let mut acked: BTreeSet<CommitId> = BTreeSet::new();
    for t in tasks {
        acked.insert(t.await.unwrap().unwrap().id);
    }
    assert_eq!(acked.len(), N as usize, "every caller got its own commit");

    // One linear chain: root, then every acknowledged commit, each the parent of the next.
    let log = store.log(&c, &Ref::main(), 1000).await.unwrap();
    assert_eq!(log.len(), N as usize + 1);
    assert_eq!(log.last().unwrap().id, root.id);
    for w in log.windows(2) {
        assert_eq!(w[0].parents, vec![w[1].id.clone()]);
    }
    let in_log: BTreeSet<CommitId> = log.iter().take(N as usize).map(|x| x.id.clone()).collect();
    assert_eq!(in_log, acked);
    for i in 0..N {
        assert!(
            store
                .get_node(&c, &Ref::main(), node(i, "").id)
                .await
                .unwrap()
                .is_some()
        );
    }
    // They really were batched: fewer transactions than commits.
    let txs: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT xmin::text) FROM commits WHERE tenant = $1 AND parents <> '{}'",
    )
    .bind(c.tenant().as_uuid())
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(
        txs < N as i64,
        "{N} commits in {txs} transactions: no batching happened"
    );
    println!("group commit: {N} commits in {txs} transactions");

    // Durable: a store on brand-new connections (as after a restart of this process) sees every
    // acknowledged commit and its rows.
    let pool2 = common::pool_in(&db.url, &db.schema, 2).await;
    let fresh = PgStore::from_pool(pool2.clone());
    let log2 = fresh.log(&c, &Ref::main(), 1000).await.unwrap();
    assert_eq!(log2, log);
    assert_eq!(
        fresh
            .nodes_by_type(&c, &Ref::main(), &TypeName::new("Doc"))
            .await
            .unwrap()
            .len(),
        N as usize
    );
    pool2.close().await;
    db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn callers_with_an_expected_head_keep_head_moved() {
    let Some(db) = common::test_db("callers_with_an_expected_head_keep_head_moved").await else {
        return;
    };
    let store = db.store().await.with_group_commit(true);
    let c = ctx(TenantId::new());
    let root = store.create_graph(&c, meta(0)).await.unwrap();
    let main = BranchName::main();
    let first = store
        .commit(&c, &main, Some(&root.id), one(1), meta(1))
        .await
        .unwrap();
    // The root is no longer the head.
    match store
        .commit(&c, &main, Some(&root.id), one(2), meta(2))
        .await
    {
        Err(StoreError::HeadMoved { expected, actual }) => {
            assert_eq!(expected, root.id.to_string());
            assert_eq!(actual, first.id.to_string());
        }
        other => panic!("expected HeadMoved, got {other:?}"),
    }
    // Eight callers with the same expected head: exactly one wins.
    let mut tasks = Vec::new();
    for i in 0..8u128 {
        let (s, c, head) = (store.clone(), c.clone(), first.id.clone());
        tasks.push(tokio::spawn(async move {
            s.commit(
                &c,
                &BranchName::main(),
                Some(&head),
                one(10 + i),
                meta(10 + i as i64),
            )
            .await
        }));
    }
    let mut won = 0;
    let mut moved = 0;
    for t in tasks {
        match t.await.unwrap() {
            Ok(_) => won += 1,
            Err(StoreError::HeadMoved { .. }) => moved += 1,
            Err(e) => panic!("{e:?}"),
        }
    }
    assert_eq!((won, moved), (1, 7));
    // Callers without a head are not refused while callers with one race.
    store
        .commit(&c, &main, None, one(99), meta(99))
        .await
        .unwrap();
    db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_request_does_not_spoil_its_batch_and_errors_are_the_trait_s() {
    let Some(db) =
        common::test_db("a_refused_request_does_not_spoil_its_batch_and_errors_are_the_trait_s")
            .await
    else {
        return;
    };
    let store = db.store().await.with_group_commit(true);
    let c = ctx(TenantId::new());
    store.create_graph(&c, meta(0)).await.unwrap();
    let main = BranchName::main();
    let mut tasks = Vec::new();
    for i in 0..16u128 {
        let (s, c) = (store.clone(), c.clone());
        tasks.push(tokio::spawn(async move {
            let mut cs = one(i);
            if i == 7 {
                // An edge to a node that does not exist.
                cs.put_edge(Edge::new("rel", node(i, "").id, node(1000, "").id));
            }
            if i == 9 {
                cs = ChangeSet::new();
            }
            (
                i,
                s.commit(&c, &BranchName::main(), None, cs, meta(i as i64 + 1))
                    .await,
            )
        }));
    }
    for t in tasks {
        let (i, r) = t.await.unwrap();
        match i {
            7 => assert!(matches!(r, Err(StoreError::DanglingEdge { .. })), "{r:?}"),
            9 => assert!(matches!(r, Err(StoreError::EmptyCommit)), "{r:?}"),
            _ => {
                r.unwrap();
            }
        }
    }
    assert_eq!(
        store.log(&c, &Ref::main(), 100).await.unwrap().len(),
        1 + 14
    );
    assert!(
        store
            .get_node(&c, &Ref::main(), node(7, "").id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        store
            .commit(&c, &BranchName::new("nope").unwrap(), None, one(1), meta(1))
            .await,
        Err(StoreError::BranchNotFound(_))
    ));
    assert!(matches!(
        store
            .commit(&ctx(TenantId::new()), &main, None, one(1), meta(1))
            .await,
        Err(StoreError::GraphNotFound)
    ));
    db.cleanup().await;
}

/// A caller that gives up (its future is dropped) does not wedge the queue and cannot leave half
/// a commit: every commit row has all its node rows, and later commits work.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_callers_leave_no_partial_commits() {
    let Some(db) = common::test_db("cancelled_callers_leave_no_partial_commits").await else {
        return;
    };
    let store = db.store().await.with_group_commit(true);
    let c = ctx(TenantId::new());
    store.create_graph(&c, meta(0)).await.unwrap();
    let mut handles = Vec::new();
    for i in 0..32u128 {
        let (s, c) = (store.clone(), c.clone());
        handles.push(tokio::spawn(async move {
            let _ = s
                .commit(&c, &BranchName::main(), None, one(i), meta(i as i64 + 1))
                .await;
        }));
    }
    for (i, h) in handles.iter().enumerate() {
        if i % 2 == 0 {
            h.abort();
        }
    }
    for h in handles {
        let _ = h.await;
    }
    // The queue still works.
    let last = store
        .commit(&c, &BranchName::main(), None, one(500), meta(500))
        .await
        .unwrap();
    let log = store.log(&c, &Ref::main(), 1000).await.unwrap();
    assert_eq!(log[0].id, last.id);
    let t = c.tenant().as_uuid();
    let commits_with_nodes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM commits c WHERE c.tenant = $1 AND cardinality(c.changed_nodes) > 0",
    )
    .bind(t)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let seqs_with_rows: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT v.seq) FROM node_versions v JOIN node_text x USING (tenant, node_id, seq) WHERE v.tenant = $1",
    )
    .bind(t)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(commits_with_nodes, seqs_with_rows);
    assert_eq!(log.len() as i64, commits_with_nodes + 1);
    db.cleanup().await;
}
