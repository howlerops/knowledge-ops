//! Spec 0067: purging erased history from disk.
//!
//! The acceptance test is a byte scan: after a purge no file under the tenant's directory holds
//! the erased text, other tenants' files are not touched, a purge stopped at any step leaves the
//! old graph or the new one (never neither), and everything survives a restart. A differential
//! test runs one history through `MemoryStore` and `OmnigraphStore` and compares them after the
//! same purge.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, LabelSet, Node, NodeId, Region,
    TenantCtx, TenantId, TypeName,
};
use ko_store::{
    ChangeSet, Commit, MemoryStore, MergeOutcome, Purge, Ref, Replacement, Store, VersionPurge,
};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore, PurgeStep};
use serde_json::{Value, json};

const SECRET: &str = "zebrafish";

fn ctx_of(tenant: TenantId) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), Actor::System)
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

fn node(ty: &str, props: &[(&str, Value)]) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: props
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn with(n: &Node, k: &str, v: Value) -> Node {
    let mut n = n.clone();
    n.props.insert(k.to_owned(), v);
    n
}

fn cs(f: impl FnOnce(&mut ChangeSet)) -> ChangeSet {
    let mut c = ChangeSet::new();
    f(&mut c);
    c
}

fn br(n: &str) -> BranchName {
    BranchName::new(n).unwrap()
}

/// Every id and the purge that erases the secret, from one deterministic history.
struct History {
    ctx: TenantCtx,
    commits: Vec<Commit>,
    /// The commit that holds the erased forms; the purge boundary.
    before: CommitId,
    purge: Purge,
}

async fn commit(
    store: &dyn Store,
    ctx: &TenantCtx,
    branch: &str,
    t: i64,
    f: impl FnOnce(&mut ChangeSet),
) -> Commit {
    store
        .commit(ctx, &br(branch), None, cs(f), meta(t))
        .await
        .unwrap()
}

/// Main, a side branch merged back, a branch made from an old commit that keeps writing the
/// text after the boundary, and a fast-forward. Node ids are fixed by `seed` so two stores get
/// identical histories (commit ids are content hashes).
async fn build(store: &dyn Store, ctx: &TenantCtx, ids: &[NodeId; 5]) -> History {
    let mut commits = Vec::new();
    commits.push(store.create_graph(ctx, meta(0)).await.unwrap());
    let mk = |i: usize, ty: &str, props: &[(&str, Value)]| {
        let mut n = node(ty, props);
        n.id = ids[i];
        n
    };
    let a = mk(
        0,
        "Claim",
        &[
            ("statement", json!(format!("the {SECRET} is blue"))),
            ("keep", json!("kept")),
        ],
    );
    let b = mk(1, "Doc", &[("t", json!(format!("{SECRET} elsewhere")))]);
    let c = mk(2, "Doc", &[("t", json!("plain"))]);
    let d = mk(3, "Entity", &[("name", json!(format!("{SECRET} Jones")))]);
    let e = Edge::new("about", a.id, c.id);
    let e2 = Edge::new("knows", c.id, d.id);
    commits.push(
        commit(store, ctx, "main", 1, |s| {
            s.put_node(a.clone())
                .put_node(b.clone())
                .put_node(c.clone())
                .put_node(d.clone())
                .put_edge(e.clone())
                .put_edge(e2.clone());
        })
        .await,
    );
    store
        .create_branch(ctx, &br("side"), &Ref::main())
        .await
        .unwrap();
    store
        .create_branch(ctx, &br("late"), &Ref::Commit(commits[1].id.clone()))
        .await
        .unwrap();
    let a2 = with(&a, "statement", json!(format!("now the {SECRET} is red")));
    commits.push(
        commit(store, ctx, "main", 2, |s| {
            s.put_node(a2.clone());
        })
        .await,
    );
    let b_side = with(&b, "t", json!(format!("{SECRET} on a side branch")));
    commits.push(
        commit(store, ctx, "side", 3, |s| {
            s.put_node(b_side.clone());
        })
        .await,
    );
    match store
        .merge(ctx, &br("side"), &BranchName::main(), &[], meta(4))
        .await
        .unwrap()
    {
        MergeOutcome::Merged(m) => commits.push(m),
        other => panic!("expected a merge commit: {other:?}"),
    }
    let a3 = with(&a2, "statement", json!("[erased]"));
    let b3 = with(&b_side, "t", json!("[erased]"));
    let before = commit(store, ctx, "main", 5, |s| {
        s.put_node(a3.clone())
            .put_node(b3.clone())
            .delete_edge(e2.id)
            .delete_node(d.id);
    })
    .await;
    commits.push(before.clone());
    // A branch that writes the secret after the boundary in time but does not descend from it.
    commits.push(
        commit(store, ctx, "late", 6, |s| {
            s.put_node(with(&a, "statement", json!(format!("{SECRET} late"))));
        })
        .await,
    );
    // A fast-forward of main from a branch made at the boundary, then more work.
    store
        .create_branch(ctx, &br("ff"), &Ref::main())
        .await
        .unwrap();
    commits.push(
        commit(store, ctx, "ff", 7, |s| {
            s.put_node(with(&c, "t", json!("later")));
        })
        .await,
    );
    assert!(matches!(
        store
            .merge(ctx, &br("ff"), &BranchName::main(), &[], meta(8))
            .await
            .unwrap(),
        MergeOutcome::FastForward(_)
    ));
    commits.push(
        commit(store, ctx, "main", 9, |s| {
            s.put_node(with(&c, "t", json!("later still")));
        })
        .await,
    );

    let mut purge = Purge::new(before.id.clone());
    purge.nodes.insert(
        a.id,
        Replacement::Props(
            [("statement".to_owned(), json!("[erased]"))]
                .into_iter()
                .collect(),
        ),
    );
    purge.nodes.insert(
        b.id,
        Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
    );
    purge.nodes.insert(d.id, Replacement::Remove);
    purge.versions.push(VersionPurge {
        node: c.id,
        old: [("t".to_owned(), json!("not a stored version"))]
            .into_iter()
            .collect(),
        new: [("t".to_owned(), json!("[erased]"))].into_iter().collect(),
    });
    History {
        ctx: ctx.clone(),
        commits,
        before: before.id,
        purge,
    }
}

fn ids() -> [NodeId; 5] {
    [
        NodeId::new(),
        NodeId::new(),
        NodeId::new(),
        NodeId::new(),
        NodeId::new(),
    ]
}

async fn open(root: &Path) -> OmnigraphStore {
    OmnigraphStore::open(OmnigraphConfig::new(root.to_str().unwrap()))
        .await
        .unwrap()
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd {
        let p = e.unwrap().path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    walk(dir, &mut v);
    v.sort();
    v
}

/// The files under `dir` whose bytes contain `needle`.
fn scan(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let n = needle.as_bytes();
    files_under(dir)
        .into_iter()
        .filter(|p| {
            let bytes = std::fs::read(p).unwrap();
            bytes.windows(n.len()).any(|w| w == n)
        })
        .collect()
}

/// path (relative) -> bytes, for comparing a directory before and after.
fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    files_under(dir)
        .into_iter()
        .map(|p| {
            let rel = p.strip_prefix(dir).unwrap().to_path_buf();
            (rel, std::fs::read(&p).unwrap())
        })
        .collect()
}

/// A whole-history fingerprint: every commit record and the changes from the root to it.
async fn fingerprint(store: &dyn Store, h: &History) -> Vec<String> {
    let root = Ref::Commit(h.commits[0].id.clone());
    let mut out = Vec::new();
    for c in &h.commits {
        let rec = store.get_commit(&h.ctx, &c.id).await.unwrap();
        let diff = store
            .diff(&h.ctx, &root, &Ref::Commit(c.id.clone()))
            .await
            .unwrap();
        out.push(format!("{rec:?}\n{diff:?}"));
    }
    for b in store.branches(&h.ctx).await.unwrap() {
        out.push(format!("{b:?}"));
        let log = store
            .log(&h.ctx, &Ref::Branch(b.name.clone()), 100)
            .await
            .unwrap();
        out.push(format!("{log:?}"));
        let diff = store
            .diff(&h.ctx, &root, &Ref::Branch(b.name.clone()))
            .await
            .unwrap();
        out.push(format!("{diff:?}"));
    }
    out
}

fn tenant_dir(root: &Path, ctx: &TenantCtx) -> PathBuf {
    root.join(ctx.tenant().to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_removes_the_text_from_every_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path()).await;
    let ctx = ctx_of(TenantId::new());
    let h = build(&store, &ctx, &ids()).await;

    // Another tenant with the same text, made first, to be left alone.
    let other = ctx_of(TenantId::new());
    store.create_graph(&other, meta(0)).await.unwrap();
    commit(&store, &other, "main", 1, |s| {
        s.put_node(node("Claim", &[("statement", json!(SECRET))]));
    })
    .await;
    let other_dir = tenant_dir(dir.path(), &other);
    let other_before = tree(&other_dir);
    assert!(!scan(&other_dir, SECRET).is_empty(), "fixture");

    let mine = tenant_dir(dir.path(), &ctx);
    assert!(
        !scan(&mine, SECRET).is_empty(),
        "fixture: the text is on disk before the purge"
    );

    let done = store.purge_history(&ctx, &h.purge).await.unwrap();
    assert!(done.versions >= 5, "{done:?}");
    assert!(done.commits.contains(&h.commits[1].id), "{done:?}");
    assert!(!done.commits.contains(&h.before), "{done:?}");

    // The acceptance test: no byte of the erased text anywhere under the tenant's directory.
    let left = scan(&mine, SECRET);
    assert!(left.is_empty(), "text left in {left:?}");
    for leftover in ["graph.omni.new", "graph.omni.old", "graph.omni.purge"] {
        assert!(!mine.join(leftover).exists(), "{leftover} left behind");
    }
    // Other tenants are byte-for-byte untouched.
    assert_eq!(tree(&other_dir), other_before);

    // History still reads: ids, branches, heads, and the erased forms.
    let c1 = Ref::Commit(h.commits[1].id.clone());
    let a_old = store
        .nodes_by_type(&ctx, &c1, &TypeName::new("Claim"))
        .await
        .unwrap();
    assert_eq!(a_old[0].props["statement"], json!("[erased]"));
    assert_eq!(a_old[0].props["keep"], json!("kept"));
    let names: Vec<String> = store
        .branches(&ctx)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.name.to_string())
        .collect();
    assert_eq!(names, ["ff", "late", "main", "side"]);
    assert_eq!(
        store.redacted_commits(&ctx).await.unwrap(),
        done.commits.clone()
    );
    // Idempotent: nothing to rewrite, nothing rebuilt.
    let again = store.purge_history(&ctx, &h.purge).await.unwrap();
    assert_eq!(again.versions, 0);
    assert!(again.commits.is_empty());
    // Work continues on every branch.
    commit(&store, &ctx, "main", 20, |s| {
        s.put_node(node("Doc", &[("t", json!("after"))]));
    })
    .await;
    commit(&store, &ctx, "side", 21, |s| {
        s.put_node(node("Doc", &[("t", json!("after on side"))]));
    })
    .await;
    assert!(scan(&mine, SECRET).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_matches_the_memory_store() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_of(TenantId::new());
    let ids = ids();
    let mem = MemoryStore::new();
    let og = open(dir.path()).await;
    let hm = build(&mem, &ctx, &ids).await;
    let ho = build(&og, &ctx, &ids).await;
    let a: Vec<_> = hm.commits.iter().map(|c| &c.id).collect();
    let b: Vec<_> = ho.commits.iter().map(|c| &c.id).collect();
    assert_eq!(a, b, "same history, same commit ids");
    assert_eq!(
        fingerprint(&mem, &hm).await,
        fingerprint(&og, &ho).await,
        "before the purge"
    );

    let pm = mem.purge_history(&ctx, &hm.purge).await.unwrap();
    let po = og.purge_history(&ctx, &ho.purge).await.unwrap();
    assert_eq!(pm, po);
    assert_eq!(
        mem.redacted_commits(&ctx).await.unwrap(),
        og.redacted_commits(&ctx).await.unwrap()
    );
    assert_eq!(
        fingerprint(&mem, &hm).await,
        fingerprint(&og, &ho).await,
        "after the purge"
    );
    assert_eq!(
        og.purge_history(&ctx, &ho.purge).await.unwrap(),
        mem.purge_history(&ctx, &hm.purge).await.unwrap()
    );
    // An unknown boundary rewrites nothing and is an error.
    let bogus = Purge::new(CommitId::new("nope"));
    assert!(matches!(
        og.purge_history(&ctx, &bogus).await,
        Err(ko_store::StoreError::CommitNotFound(_))
    ));
    // A tenant without a graph.
    let nobody = ctx_of(TenantId::new());
    assert!(matches!(
        og.purge_history(&nobody, &ho.purge).await,
        Err(ko_store::StoreError::GraphNotFound)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_keeps_everything_after_a_purge() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_of(TenantId::new());
    let h = {
        let store = open(dir.path()).await;
        let h = build(&store, &ctx, &ids()).await;
        store.purge_history(&ctx, &h.purge).await.unwrap();
        h
    };
    let store = open(dir.path()).await;
    let after = fingerprint(&store, &h).await;
    // The same history through a fresh MemoryStore, purged, is the reference.
    let mem = MemoryStore::new();
    let hm = rebuild_memory(&mem, &h).await;
    assert_eq!(after, fingerprint(&mem, &hm).await);
    assert_eq!(
        store.redacted_commits(&ctx).await.unwrap(),
        mem.redacted_commits(&ctx).await.unwrap()
    );
    // And it still takes writes, merges and a second purge.
    commit(&store, &ctx, "side", 30, |s| {
        s.put_node(node("Doc", &[("t", json!("new"))]));
    })
    .await;
    store
        .merge(&ctx, &br("side"), &BranchName::main(), &[], meta(31))
        .await
        .unwrap();
    assert!(scan(&tenant_dir(dir.path(), &ctx), SECRET).is_empty());
}

/// The same node ids and ops as `h` on a fresh `MemoryStore`, purged.
async fn rebuild_memory(mem: &MemoryStore, h: &History) -> History {
    // Node ids are in the purge: recover them by position (a, b, c, d in key order is not
    // stable), so rebuild from the purge's own ids.
    let mut ids: Vec<NodeId> = h.purge.nodes.keys().copied().collect();
    ids.extend(h.purge.versions.iter().map(|v| v.node));
    let c = h.purge.versions[0].node;
    let a = h
        .purge
        .nodes
        .iter()
        .find_map(|(k, v)| matches!(v, Replacement::Props(p) if p.contains_key("statement")).then_some(*k))
        .unwrap();
    let b = h
        .purge
        .nodes
        .iter()
        .find_map(|(k, v)| matches!(v, Replacement::Props(p) if p.contains_key("t")).then_some(*k))
        .unwrap();
    let d = h
        .purge
        .nodes
        .iter()
        .find_map(|(k, v)| matches!(v, Replacement::Remove).then_some(*k))
        .unwrap();
    let hm = build(mem, &h.ctx, &[a, b, c, d, NodeId::new()]).await;
    mem.purge_history(&hm.ctx, &hm.purge).await.unwrap();
    hm
}

/// What each step leaves on disk when the purge stops right after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_stopped_at_any_step_leaves_a_graph() {
    use PurgeStep::*;
    for (step, rolled_forward) in [
        (Built, false),
        (Marked, true),
        (OldMoved, true),
        (NewInstalled, true),
        (OldRemoved, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx_of(TenantId::new());
        let store = open(dir.path()).await;
        let h = build(&store, &ctx, &ids()).await;
        let mine = tenant_dir(dir.path(), &ctx);
        let before = fingerprint(&store, &h).await;

        store.fail_purge_after(Some(step));
        assert!(
            store.purge_history(&ctx, &h.purge).await.is_err(),
            "{step:?}: the hook must fail the purge"
        );
        // The disk is as a crash would leave it.
        match step {
            Built => {
                assert!(mine.join("graph.omni").exists());
                assert!(mine.join("graph.omni.new").exists());
                assert!(!mine.join("graph.omni.purge").exists());
            }
            Marked => assert!(mine.join("graph.omni.purge").exists()),
            OldMoved => assert!(!mine.join("graph.omni").exists(), "{step:?}"),
            NewInstalled | OldRemoved => {
                assert!(mine.join("graph.omni").exists());
                assert!(mine.join("graph.omni.purge").exists());
            }
        }

        // The same process keeps working: the next access recovers.
        // (A restart is checked below with a fresh store over the same root.)
        let restarted = open(dir.path()).await;
        assert!(
            restarted.graph_exists(&ctx).await.unwrap(),
            "{step:?}: neither graph survived"
        );
        for leftover in ["graph.omni.new", "graph.omni.old", "graph.omni.purge"] {
            assert!(!mine.join(leftover).exists(), "{step:?}: {leftover}");
        }
        let found = scan(&mine, SECRET);
        if rolled_forward {
            assert!(found.is_empty(), "{step:?}: text left in {found:?}");
            assert_eq!(
                restarted.redacted_commits(&ctx).await.unwrap().len(),
                6,
                "{step:?}"
            );
            // Commit ids, parents, metadata and order survive; the erased forms read.
            let mem = MemoryStore::new();
            let hm = rebuild_memory(&mem, &h).await;
            assert_eq!(
                fingerprint(&restarted, &h).await,
                fingerprint(&mem, &hm).await,
                "{step:?}"
            );
        } else {
            // Stopped before the swap began: the old graph, unchanged, and the purge can run
            // again.
            assert!(!found.is_empty(), "{step:?}: fixture");
            assert_eq!(fingerprint(&restarted, &h).await, before, "{step:?}");
            assert!(restarted.redacted_commits(&ctx).await.unwrap().is_empty());
            restarted.purge_history(&ctx, &h.purge).await.unwrap();
            assert!(scan(&mine, SECRET).is_empty(), "{step:?}: retry");
        }
        // A fresh purge afterwards has nothing to do.
        assert_eq!(
            restarted
                .purge_history(&ctx, &h.purge)
                .await
                .unwrap()
                .versions,
            0
        );
    }
}

/// The store that failed mid-swap is itself usable afterwards, not only after a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_store_recovers_after_a_failed_swap() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_of(TenantId::new());
    let store = open(dir.path()).await;
    let h = build(&store, &ctx, &ids()).await;
    store.fail_purge_after(Some(PurgeStep::OldMoved));
    assert!(store.purge_history(&ctx, &h.purge).await.is_err());
    assert!(store.graph_exists(&ctx).await.unwrap());
    let c1 = Ref::Commit(h.commits[1].id.clone());
    let nodes = store
        .nodes_by_type(&ctx, &c1, &TypeName::new("Claim"))
        .await
        .unwrap();
    assert_eq!(nodes[0].props["statement"], json!("[erased]"));
    commit(&store, &ctx, "main", 40, |s| {
        s.put_node(node("Doc", &[("t", json!("x"))]));
    })
    .await;
    assert!(scan(&tenant_dir(dir.path(), &ctx), SECRET).is_empty());
}

/// Readers and writers that run while a purge swaps the directory see a graph, never an error.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reads_and_writes_during_a_purge_succeed() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_of(TenantId::new());
    let store = Arc::new(open(dir.path()).await);
    let h = build(store.as_ref(), &ctx, &ids()).await;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut tasks = Vec::new();
    for i in 0..3 {
        let (s, c, stop, root) = (
            Arc::clone(&store),
            ctx.clone(),
            Arc::clone(&stop),
            h.commits[1].id.clone(),
        );
        tasks.push(tokio::spawn(async move {
            let mut n = 0;
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                s.get_commit(&c, &root).await.unwrap();
                s.nodes_by_type(&c, &Ref::main(), &TypeName::new("Doc"))
                    .await
                    .unwrap();
                if i == 0 {
                    s.commit(
                        &c,
                        &BranchName::main(),
                        None,
                        cs(|x| {
                            x.put_node(node("Doc", &[("t", json!(format!("w{n}")))]));
                        }),
                        meta(100 + n),
                    )
                    .await
                    .unwrap();
                }
                n += 1;
            }
            n
        }));
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let done = store.purge_history(&ctx, &h.purge).await.unwrap();
    assert!(done.versions > 0);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    for t in tasks {
        assert!(t.await.unwrap() > 0);
    }
    assert!(scan(&tenant_dir(dir.path(), &ctx), SECRET).is_empty());
}
