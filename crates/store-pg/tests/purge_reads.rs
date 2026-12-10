//! Spec 0190: what a purge reads from the store costs what the erasure touched, not what the
//! tenant holds. The diff of a commit and its parent, the reads of stored versions and the
//! purge itself are checked against `MemoryStore` (same answers) and against the number of
//! statements they run (independent of the size of the graph).
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::atomic::Ordering;

use ko_kernel::{BranchName, Edge, LabelSet, Node, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::{ChangeSet, Commit, MemoryStore, Purge, Ref, Replacement, Store, props_mention};
use serde_json::json;

use common::{counted_store_bytes, ctx, meta};

fn node(ty: &str, text: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: [("t".to_owned(), json!(text))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn with(n: &Node, text: &str) -> Node {
    let mut m = n.clone();
    m.props.insert("t".to_owned(), json!(text));
    m
}

async fn put(s: &dyn Store, c: &TenantCtx, i: i64, f: impl FnOnce(&mut ChangeSet)) -> Commit {
    let mut cs = ChangeSet::new();
    f(&mut cs);
    s.commit(c, &BranchName::main(), None, cs, meta(i))
        .await
        .unwrap()
}

/// The same commits in both stores (commit ids are content hashes, so they match).
async fn both(
    pg: &dyn Store,
    mem: &dyn Store,
    c: &TenantCtx,
    i: i64,
    f: impl Fn(&mut ChangeSet),
) -> Commit {
    let a = put(pg, c, i, &f).await;
    let b = put(mem, c, i, &f).await;
    assert_eq!(a.id, b.id, "the two stores agree on commit ids");
    a
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_diff_of_a_commit_and_its_parent_is_the_general_diff_and_reads_only_what_it_changed() {
    let Some(db) = common::test_db(
        "the_diff_of_a_commit_and_its_parent_is_the_general_diff_and_reads_only_what_it_changed",
    )
    .await
    else {
        return;
    };
    let (pg, _count, bytes) = counted_store_bytes(&db).await;
    pg.migrate().await.unwrap();
    let mem = MemoryStore::new();
    let c = ctx(TenantId::new());
    pg.create_graph(&c, meta(0)).await.unwrap();
    mem.create_graph(&c, meta(0)).await.unwrap();

    // A graph with a few hundred nodes, then commits that add, change, delete and re-put
    // the same value (no entry), with edges.
    let bulk: Vec<Node> = (0..1500)
        .map(|i| node("Doc", &format!("bulk {i}")))
        .collect();
    let c1 = both(&pg, &mem, &c, 1, |s| {
        for n in &bulk {
            s.put_node(n.clone());
        }
    })
    .await;
    let a = node("Claim", "alpha");
    let b = node("Claim", "beta");
    let e = Edge::new("about", a.id, b.id);
    let c2 = both(&pg, &mem, &c, 2, |s| {
        s.put_node(a.clone())
            .put_node(b.clone())
            .put_edge(e.clone());
    })
    .await;
    let c3 = both(&pg, &mem, &c, 3, |s| {
        // changed, unchanged (same value again), deleted, and an edge deleted
        s.put_node(with(&a, "alpha two"))
            .put_node(bulk[0].clone())
            .delete_node(b.id)
            .delete_edge(e.id);
    })
    .await;
    let c4 = both(&pg, &mem, &c, 4, |s| {
        s.put_node(with(&bulk[1], "bulk one again"));
    })
    .await;

    let chain = [
        (None::<&Commit>, &c1),
        (Some(&c1), &c2),
        (Some(&c2), &c3),
        (Some(&c3), &c4),
    ];
    for (parent, child) in chain {
        let Some(parent) = parent else { continue };
        let from = Ref::Commit(parent.id.clone());
        let to = Ref::Commit(child.id.clone());
        let want = mem.diff(&c, &from, &to).await.unwrap();
        let before = bytes.load(Ordering::SeqCst);
        let got = pg.diff(&c, &from, &to).await.unwrap();
        let read = bytes.load(Ordering::SeqCst) - before;
        println!("diff read {read} bytes");
        assert_eq!(got, want, "diff {} -> {}", parent.id, child.id);
        assert!(
            read < 40_000,
            "a commit and its parent are compared from the changed items, not the whole graph: {read} bytes read"
        );
    }
    // The reverse direction and a distant pair take the general path and still agree.
    let (f, t) = (Ref::Commit(c3.id.clone()), Ref::Commit(c2.id.clone()));
    assert_eq!(
        pg.diff(&c, &f, &t).await.unwrap(),
        mem.diff(&c, &f, &t).await.unwrap()
    );
    let (f, t) = (Ref::Commit(c1.id.clone()), Ref::Commit(c4.id.clone()));
    assert_eq!(
        pg.diff(&c, &f, &t).await.unwrap(),
        mem.diff(&c, &f, &t).await.unwrap()
    );
    db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_history_reads_answer_as_memory_does_and_do_not_walk_the_commits() {
    let Some(db) =
        common::test_db("the_history_reads_answer_as_memory_does_and_do_not_walk_the_commits")
            .await
    else {
        return;
    };
    let (pg, count, bytes) = counted_store_bytes(&db).await;
    pg.migrate().await.unwrap();
    let mem = MemoryStore::new();
    let c = ctx(TenantId::new());
    pg.create_graph(&c, meta(0)).await.unwrap();
    mem.create_graph(&c, meta(0)).await.unwrap();

    let target = node("Claim", "the secret");
    let pack = Node {
        id: NodeId::new(),
        ty: TypeName::new("Pack"),
        props: [("citations".to_owned(), json!([target.id.to_string()]))]
            .into_iter()
            .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    };
    let turn = Node {
        id: NodeId::new(),
        ty: TypeName::new("Turn"),
        props: [(
            "outcome".to_owned(),
            json!({"citations": [{"claim": target.id.to_string()}]}),
        )]
        .into_iter()
        .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    };
    both(&pg, &mem, &c, 1, |s| {
        s.put_node(target.clone())
            .put_node(pack.clone())
            .put_node(turn.clone());
    })
    .await;
    both(&pg, &mem, &c, 2, |s| {
        let mut p = pack.clone();
        p.props.insert("summary".to_owned(), json!("two"));
        s.put_node(p);
    })
    .await;
    // Many commits that mention nothing.
    for i in 0..60 {
        let other = node("Doc", &format!("unrelated {i}"));
        both(&pg, &mem, &c, 10 + i, |s| {
            s.put_node(other.clone());
        })
        .await;
    }
    let norm = |v: Vec<ko_store::NodeVersion>| {
        let mut out: Vec<(String, String, String)> = v
            .into_iter()
            .map(|x| {
                (
                    x.node.id.to_string(),
                    x.commit.to_string(),
                    format!("{:?}", x.node.props),
                )
            })
            .collect();
        out.sort();
        out
    };
    let before = (count.load(Ordering::SeqCst), bytes.load(Ordering::SeqCst));
    let got = pg.node_versions_mentioning(&c, &[target.id]).await.unwrap();
    let used = (
        count.load(Ordering::SeqCst) - before.0,
        bytes.load(Ordering::SeqCst) - before.1,
    );
    println!("probe: {} statements, {} bytes", used.0, used.1);
    assert!(used.0 <= 4, "{} statements for a probe of one id", used.0);
    assert!(
        used.1 < 20_000,
        "{} bytes read for a probe of one id",
        used.1
    );
    assert!(got.iter().all(|v| props_mention(&v.node.props, target.id)));
    let want = mem
        .node_versions_mentioning(&c, &[target.id])
        .await
        .unwrap();
    assert_eq!(got.len(), 3, "two pack versions and the turn");
    assert_eq!(norm(got), norm(want));

    let before = count.load(Ordering::SeqCst);
    let got = pg.node_versions(&c, &[pack.id, target.id]).await.unwrap();
    assert!(count.load(Ordering::SeqCst) - before <= 4);
    let want = mem.node_versions(&c, &[pack.id, target.id]).await.unwrap();
    assert_eq!(norm(got), norm(want));
    db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_reads_the_commits_after_its_boundary_and_not_the_whole_history() {
    let Some(db) =
        common::test_db("a_purge_reads_the_commits_after_its_boundary_and_not_the_whole_history")
            .await
    else {
        return;
    };
    let (pg, count, bytes) = counted_store_bytes(&db).await;
    pg.migrate().await.unwrap();
    let pg = pg.with_auto_scrub(false);
    let c = ctx(TenantId::new());
    pg.create_graph(&c, meta(0)).await.unwrap();
    let secret = node("Claim", "the zebrafish is blue");
    put(&pg, &c, 1, |s| {
        s.put_node(secret.clone());
    })
    .await;
    // A long history, then the erasure (the boundary) and one commit after it.
    for i in 0..60 {
        put(&pg, &c, 2 + i, |s| {
            s.put_node(node("Doc", &format!("filler {i}")));
        })
        .await;
    }
    let boundary = put(&pg, &c, 400, |s| {
        s.put_node(with(&secret, "[erased]"));
    })
    .await;
    put(&pg, &c, 401, |s| {
        s.put_node(node("Doc", "after"));
    })
    .await;
    let mut purge = Purge::new(boundary.id.clone());
    purge.nodes.insert(
        secret.id,
        Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
    );
    let before = (count.load(Ordering::SeqCst), bytes.load(Ordering::SeqCst));
    let done = pg.purge_history(&c, &purge).await.unwrap();
    let used = (
        count.load(Ordering::SeqCst) - before.0,
        bytes.load(Ordering::SeqCst) - before.1,
    );
    println!("purge: {} statements, {} bytes", used.0, used.1);
    assert_eq!(done.versions, 1, "{done:?}");
    assert_eq!(done.commits.len(), 1);
    assert!(
        used.0 <= 14,
        "the purge's statements do not grow with history: {}",
        used.0
    );
    assert!(
        used.1 < 12_000,
        "the purge reads the commits after its boundary, not all of them: {} bytes",
        used.1
    );
    // A boundary that is not a commit of this graph is refused, as before.
    let none = Purge::new(ko_kernel::CommitId::new("0".repeat(64)));
    let mut none = none;
    none.nodes.insert(
        secret.id,
        Replacement::Props([("t".to_owned(), json!("x"))].into_iter().collect()),
    );
    assert!(matches!(
        pg.purge_history(&c, &none).await,
        Err(ko_store::StoreError::CommitNotFound(_))
    ));
    db.cleanup().await;
}
