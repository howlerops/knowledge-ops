//! Spec 0117: what the fewer-request commit does when another process writes the tenant, and
//! what it leaves on the bucket.
//!
//! The engine's simulated bucket answers to several names at once, and the engine keeps the
//! writer epoch a process holds per root *name* (`s3://<name>/...`), so a store on
//! `s3://one/kb` and a store on `s3://two/kb` over the same bucket behave as two processes:
//! each holds its own epoch, and neither sees the other's. (Two stores on one name are one
//! process to the engine, which keeps their handles coherent itself, so they cannot show a
//! fence.) This is the nearest a test gets to two real server processes; it is not one.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, LabelSet, Node, NodeId, Region, TenantCtx, TenantId,
    TypeName,
};
use ko_store::{ChangeSet, Commit, MergeOutcome, Ref, Store};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use omnigraph::Session;
use omnigraph::db::{Omnigraph, ReadTarget};
use omnigraph::loader::LoadMode;
use omnigraph::settings::SessionSettings;
use omnigraph_compiler::query::ast::Literal;
use omnigraph_storage::simulated_bucket::{BucketNames, Provider, SimulatedBucket};

/// One simulated bucket under three names: two stores and one raw engine handle, each a
/// "process" of its own.
struct Bucket {
    _sim: Arc<SimulatedBucket>,
    _names: BucketNames,
    one: String,
    two: String,
    three: String,
}

fn bucket(test: &str) -> Bucket {
    let sim = SimulatedBucket::new(Provider::S3);
    let (a, b, c) = (
        format!("ko-red-{test}-a"),
        format!("ko-red-{test}-b"),
        format!("ko-red-{test}-c"),
    );
    let names = sim.answer_to(&[&a, &b, &c]).unwrap();
    Bucket {
        _sim: sim,
        _names: names,
        one: format!("s3://{a}/kb"),
        two: format!("s3://{b}/kb"),
        three: format!("s3://{c}/kb"),
    }
}

async fn open(root: &str) -> OmnigraphStore {
    OmnigraphStore::open(OmnigraphConfig::new(root.to_owned()))
        .await
        .unwrap()
}

fn ctx_of(t: TenantId) -> TenantCtx {
    TenantCtx::new(t, Region::new("us-east"), Actor::System)
}

fn meta(s: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{s}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + s, 0).unwrap(),
    }
}

fn node() -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Doc"),
        props: Default::default(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn put(n: &Node) -> ChangeSet {
    let mut c = ChangeSet::new();
    c.put_node(n.clone());
    c
}

fn graph_uri(root: &str, t: TenantId) -> String {
    format!("{root}/{t}/graph.omni")
}

/// Two "processes" write one tenant by turns. Every acknowledged commit is in the history, each
/// on the one before it (nothing overwritten, nothing forked), and every node written is there.
/// Each store notices, on its first write after the other wrote, that the engine refused the
/// publish (it no longer holds the epoch), claims again, and writes on the head that is there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_processes_alternating_lose_nothing() {
    let b = bucket("alternate");
    let (a, c) = (open(&b.one).await, open(&b.two).await);
    let ctx = ctx_of(TenantId::new());
    let root = a.create_graph(&ctx, meta(0)).await.unwrap();

    let main = BranchName::main();
    let mut acked: Vec<Commit> = vec![root];
    let mut nodes = Vec::new();
    for round in 0..8i64 {
        let store = if round % 2 == 0 { &a } else { &c };
        let n = node();
        let commit = store
            .commit(&ctx, &main, None, put(&n), meta(round + 1))
            .await
            .unwrap();
        // It sits on the commit acknowledged before it: no write was lost between them.
        assert_eq!(commit.parents, vec![acked.last().unwrap().id.clone()]);
        acked.push(commit);
        nodes.push(n);
    }
    // Eight commits by turns. The first write of each store takes the epoch (no refusal: it held
    // none); each of the six later ones finds the epoch taken by the other and is refused once.
    assert_eq!((a.fence_retries(), c.fence_retries()), (3, 3));

    // `c` wrote last and holds the epoch; fresh handles read the bucket. (`a` serves the snapshot
    // it held until its own next write is refused: see the next test and AGENTS.md.)
    for store in [&c, &open(&b.one).await, &open(&b.two).await] {
        let log = store.log(&ctx, &Ref::main(), 1000).await.unwrap();
        let got: Vec<_> = log.iter().map(|x| x.id.clone()).rev().collect();
        let want: Vec<_> = acked.iter().map(|x| x.id.clone()).collect();
        assert_eq!(got, want, "history as one handle sees it");
        for n in &nodes {
            assert_eq!(
                store.get_node(&ctx, &Ref::main(), n.id).await.unwrap(),
                Some(n.clone())
            );
        }
        for x in &acked {
            assert_eq!(&store.get_commit(&ctx, &x.id).await.unwrap(), x);
        }
    }
}

/// A caller's `expected_head` is judged against the head after the takeover, not the one the
/// handle had before it: the retry does not paper over a head that moved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_expected_head_is_refused_after_the_takeover() {
    let b = bucket("expected");
    let (a, c) = (open(&b.one).await, open(&b.two).await);
    let ctx = ctx_of(TenantId::new());
    let root = a.create_graph(&ctx, meta(0)).await.unwrap();
    let main = BranchName::main();
    let first = a
        .commit(&ctx, &main, Some(&root.id), put(&node()), meta(1))
        .await
        .unwrap();
    // The other process writes; `a` still believes `first` is the head.
    let second = c
        .commit(&ctx, &main, Some(&first.id), put(&node()), meta(2))
        .await
        .unwrap();
    let err = a
        .commit(&ctx, &main, Some(&first.id), put(&node()), meta(3))
        .await
        .unwrap_err();
    assert!(
        matches!(err, ko_store::StoreError::HeadMoved { ref actual, .. } if *actual == second.id.to_string()),
        "{err:?}"
    );
    // And `a` has recovered: asking for the head that is there works.
    let third = a
        .commit(&ctx, &main, Some(&second.id), put(&node()), meta(4))
        .await
        .unwrap();
    assert_eq!(third.parents, vec![second.id]);
}

/// A process that never claimed (the code before this change, or a script) is refused by the
/// engine once the tenant's store has written: it cannot slip a commit past the holder. The
/// store's own data is untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_writer_that_never_claimed_is_refused() {
    let b = bucket("unclaimed");
    let a = open(&b.one).await;
    let t = TenantId::new();
    let ctx = ctx_of(t);
    let root = a.create_graph(&ctx, meta(0)).await.unwrap();
    let n = node();
    let first = a
        .commit(&ctx, &BranchName::main(), None, put(&n), meta(1))
        .await
        .unwrap();

    let db = Omnigraph::open(&graph_uri(&b.three, t)).await.unwrap();
    let session = Session::from_defaults(Arc::new(db), SessionSettings::default());
    let row = r#"{"type":"Item","data":{"key":"n:intruder","kind":"n","ty":"Doc","live":true,"body":"{}"}}"#;
    let err = session
        .load_as("main", None, row, LoadMode::Merge, Some("test"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("writer fenced"), "{err}");

    assert_eq!(a.resolve(&ctx, &Ref::main()).await.unwrap(), first.id);
    assert_eq!(
        a.log(&ctx, &Ref::main(), 10)
            .await
            .unwrap()
            .iter()
            .map(|c| c.id.clone())
            .collect::<Vec<_>>(),
        vec![first.id.clone(), root.id.clone()]
    );
    let second = a
        .commit(&ctx, &BranchName::main(), None, put(&node()), meta(2))
        .await
        .unwrap();
    assert_eq!(second.parents, vec![first.id]);
    assert_eq!(a.fence_retries(), 0);
}

/// Reading never claims: a store that only reads leaves the epoch where it was, so a claim by
/// someone else is the first. The first write of a store is what claims.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_handle_that_only_reads_does_not_claim() {
    let b = bucket("reader");
    let t = TenantId::new();
    let ctx = ctx_of(t);
    let a = open(&b.one).await;
    a.create_graph(&ctx, meta(0)).await.unwrap();
    let n = node();
    let first = a
        .commit(&ctx, &BranchName::main(), None, put(&n), meta(1))
        .await
        .unwrap();
    // `a` claimed to write: epoch 1. A raw engine handle claiming now takes epoch 2.
    let raw = Omnigraph::open(&graph_uri(&b.three, t)).await.unwrap();
    assert_eq!(raw.claim_branch_writer("main").await.unwrap(), 2);

    // A reader on another name: reads, resolves, searches. It must not claim (that would be
    // epoch 3 for the next raw claim, and it would fence the raw handle).
    let r = open(&b.two).await;
    assert_eq!(r.resolve(&ctx, &Ref::main()).await.unwrap(), first.id);
    assert_eq!(
        r.get_node(&ctx, &Ref::main(), n.id).await.unwrap(),
        Some(n.clone())
    );
    r.log(&ctx, &Ref::main(), 10).await.unwrap();
    assert_eq!(raw.claim_branch_writer("main").await.unwrap(), 2);

    // Its first write claims, and then the raw handle is behind it.
    r.commit(&ctx, &BranchName::main(), None, put(&node()), meta(2))
        .await
        .unwrap();
    assert_eq!(raw.claim_branch_writer("main").await.unwrap(), 4);
}

/// What a reader sees of another process's commit. Both stores have written (so both hold a
/// claim at some point); `a` commits X; `b` reads. Before spec 0117 every read probed the branch
/// (two HEADs of the next manifest version) and so saw X; the claim must not take that away, or a
/// person who saves through one server process and reads through another would not see the save.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claiming_handle_reads_what_another_process_committed() {
    let b = bucket("fresh-reads");
    let (a, c) = (open(&b.one).await, open(&b.two).await);
    let ctx = ctx_of(TenantId::new());
    a.create_graph(&ctx, meta(0)).await.unwrap();
    let main = BranchName::main();
    a.commit(&ctx, &main, None, put(&node()), meta(1))
        .await
        .unwrap();
    c.commit(&ctx, &main, None, put(&node()), meta(2))
        .await
        .unwrap();
    // `c` holds the claim now and has read nothing since. `a` commits X.
    let x = node();
    let commit_x = a.commit(&ctx, &main, None, put(&x), meta(3)).await.unwrap();
    // `c` reads: the head, the node, the type, the commit and the log all show X.
    assert_eq!(c.resolve(&ctx, &Ref::main()).await.unwrap(), commit_x.id);
    assert_eq!(
        c.get_node(&ctx, &Ref::main(), x.id).await.unwrap(),
        Some(x.clone())
    );
    let docs = c
        .nodes_by_type(&ctx, &Ref::main(), &TypeName::new("Doc"))
        .await
        .unwrap();
    assert!(docs.iter().any(|n| n.id == x.id), "{} docs", docs.len());
    assert_eq!(c.get_commit(&ctx, &commit_x.id).await.unwrap(), commit_x);
    assert_eq!(c.log(&ctx, &Ref::main(), 10).await.unwrap()[0], commit_x);
    // And again the other way round, with a write in between that `c` must recover from.
    let y = node();
    let commit_y = c.commit(&ctx, &main, None, put(&y), meta(4)).await.unwrap();
    assert_eq!(commit_y.parents, vec![commit_x.id.clone()]);
    assert_eq!(a.get_node(&ctx, &Ref::main(), y.id).await.unwrap(), Some(y));
    assert_eq!(a.resolve(&ctx, &Ref::main()).await.unwrap(), commit_y.id);
}

const DELETE_INDEX: &str = "query drop($k: String) { delete Index where key = $k }";
const ALL_INDEX: &str = "query all() { match { $i: Index } return { $i.key, $i.og, $i.body } }";

/// Rows of the `Index` table of one engine branch, as (key, og, body).
async fn index_rows(session: &Session, branch: &str) -> Vec<(String, String, String)> {
    let r = session
        .query(
            ReadTarget::Branch(branch.to_owned()),
            ALL_INDEX,
            "all",
            &Default::default(),
        )
        .await
        .unwrap();
    let v = r.to_rust_json().unwrap();
    let rows = v
        .as_array()
        .cloned()
        .or_else(|| v.get("rows").and_then(|r| r.as_array().cloned()))
        .unwrap();
    let get = |row: &serde_json::Value, f: &str| {
        row.get(format!("i.{f}"))
            .or_else(|| row.get(f))
            .and_then(|x| x.as_str())
            .unwrap()
            .to_owned()
    };
    rows.iter()
        .map(|r| (get(r, "key"), get(r, "og"), get(r, "body")))
        .collect()
}

/// A bucket written before this change keeps every commit's record on the `ko/index` branch and
/// none in `main`'s `Index` table. The old code is not reachable any more, so the layout is
/// rebuilt from a tenant this code wrote: every record is copied to `ko/index` (the head's from
/// its ledger row, as the old second engine commit would have written it) and removed from
/// `main`. Opening, reading, committing, merging and restarting must all work on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bucket_written_before_this_change_opens_reads_and_writes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap().to_owned();
    let t = TenantId::new();
    let ctx = ctx_of(t);
    let main = BranchName::main();
    let mut made = Vec::new();
    let mut nodes = Vec::new();
    {
        let s = open(&root).await;
        made.push(s.create_graph(&ctx, meta(0)).await.unwrap());
        for i in 1..=5 {
            let n = node();
            made.push(s.commit(&ctx, &main, None, put(&n), meta(i)).await.unwrap());
            nodes.push(n);
        }
        // A branch with a commit of its own, written on the two-commit path as before.
        let br = BranchName::new("topic").unwrap();
        s.create_branch(&ctx, &br, &Ref::main()).await.unwrap();
        let n = node();
        made.push(s.commit(&ctx, &br, None, put(&n), meta(6)).await.unwrap());
        nodes.push(n);
    }

    let uri = graph_uri(&root, t);
    {
        let db = Omnigraph::open(&uri).await.unwrap();
        let session = Session::from_defaults(Arc::new(db), SessionSettings::default());
        let on_main = index_rows(&session, "main").await;
        assert_eq!(on_main.len(), 5, "main's table holds the parents' records");
        // The head of main (the fifth commit) has no row anywhere yet: build its row the way the
        // old second commit did, from the commit record.
        let head = &made[5];
        let og = session.resolve_snapshot("main").await.unwrap();
        let head_row = {
            let body = serde_json::json!({"commit": head, "depth": 5});
            serde_json::json!({"type": "Index", "data": {
                "key": head.id.as_str(), "og": og.as_str(), "body": body.to_string()}})
            .to_string()
        };
        let mut lines: Vec<String> = on_main
            .iter()
            .map(|(k, og, body)| {
                serde_json::json!({"type": "Index", "data": {"key": k, "og": og, "body": body}})
                    .to_string()
            })
            .collect();
        lines.push(head_row);
        session
            .load_as(
                "ko/index",
                None,
                &lines.join("\n"),
                LoadMode::Merge,
                Some("ko:index"),
            )
            .await
            .unwrap();
        // Each delete is an engine commit on `main`; like a compaction it is tagged with the id of
        // the commit it follows, so the head still maps to our commit.
        let tag = format!("ko:{}", head.id);
        for (k, _, _) in &on_main {
            let params = [("k".to_owned(), Literal::String(k.clone()))]
                .into_iter()
                .collect();
            let dropped = session
                .mutate_as("main", DELETE_INDEX, "drop", &params, Some(&tag))
                .await
                .unwrap();
            assert_eq!(dropped.affected_nodes, 1);
        }
        assert!(index_rows(&session, "main").await.is_empty());
        assert!(index_rows(&session, "ko/index").await.len() >= 6);
    }

    for round in 0..2 {
        let s = open(&root).await;
        assert_eq!(
            s.resolve(&ctx, &Ref::main()).await.unwrap(),
            made[5 + round as usize].id
        );
        for c in &made {
            assert_eq!(&s.get_commit(&ctx, &c.id).await.unwrap(), c);
        }
        for n in &nodes[..5] {
            assert_eq!(
                s.get_node(&ctx, &Ref::main(), n.id).await.unwrap(),
                Some(n.clone())
            );
        }
        let next = s
            .commit(&ctx, &main, None, put(&node()), meta(10 + round))
            .await
            .unwrap();
        assert_eq!(next.parents, vec![made[5 + round as usize].id.clone()]);
        made.insert(6 + round as usize, next);
        let log = s.log(&ctx, &Ref::main(), 100).await.unwrap();
        assert_eq!(log.len(), 7 + round as usize);
    }
    // The topic branch merges into main on the old layout too.
    let s = open(&root).await;
    let br = BranchName::new("topic").unwrap();
    match s.merge(&ctx, &br, &main, &[], meta(20)).await.unwrap() {
        MergeOutcome::Merged(_) | MergeOutcome::FastForward(_) => {}
        other => panic!("{other:?}"),
    }
}

/// Merges into `main` (fast-forward and three-way) and commits on branches all leave records a
/// fresh process finds: nothing is lost with the head's record, which exists only in its ledger
/// row until the next commit on `main`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_record_is_found_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap().to_owned();
    let ctx = ctx_of(TenantId::new());
    let main = BranchName::main();
    let mut all: Vec<Commit> = Vec::new();
    {
        let s = open(&root).await;
        all.push(s.create_graph(&ctx, meta(0)).await.unwrap());
        all.push(
            s.commit(&ctx, &main, None, put(&node()), meta(1))
                .await
                .unwrap(),
        );
        let ff = BranchName::new("ff").unwrap();
        s.create_branch(&ctx, &ff, &Ref::main()).await.unwrap();
        all.push(
            s.commit(&ctx, &ff, None, put(&node()), meta(2))
                .await
                .unwrap(),
        );
        // Fast-forward main to the branch.
        assert!(matches!(
            s.merge(&ctx, &ff, &main, &[], meta(3)).await.unwrap(),
            MergeOutcome::FastForward(_)
        ));
        // Diverge, then a three-way merge.
        let side = BranchName::new("side").unwrap();
        s.create_branch(&ctx, &side, &Ref::main()).await.unwrap();
        all.push(
            s.commit(&ctx, &side, None, put(&node()), meta(4))
                .await
                .unwrap(),
        );
        all.push(
            s.commit(&ctx, &main, None, put(&node()), meta(5))
                .await
                .unwrap(),
        );
        match s.merge(&ctx, &side, &main, &[], meta(6)).await.unwrap() {
            MergeOutcome::Merged(c) => all.push(c),
            other => panic!("{other:?}"),
        }
    }
    let s = open(&root).await;
    for c in &all {
        assert_eq!(&s.get_commit(&ctx, &c.id).await.unwrap(), c);
    }
    let head = s.resolve(&ctx, &Ref::main()).await.unwrap();
    assert_eq!(head, all.last().unwrap().id);
    let log = s.log(&ctx, &Ref::main(), 100).await.unwrap();
    // The first-parent chain of main: the merge, the commit before it on main, the
    // fast-forwarded commit, the first commit and the root; not the side branch's commit.
    let ids: Vec<_> = log.iter().map(|c| c.id.clone()).collect();
    let want: Vec<_> = [5, 4, 2, 1, 0].iter().map(|i| all[*i].id.clone()).collect();
    assert_eq!(ids, want);
    // Writing after the restart carries the head's record forward.
    let next = s
        .commit(&ctx, &main, None, put(&node()), meta(7))
        .await
        .unwrap();
    assert_eq!(next.parents, vec![head]);
}
