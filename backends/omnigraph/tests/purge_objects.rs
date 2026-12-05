//! Spec 0074: purging erased history on an object-store root.
//!
//! The engine opens `s3://<name>/...` roots. Its own test builds (`dst` feature, enabled for
//! this crate's test builds in `Cargo.toml`) answer a bucket name registered through
//! `omnigraph_storage::simulated_bucket` from memory: `object_store`'s `InMemory` store behind
//! the engine's real S3 code path (URI mapping, Lance's object-store layer, conditional
//! manifest commits). No network, no emulator process. What it does not show: real S3 or R2
//! request semantics, latency, partial failures, `DeleteObjects` batching and its 1000-key
//! limit, or credentials. See ADR 0006, addendum of 2026-12-04.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use chrono::{TimeZone, Utc};
use futures::TryStreamExt;
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, EdgeId, LabelSet, Node, NodeId, Region,
    TenantCtx, TenantId, TypeName,
};
use ko_store::{
    ChangeSet, Commit, MemoryStore, MergeOutcome, Purge, Ref, Replacement, Store, VersionPurge,
};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore, PurgeStep};
use object_store::path::Path as KeyPath;
use object_store::{ObjectStore, ObjectStoreExt};
use omnigraph_storage::simulated_bucket::{BucketNames, Provider, SimulatedBucket};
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
    ids: [NodeId; 5],
    eids: [EdgeId; 2],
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
async fn build(
    store: &dyn Store,
    ctx: &TenantCtx,
    ids: &[NodeId; 5],
    eids: &[EdgeId; 2],
) -> History {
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
    let mut e = Edge::new("about", a.id, c.id);
    e.id = eids[0];
    let mut e2 = Edge::new("knows", c.id, d.id);
    e2.id = eids[1];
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
        ids: *ids,
        eids: *eids,
    }
}

fn eids() -> [EdgeId; 2] {
    [EdgeId::new(), EdgeId::new()]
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

/// The same ids and ops as `h` on a fresh `MemoryStore`, purged.
async fn rebuild_memory(mem: &MemoryStore, h: &History) -> History {
    let hm = build(mem, &h.ctx, &h.ids, &h.eids).await;
    mem.purge_history(&hm.ctx, &hm.purge).await.unwrap();
    hm
}

// ---- the simulated bucket -----------------------------------------------------------------

/// Every request the buckets of this process saw: (method, key). Tenant ids are unique per
/// test, so a test filters by its own tenant.
static REQUESTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn observe(method: &'static str, key: &str) {
    REQUESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((method.to_owned(), key.to_owned()));
}

/// Writes (`create`, `cas`, `put`) to keys under `tenant` that are not engine data files.
fn pointer_writes(tenant: TenantId) -> Vec<(String, String)> {
    REQUESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(m, k)| {
            matches!(m.as_str(), "create" | "cas" | "put")
                && k.contains(&tenant.to_string())
                && k.ends_with("graph.current")
        })
        .cloned()
        .collect()
}

struct Bucket {
    sim: Arc<SimulatedBucket>,
    root: String,
    _names: BucketNames,
}

/// A fresh bucket that answers to a name unique to the test.
fn bucket(test: &str) -> Bucket {
    let sim = SimulatedBucket::with_request_observer(Provider::S3, Some(observe));
    let name = format!("ko-purge-{test}");
    let names = sim.answer_to(&[&name]).unwrap();
    Bucket {
        sim,
        root: format!("s3://{name}/kb"),
        _names: names,
    }
}

async fn open(b: &Bucket) -> OmnigraphStore {
    OmnigraphStore::open(OmnigraphConfig::new(b.root.clone()))
        .await
        .unwrap()
}

/// The key prefix of a tenant inside the bucket.
fn prefix(ctx: &TenantCtx) -> KeyPath {
    KeyPath::from(format!("kb/{}", ctx.tenant()))
}

/// Every object under the tenant's prefix, read in full.
async fn objects(b: &Bucket, ctx: &TenantCtx) -> BTreeMap<String, Vec<u8>> {
    let metas: Vec<_> = b.sim.list(Some(&prefix(ctx))).try_collect().await.unwrap();
    let mut out = BTreeMap::new();
    for m in metas {
        let bytes = b
            .sim
            .get(&m.location)
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap()
            .to_vec();
        out.insert(m.location.to_string(), bytes);
    }
    out
}

fn contains(hay: &[u8], needle: &str) -> bool {
    let n = needle.as_bytes();
    hay.windows(n.len()).any(|w| w == n)
}

/// The objects whose key or bytes hold `needle`.
fn holding(all: &BTreeMap<String, Vec<u8>>, needle: &str) -> Vec<String> {
    all.iter()
        .filter(|(k, v)| k.contains(needle) || contains(v, needle))
        .map(|(k, _)| k.clone())
        .collect()
}

/// The generation directories (and the pointer) under a tenant, by name.
fn entries(all: &BTreeMap<String, Vec<u8>>, ctx: &TenantCtx) -> Vec<String> {
    let p = format!("kb/{}/", ctx.tenant());
    let names: std::collections::BTreeSet<String> = all
        .keys()
        .map(|k| {
            k.strip_prefix(&p)
                .unwrap_or(k)
                .split('/')
                .next()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    names.into_iter().collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_on_an_object_store_root_leaves_none_of_the_text_in_any_object() {
    let b = bucket("scan");
    let store = open(&b).await;
    let ctx = ctx_of(TenantId::new());
    let h = build(&store, &ctx, &ids(), &eids()).await;

    // Another tenant with the same text, to be left alone.
    let other = ctx_of(TenantId::new());
    store.create_graph(&other, meta(0)).await.unwrap();
    commit(&store, &other, "main", 1, |s| {
        s.put_node(node("Claim", &[("statement", json!(SECRET))]));
    })
    .await;
    let other_before = objects(&b, &other).await;
    assert!(!holding(&other_before, SECRET).is_empty(), "fixture");

    let before = objects(&b, &ctx).await;
    assert!(
        !holding(&before, SECRET).is_empty(),
        "fixture: the text is in the bucket before the purge"
    );
    assert_eq!(entries(&before, &ctx), ["graph.omni"]);

    let done = store.purge_history(&ctx, &h.purge).await.unwrap();
    assert!(done.versions >= 5, "{done:?}");
    assert!(done.commits.contains(&h.commits[1].id), "{done:?}");
    assert!(!done.commits.contains(&h.before), "{done:?}");

    // The acceptance test: no object under the tenant's prefix, read in full, holds the text.
    let after = objects(&b, &ctx).await;
    let left = holding(&after, SECRET);
    assert!(left.is_empty(), "text left in {left:?}");
    assert_eq!(
        entries(&after, &ctx),
        ["graph.current", "graph.omni.g1"],
        "only the new generation and the pointer remain"
    );
    let ptr = &after[&format!("kb/{}/graph.current", ctx.tenant())];
    assert!(ptr.starts_with(b"graph.omni.g1\n"), "{ptr:?}");
    // Other tenants are byte-for-byte untouched.
    assert_eq!(objects(&b, &other).await, other_before);

    // The history is the one MemoryStore gives after the same purge.
    let mem = MemoryStore::new();
    let hm = rebuild_memory(&mem, &h).await;
    assert_eq!(fingerprint(&store, &h).await, fingerprint(&mem, &hm).await);
    assert_eq!(
        store.redacted_commits(&ctx).await.unwrap(),
        done.commits.clone()
    );
    // Idempotent, and work continues on every branch.
    let again = store.purge_history(&ctx, &h.purge).await.unwrap();
    assert_eq!(again.versions, 0);
    commit(&store, &ctx, "main", 20, |s| {
        s.put_node(node("Doc", &[("t", json!("after"))]));
    })
    .await;
    commit(&store, &ctx, "side", 21, |s| {
        s.put_node(node("Doc", &[("t", json!("after on side"))]));
    })
    .await;
    assert!(holding(&objects(&b, &ctx).await, SECRET).is_empty());

    // A restart (a new store over the same bucket) keeps everything.
    let restarted = open(&b).await;
    assert_eq!(
        restarted.redacted_commits(&ctx).await.unwrap(),
        done.commits
    );
    let c1 = Ref::Commit(h.commits[1].id.clone());
    let claims = restarted
        .nodes_by_type(&ctx, &c1, &TypeName::new("Claim"))
        .await
        .unwrap();
    assert_eq!(claims[0].props["statement"], json!("[erased]"));
    // A second purge round moves to the next generation and removes the previous one.
    let second = {
        let mut p = Purge::new(h.before.clone());
        p.nodes.insert(
            h.ids[2],
            Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
        );
        p
    };
    let again = restarted.purge_history(&ctx, &second).await.unwrap();
    assert!(again.versions > 0, "{again:?}");
    assert_eq!(
        entries(&objects(&b, &ctx).await, &ctx),
        ["graph.current", "graph.omni.g2"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_stopped_at_each_step_recovers_on_an_object_store_root() {
    use PurgeStep::*;
    for (step, rolled_forward) in [(Built, false), (Switched, true), (OldRemoved, true)] {
        let b = bucket(&format!("step-{step:?}").to_lowercase());
        let ctx = ctx_of(TenantId::new());
        let store = open(&b).await;
        let h = build(&store, &ctx, &ids(), &eids()).await;
        let before = fingerprint(&store, &h).await;

        store.fail_purge_after(Some(step));
        assert!(
            store.purge_history(&ctx, &h.purge).await.is_err(),
            "{step:?}: the hook must fail the purge"
        );
        // The bucket is as a crash would leave it.
        let crashed = entries(&objects(&b, &ctx).await, &ctx);
        match step {
            Built => assert_eq!(crashed, ["graph.omni", "graph.omni.g1"]),
            Switched => assert_eq!(crashed, ["graph.current", "graph.omni", "graph.omni.g1"]),
            OldRemoved => assert_eq!(crashed, ["graph.current", "graph.omni.g1"]),
        }

        // A restart is a new store over the same bucket; opening the graph recovers.
        let restarted = open(&b).await;
        assert!(
            restarted.graph_exists(&ctx).await.unwrap(),
            "{step:?}: neither graph survived"
        );
        let after = objects(&b, &ctx).await;
        assert_eq!(
            entries(&after, &ctx).len(),
            if rolled_forward { 2 } else { 1 },
            "{step:?}: {:?}",
            entries(&after, &ctx)
        );
        let found = holding(&after, SECRET);
        if rolled_forward {
            assert!(found.is_empty(), "{step:?}: text left in {found:?}");
            let mem = MemoryStore::new();
            let hm = rebuild_memory(&mem, &h).await;
            assert_eq!(
                fingerprint(&restarted, &h).await,
                fingerprint(&mem, &hm).await,
                "{step:?}"
            );
            assert_eq!(
                restarted.redacted_commits(&ctx).await.unwrap(),
                mem.redacted_commits(&ctx).await.unwrap(),
                "{step:?}"
            );
        } else {
            // Stopped before the pointer write: the old graph, unchanged, half-built
            // generation gone, and the purge can run again.
            assert!(!found.is_empty(), "{step:?}: fixture");
            assert_eq!(entries(&after, &ctx), ["graph.omni"], "{step:?}");
            assert_eq!(fingerprint(&restarted, &h).await, before, "{step:?}");
            assert!(restarted.redacted_commits(&ctx).await.unwrap().is_empty());
            restarted.purge_history(&ctx, &h.purge).await.unwrap();
            assert!(
                holding(&objects(&b, &ctx).await, SECRET).is_empty(),
                "{step:?}: retry"
            );
        }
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

/// The store that failed mid-purge is itself usable afterwards, not only after a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_store_recovers_on_an_object_store_root() {
    let b = bucket("same-store");
    let ctx = ctx_of(TenantId::new());
    let store = open(&b).await;
    let h = build(&store, &ctx, &ids(), &eids()).await;
    store.fail_purge_after(Some(PurgeStep::Switched));
    assert!(store.purge_history(&ctx, &h.purge).await.is_err());
    assert!(store.graph_exists(&ctx).await.unwrap());
    commit(&store, &ctx, "main", 40, |s| {
        s.put_node(node("Doc", &[("t", json!("x"))]));
    })
    .await;
    assert!(holding(&objects(&b, &ctx).await, SECRET).is_empty());
}

/// The pointer is only ever written with a precondition: create when absent, compare-and-swap
/// when present. A plain overwrite would let a second purger replace it silently. (The lost
/// race itself is tested in `src/purge.rs`, where the pointer can be changed in between.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_pointer_switch_is_conditional_or_documented() {
    let b = bucket("cond");
    let ctx = ctx_of(TenantId::new());
    let store = open(&b).await;
    let h = build(&store, &ctx, &ids(), &eids()).await;
    store.purge_history(&ctx, &h.purge).await.unwrap();
    let mut second = Purge::new(h.before.clone());
    second.nodes.insert(
        h.ids[2],
        Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
    );
    store.purge_history(&ctx, &second).await.unwrap();
    let writes: Vec<String> = pointer_writes(ctx.tenant())
        .into_iter()
        .map(|(m, _)| m)
        .collect();
    assert_eq!(
        writes,
        ["create", "cas"],
        "first purge creates the pointer, the second swaps it conditionally"
    );
}

/// Spec 0082: a server that enforces the conditions is not blocked, and the answer is kept
/// (the probe object is written once, not per call). The refusing case needs a server that
/// ignores `If-None-Match`/`If-Match`, which `scripts/real/s3.sh` runs against Garage.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_enforces_conditions_does_not_block_the_purge() {
    let b = bucket("blocked");
    let ctx = ctx_of(TenantId::new());
    let store = open(&b).await;
    let _h = build(&store, &ctx, &ids(), &eids()).await;
    assert_eq!(store.purge_blocked(&ctx).await.unwrap(), None);
    assert_eq!(store.purge_blocked(&ctx).await.unwrap(), None);
}
