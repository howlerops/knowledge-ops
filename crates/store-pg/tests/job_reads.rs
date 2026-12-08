//! The job read scope (spec 0155) on Postgres. Statements are counted at the wire, as in
//! `get_nodes.rs`. Skipped without `KO_TEST_DATABASE_URL`.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ko_kernel::{BranchName, Edge, LabelSet, Node, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::job_reads::{self, Limits};
use ko_store::{ChangeSet, Purge, Ref, Replacement, Store, StoreError};
use ko_store_pg::PgStore;
use serde_json::json;

use common::{counted_store, ctx, meta};

fn node(ty: &str, key: &str, text: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: [(key.to_owned(), json!(text))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

async fn put(s: &PgStore, c: &TenantCtx, i: i64, nodes: &[&Node]) -> ko_store::Commit {
    let mut cs = ChangeSet::new();
    for n in nodes {
        cs.put_node((*n).clone());
    }
    s.commit(c, &BranchName::main(), None, cs, meta(i))
        .await
        .unwrap()
}

struct Seed {
    db: common::TestDb,
    plain: PgStore,
    s: PgStore,
    count: Arc<AtomicUsize>,
    c: TenantCtx,
    nodes: Vec<Node>,
    edge: Edge,
    ghost: NodeId,
}

impl Seed {
    fn n(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

async fn seed(name: &str) -> Option<Seed> {
    let db = common::test_db(name).await?;
    let plain = db.store().await;
    let (s, count) = counted_store(&db).await;
    let c = ctx(TenantId::new());
    plain.create_graph(&c, meta(0)).await.unwrap();
    let nodes: Vec<Node> = (0..6)
        .map(|k| node("Person", "email", &format!("p{k}@x")))
        .collect();
    let mut cs = ChangeSet::new();
    for n in &nodes {
        cs.put_node(n.clone());
    }
    let edge = Edge::new("knows", nodes[0].id, nodes[1].id);
    cs.put_edge(edge.clone());
    plain
        .commit(&c, &BranchName::main(), None, cs, meta(1))
        .await
        .unwrap();
    Some(Seed {
        db,
        plain,
        s,
        count,
        c,
        nodes,
        edge,
        ghost: NodeId::new(),
    })
}

/// Every kind of read the scope remembers, once. Returns the answers.
async fn reads(s: &PgStore, c: &TenantCtx, at: &Ref, w: &Seed) -> (usize, usize) {
    let one = s.get_node(c, at, w.nodes[0].id).await.unwrap();
    assert_eq!(one.as_ref().map(|n| n.id), Some(w.nodes[0].id));
    let many = s
        .get_nodes(c, at, &[w.nodes[0].id, w.nodes[1].id, w.ghost])
        .await
        .unwrap();
    assert_eq!(many.iter().flatten().count(), 2);
    let by = s
        .nodes_by_prop(c, at, &TypeName::new("Person"), "email", &json!("p2@x"))
        .await
        .unwrap();
    assert_eq!(by.len(), 1);
    let path = s
        .nodes_by_prop_path(c, at, &TypeName::new("Person"), &["email"], &json!("p3@x"))
        .await
        .unwrap();
    assert_eq!(path.len(), 1);
    let from = s.edges_from(c, at, w.nodes[0].id, None).await.unwrap();
    let to = s
        .edges_to(c, at, w.nodes[1].id, Some("knows"))
        .await
        .unwrap();
    let e = s.get_edge(c, at, w.edge.id).await.unwrap();
    assert!(e.is_some());
    let ty = s
        .nodes_by_type(c, at, &TypeName::new("Person"))
        .await
        .unwrap();
    assert_eq!(ty.len(), 6);
    (from.len(), to.len())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_repeated_read_in_a_scope_sends_one_statement() {
    let Some(w) = seed("a_repeated_read_in_a_scope_sends_one_statement").await else {
        return;
    };
    for at in [
        Ref::main(),
        Ref::Commit(w.plain.resolve(&w.c, &Ref::main()).await.unwrap()),
    ] {
        // Outside a scope every call runs its statements: the count grows each time.
        let before = w.n();
        reads(&w.s, &w.c, &at, &w).await;
        let first = w.n() - before;
        let before = w.n();
        reads(&w.s, &w.c, &at, &w).await;
        let again = w.n() - before;
        assert!(again >= 8, "outside a scope nothing is remembered: {again}");

        // Inside: the first pass costs what it costs, the second nothing.
        job_reads::scope(async {
            assert!(job_reads::is_active());
            let before = w.n();
            reads(&w.s, &w.c, &at, &w).await;
            let cost = w.n() - before;
            assert!(cost <= first && cost >= 8, "{cost} vs {first}");
            let before = w.n();
            reads(&w.s, &w.c, &at, &w).await;
            assert_eq!(w.n() - before, 0, "a second pass is answered from memory");
            let stats = job_reads::stats().unwrap();
            assert!(stats.entries >= 8 && stats.bytes > 0);
        })
        .await;
        assert!(!job_reads::is_active());
        assert_eq!(job_reads::stats(), None);
    }
    w.db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_single_read_is_one_statement_then_none() {
    let Some(w) = seed("each_single_read_is_one_statement_then_none").await else {
        return;
    };
    let at = Ref::Commit(w.plain.resolve(&w.c, &Ref::main()).await.unwrap());
    // Warm the commit's lineage so each read is a statement of its own.
    w.s.get_node(&w.c, &at, w.nodes[5].id).await.unwrap();
    job_reads::scope(async {
        let (s, c) = (&w.s, &w.c);
        let p = TypeName::new("Person");
        let one = |what: &'static str, before: usize| {
            let used = w.n() - before;
            assert_eq!(used, 1, "{what}: one statement the first time");
        };
        let none = |what: &'static str, before: usize| {
            assert_eq!(w.n() - before, 0, "{what}: none the second time");
        };
        for _ in 0..2 {
            let b = w.n();
            s.get_node(c, &at, w.nodes[0].id).await.unwrap();
            if b == w.n() {
                none("get_node", b)
            } else {
                one("get_node", b)
            }
        }
        let b = w.n();
        s.nodes_by_prop(c, &at, &p, "email", &json!("p1@x"))
            .await
            .unwrap();
        one("by prop", b);
        let b = w.n();
        s.nodes_by_prop(c, &at, &p, "email", &json!("p1@x"))
            .await
            .unwrap();
        none("by prop", b);
        // A different value is a different question.
        let b = w.n();
        s.nodes_by_prop(c, &at, &p, "email", &json!("p2@x"))
            .await
            .unwrap();
        one("by prop, another value", b);
        let b = w.n();
        s.edges_from(c, &at, w.nodes[0].id, None).await.unwrap();
        one("edges_from", b);
        let b = w.n();
        s.edges_from(c, &at, w.nodes[0].id, None).await.unwrap();
        none("edges_from", b);
        // The type filter is part of the question; so is the direction.
        let b = w.n();
        s.edges_from(c, &at, w.nodes[0].id, Some("knows"))
            .await
            .unwrap();
        one("edges_from, typed", b);
        let b = w.n();
        s.edges_to(c, &at, w.nodes[0].id, None).await.unwrap();
        one("edges_to", b);
        // get_nodes reads only the ids it has not read.
        let b = w.n();
        let got = s
            .get_nodes(c, &at, &[w.nodes[0].id, w.nodes[2].id, w.nodes[3].id])
            .await
            .unwrap();
        one("get_nodes, two new ids", b);
        assert!(got.iter().all(Option::is_some));
        let b = w.n();
        s.get_nodes(c, &at, &[w.nodes[3].id, w.nodes[2].id])
            .await
            .unwrap();
        none("get_nodes, read ids", b);
        // An absent node is an answer too.
        let ghost = NodeId::new();
        assert_eq!(s.get_node(c, &at, ghost).await.unwrap(), None);
        let b = w.n();
        assert_eq!(s.get_node(c, &at, ghost).await.unwrap(), None);
        none("an absent node", b);
    })
    .await;
    w.db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_head_is_read_once_across_many_reads() {
    let Some(w) = seed("the_head_is_read_once_across_many_reads").await else {
        return;
    };
    let run = |n: usize| {
        let (s, c, w) = (&w.s, &w.c, &w);
        async move {
            let main = Ref::main();
            let before = w.n();
            for i in 0..n {
                s.get_node(c, &main, w.nodes[i % 6].id).await.unwrap();
                s.resolve(c, &main).await.unwrap();
            }
            w.n() - before
        }
    };
    let outside = run(12).await;
    let inside = job_reads::scope(run(12)).await;
    // Outside: a head read (get_node's lineage; `resolve`'s own) for each call, and the node.
    assert!(outside >= 12 * 3, "{outside}");
    // Inside: one head read, then the six distinct nodes, once each.
    assert_eq!(inside, 1 + 6, "one head read and six nodes");
    w.db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commit_or_a_failed_commit_forgets_the_head() {
    let Some(w) = seed("a_commit_or_a_failed_commit_forgets_the_head").await else {
        return;
    };
    let main = Ref::main();
    let extra = node("Person", "email", "new@x");
    job_reads::scope(async {
        let (s, c) = (&w.s, &w.c);
        let h0 = s.resolve(c, &main).await.unwrap();
        let b = w.n();
        assert_eq!(s.resolve(c, &main).await.unwrap(), h0);
        assert_eq!(w.n() - b, 0, "the head is remembered");
        assert!(s.get_node(c, &main, extra.id).await.unwrap().is_none());

        // This scope commits: the next head read goes to the database and sees the commit.
        let mut cs = ChangeSet::new();
        cs.put_node(extra.clone());
        let done = s
            .commit(c, &BranchName::main(), Some(&h0), cs, meta(2))
            .await
            .unwrap();
        let b = w.n();
        assert_eq!(s.resolve(c, &main).await.unwrap(), done.id);
        assert!(w.n() - b >= 1, "the head is read again");
        assert!(s.get_node(c, &main, extra.id).await.unwrap().is_some());
        // ... and is remembered again.
        let b = w.n();
        s.resolve(c, &main).await.unwrap();
        assert_eq!(w.n() - b, 0);
        // The old commit's reads are what they were.
        assert!(
            s.get_node(c, &Ref::Commit(h0.clone()), extra.id)
                .await
                .unwrap()
                .is_none()
        );

        // Another writer (not in this scope: the plain store, a spawned task) moves the head;
        // this scope still holds the old one, so its commit loses: HeadMoved.
        let other = node("Person", "email", "other@x");
        let moved = {
            let (plain, c, other) = (w.plain.clone(), c.clone(), other.clone());
            tokio::spawn(async move { put(&plain, &c, 3, &[&other]).await })
                .await
                .unwrap()
        };
        let held = s.resolve(c, &main).await.unwrap();
        assert_eq!(held, done.id, "the scope still sees the head it read");
        let mut cs = ChangeSet::new();
        cs.put_node(node("Person", "email", "loser@x"));
        let err = s
            .commit(c, &BranchName::main(), Some(&held), cs.clone(), meta(4))
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::HeadMoved { .. }), "{err:?}");
        // The failed attempt forgot the head: the rerun reads the new one and succeeds.
        let b = w.n();
        let fresh = s.resolve(c, &main).await.unwrap();
        assert_eq!(fresh, moved.id);
        assert!(w.n() - b >= 1);
        assert!(s.get_node(c, &main, other.id).await.unwrap().is_some());
        s.commit(c, &BranchName::main(), Some(&fresh), cs, meta(5))
            .await
            .unwrap();
    })
    .await;
    w.db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_scopes_on_one_tenant_share_nothing() {
    let Some(w) = seed("two_scopes_on_one_tenant_share_nothing").await else {
        return;
    };
    let main = Ref::main();
    let new = node("Person", "email", "late@x");
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let (tx2, rx2) = tokio::sync::oneshot::channel::<()>();
    let slow = {
        let (s, c, main, new_id) = (w.s.clone(), w.c.clone(), main.clone(), new.id);
        tokio::spawn(job_reads::scope(async move {
            let h0 = s.resolve(&c, &main).await.unwrap();
            assert!(s.get_node(&c, &main, new_id).await.unwrap().is_none());
            tx.send(()).unwrap();
            rx2.await.unwrap();
            // The other scope committed; this one still has what it read.
            assert_eq!(s.resolve(&c, &main).await.unwrap(), h0);
            assert!(s.get_node(&c, &main, new_id).await.unwrap().is_none());
            assert!(
                s.get_node(&c, &Ref::Commit(h0), new_id)
                    .await
                    .unwrap()
                    .is_none()
            );
        }))
    };
    rx.await.unwrap();
    // A second scope, on the same store and tenant, commits.
    let newest = job_reads::scope(async {
        let done = put(&w.s, &w.c, 2, &[&new]).await;
        assert_eq!(w.s.resolve(&w.c, &main).await.unwrap(), done.id);
        done
    })
    .await;
    tx2.send(()).unwrap();
    slow.await.unwrap();
    // The next scope starts empty and reads the new head.
    job_reads::scope(async {
        assert_eq!(w.s.resolve(&w.c, &main).await.unwrap(), newest.id);
        assert!(w.s.get_node(&w.c, &main, new.id).await.unwrap().is_some());
    })
    .await;
    // A spawned task does not read from the scope it was spawned in.
    job_reads::scope(async {
        w.s.get_node(&w.c, &main, w.nodes[0].id).await.unwrap();
        let (s, c, main, id) = (w.s.clone(), w.c.clone(), main.clone(), w.nodes[0].id);
        let before = w.n();
        tokio::spawn(async move {
            assert!(!job_reads::is_active());
            s.get_node(&c, &main, id).await.unwrap();
        })
        .await
        .unwrap();
        assert!(
            w.n() - before >= 2,
            "a spawned task reads without the scope"
        );
    })
    .await;
    // Another tenant's scope entries are its own.
    let c2 = ctx(TenantId::new());
    w.plain.create_graph(&c2, meta(0)).await.unwrap();
    job_reads::scope(async {
        w.s.get_node(&w.c, &main, w.nodes[0].id).await.unwrap();
        assert!(
            w.s.get_node(&c2, &main, w.nodes[0].id)
                .await
                .unwrap()
                .is_none()
        );
    })
    .await;
    w.db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_drops_the_memory() {
    let Some(w) = seed("a_purge_drops_the_memory").await else {
        return;
    };
    let secret = node("Doc", "t", "secret text");
    let first = put(&w.plain, &w.c, 2, &[&secret]).await;
    let mut redo = secret.clone();
    redo.props.insert("t".into(), json!("newer"));
    put(&w.plain, &w.c, 3, &[&redo]).await;
    let head = w.plain.resolve(&w.c, &Ref::main()).await.unwrap();
    let at_first = Ref::Commit(first.id.clone());
    job_reads::scope(async {
        let (s, c) = (&w.s, &w.c);
        let seen = s.get_node(c, &at_first, secret.id).await.unwrap().unwrap();
        assert_eq!(seen.props["t"], json!("secret text"));
        let b = w.n();
        s.get_node(c, &at_first, secret.id).await.unwrap();
        assert_eq!(w.n() - b, 0);
        let h = s.resolve(c, &Ref::main()).await.unwrap();
        assert_eq!(h, head);
        // The purge runs in this process (through the same scope's task here; any task would do).
        let mut purge = Purge::new(head.clone());
        purge.nodes.insert(
            secret.id,
            Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
        );
        common::purge_history(&w.plain, c, &purge).await.unwrap();
        assert_eq!(job_reads::stats().unwrap().entries, 0, "dropped at once");
        let b = w.n();
        let after = s.get_node(c, &at_first, secret.id).await.unwrap().unwrap();
        assert!(w.n() - b >= 1, "the read goes to the database");
        assert_eq!(after.props["t"], json!("[erased]"), "and sees the purge");
        let b = w.n();
        s.resolve(c, &Ref::main()).await.unwrap();
        assert!(w.n() - b >= 1, "the head too");
    })
    .await;
    w.db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn past_the_cap_reads_still_answer() {
    let Some(w) = seed("past_the_cap_reads_still_answer").await else {
        return;
    };
    let at = Ref::Commit(w.plain.resolve(&w.c, &Ref::main()).await.unwrap());
    let limits = Limits {
        max_entries: 3,
        max_bytes: 1 << 20,
    };
    job_reads::scope_with(limits, async {
        for round in 0..2 {
            for n in &w.nodes {
                let got = w.s.get_node(&w.c, &at, n.id).await.unwrap().unwrap();
                assert_eq!(got.id, n.id, "round {round}");
                let by =
                    w.s.nodes_by_prop(
                        &w.c,
                        &at,
                        &TypeName::new("Person"),
                        "email",
                        &n.props["email"],
                    )
                    .await
                    .unwrap();
                assert_eq!(by.len(), 1);
            }
        }
        let st = job_reads::stats().unwrap();
        assert_eq!(st.entries, 3, "it stopped remembering at the cap");
    })
    .await;
    // The byte cap: one small entry fits, a big one does not, nothing is evicted.
    let limits = Limits {
        max_entries: 1_000,
        max_bytes: 600,
    };
    job_reads::scope_with(limits, async {
        for n in &w.nodes {
            w.s.get_node(&w.c, &at, n.id).await.unwrap().unwrap();
        }
        let st = job_reads::stats().unwrap();
        assert!(
            st.bytes <= 600 && st.entries >= 1 && st.entries < 6,
            "{st:?}"
        );
        let all =
            w.s.get_nodes(&w.c, &at, &w.nodes.iter().map(|n| n.id).collect::<Vec<_>>())
                .await
                .unwrap();
        assert_eq!(all.iter().flatten().count(), 6);
    })
    .await;
    w.db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_scope_frees_its_memory_and_forgets_the_head() {
    let Some(w) = seed("a_cancelled_scope_frees_its_memory").await else {
        return;
    };
    let main = Ref::main();
    // A commit that is cancelled half way still forgets the head (its guard drops).
    job_reads::scope(async {
        let h = w.s.resolve(&w.c, &main).await.unwrap();
        let mut cs = ChangeSet::new();
        cs.put_node(node("Person", "email", "z@x"));
        let branch = BranchName::main();
        let attempt = w.s.commit(&w.c, &branch, Some(&h), cs, meta(9));
        let _ = tokio::time::timeout(std::time::Duration::from_nanos(1), attempt).await;
        let b = w.n();
        w.s.resolve(&w.c, &main).await.unwrap();
        assert!(w.n() - b >= 1, "the head was forgotten");
    })
    .await;
    // The scope's future dropped before it ends: nothing is left to read from.
    let fut = job_reads::scope(async {
        w.s.get_node(&w.c, &main, w.nodes[0].id).await.unwrap();
        std::future::pending::<()>().await;
    });
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), fut).await;
    assert_eq!(job_reads::stats(), None);
    w.db.cleanup().await;
}
