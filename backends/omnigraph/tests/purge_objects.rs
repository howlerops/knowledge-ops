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
use std::time::Duration;

use chrono::{TimeZone, Utc};
use futures::TryStreamExt;
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, EdgeId, LabelSet, Node, NodeId, Region,
    TenantCtx, TenantId, TypeName,
};
use ko_store::{
    ChangeSet, Commit, MemoryStore, MergeOutcome, Purge, Ref, Replacement, Store, VersionPurge,
};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore, PurgeHook, PurgeHookPoint, PurgeStep};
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

/// A store whose builds count as abandoned as soon as another attempt looks at them.
async fn open_sweeping(b: &Bucket) -> OmnigraphStore {
    let mut config = OmnigraphConfig::new(b.root.clone());
    config.abandoned_after = Duration::ZERO;
    OmnigraphStore::open(config).await.unwrap()
}

/// The pointer's first line: the live generation's name.
fn live_name(all: &BTreeMap<String, Vec<u8>>, ctx: &TenantCtx) -> String {
    let ptr = &all[&format!("kb/{}/graph.current", ctx.tenant())];
    String::from_utf8(ptr.clone())
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_owned()
}

/// Whether `name` is a generation made by an attempt of generation number `n`.
fn is_attempt_of(name: &str, n: u64) -> bool {
    name.strip_prefix(&format!("graph.omni.g{n}."))
        .is_some_and(|id| !id.is_empty() && !id.contains('.'))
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
    // Spec 0088: the new generation is named by its attempt (`graph.omni.g1.<id>`); no marker
    // and no other generation is left.
    let g1 = live_name(&after, &ctx);
    assert!(is_attempt_of(&g1, 1), "{g1}");
    assert_eq!(
        entries(&after, &ctx),
        ["graph.current", g1.as_str()],
        "only the new generation and the pointer remain"
    );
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
    let last = objects(&b, &ctx).await;
    let g2 = live_name(&last, &ctx);
    assert!(is_attempt_of(&g2, 2), "{g2}");
    assert_ne!(g1, g2);
    assert_eq!(entries(&last, &ctx), ["graph.current", g2.as_str()]);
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
        // (the attempt's name carries an id: a leftover marker is `graph.attempts`)
        let shown: Vec<&str> = crashed
            .iter()
            .map(|n| {
                if n.starts_with("graph.omni.g1.") {
                    "g1"
                } else {
                    n.as_str()
                }
            })
            .collect();
        match step {
            Built => assert_eq!(shown, ["graph.attempts", "graph.omni", "g1"]),
            Switched => assert_eq!(
                shown,
                ["graph.attempts", "graph.current", "graph.omni", "g1"]
            ),
            OldRemoved => assert_eq!(shown, ["graph.current", "g1"]),
        }

        // A restart is a new store over the same bucket; opening the graph recovers. A build
        // stopped before the switch is only swept once its marker is old: this store takes
        // every other build for abandoned (the default store leaves a young one alone, see
        // `an_abandoned_build_is_swept_only_when_old`).
        let restarted = open_sweeping(&b).await;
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

// ---- spec 0088: purgers that overlap --------------------------------------------------------

/// A small tenant: its first commit holds the secret, a purge erases it.
struct Tiny {
    ctx: TenantCtx,
    claim: Node,
    first: CommitId,
    purge: Purge,
}

async fn seed_tiny(store: &OmnigraphStore) -> Tiny {
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    let claim = node(
        "Claim",
        &[("statement", json!(format!("the {SECRET} is blue")))],
    );
    let doc = node("Doc", &[("t", json!("plain"))]);
    commit(store, &ctx, "main", 1, |s| {
        s.put_node(claim.clone()).put_node(doc.clone());
    })
    .await;
    let first = store.resolve(&ctx, &Ref::main()).await.unwrap();
    let erased = with(&claim, "statement", json!("[erased]"));
    commit(store, &ctx, "main", 2, |s| {
        s.put_node(erased.clone());
    })
    .await;
    let before = store.resolve(&ctx, &Ref::main()).await.unwrap();
    let mut purge = Purge::new(before);
    purge.nodes.insert(
        claim.id,
        Replacement::Props(
            [("statement".to_owned(), json!("[erased]"))]
                .into_iter()
                .collect(),
        ),
    );
    Tiny {
        ctx,
        claim,
        first,
        purge,
    }
}

/// What a purge must leave: the pointer names the one generation that is left (no other
/// generation, no marker), the text is in no object, and a store that took no part reads it in
/// full and accepts work.
async fn assert_survivor(b: &Bucket, t: &Tiny, what: &str) -> String {
    let all = objects(b, &t.ctx).await;
    let live = live_name(&all, &t.ctx);
    assert!(live.starts_with("graph.omni.g"), "{what}: {live}");
    assert_eq!(
        entries(&all, &t.ctx),
        ["graph.current", live.as_str()],
        "{what}"
    );
    let left = holding(&all, SECRET);
    assert!(left.is_empty(), "{what}: text left in {left:?}");
    let reader = open(b).await;
    let claims = reader
        .nodes_by_type(
            &t.ctx,
            &Ref::Commit(t.first.clone()),
            &TypeName::new("Claim"),
        )
        .await
        .unwrap();
    assert_eq!(claims.len(), 1, "{what}");
    assert_eq!(claims[0].props["statement"], json!("[erased]"), "{what}");
    assert!(
        reader
            .get_node(&t.ctx, &Ref::main(), t.claim.id)
            .await
            .unwrap()
            .is_some(),
        "{what}"
    );
    let docs = reader
        .nodes_by_type(&t.ctx, &Ref::main(), &TypeName::new("Doc"))
        .await
        .unwrap();
    assert_eq!(docs.len(), 1, "{what}");
    commit(&reader, &t.ctx, "main", 9, |s| {
        s.put_node(node("Doc", &[("t", json!("after"))]));
    })
    .await;
    live
}

/// The requests of this tenant after its pointer was last written, as (method, key relative to
/// the tenant).
fn requests_after_the_pointer(tenant: TenantId) -> Vec<(String, String)> {
    let all = REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
    let own = format!("kb/{tenant}/");
    let mine: Vec<(String, String)> = all
        .iter()
        .filter_map(|(m, k)| k.strip_prefix(&own).map(|r| (m.clone(), r.to_owned())))
        .collect();
    let last = mine
        .iter()
        .rposition(|(m, k)| matches!(m.as_str(), "create" | "cas") && k == "graph.current")
        .unwrap_or(0);
    mine[last..].to_vec()
}

/// What a purger tells the scheduler: it stands at `point` and waits for the answer.
enum Ev {
    At(
        usize,
        PurgeHookPoint,
        tokio::sync::oneshot::Sender<Result<(), String>>,
    ),
    Done(usize),
}

/// One purger's hook: reports every point to the scheduler and waits to be let through (or
/// failed there).
fn scripted(who: usize, tx: tokio::sync::mpsc::UnboundedSender<Ev>) -> PurgeHook {
    Arc::new(move |point, _name| {
        let tx = tx.clone();
        Box::pin(async move {
            let (grant, answer) = tokio::sync::oneshot::channel();
            let _ = tx.send(Ev::At(who, point, grant));
            answer.await.unwrap_or(Ok(()))
        })
    })
}

enum St {
    NotStarted,
    Waiting(
        PurgeHookPoint,
        tokio::sync::oneshot::Sender<Result<(), String>>,
    ),
    Running,
    Finished,
}

/// Two purgers of one tenant on two stores, driven one segment at a time: a purger's segments
/// are start..Chosen, ..Built, ..Switched, ..Cleaned and ..finish, and `schedule` names who
/// runs next. Nothing runs concurrently, so a schedule is one exact interleaving.
struct Duel {
    stores: [Arc<OmnigraphStore>; 2],
    ctx: TenantCtx,
    purge: Purge,
    rx: tokio::sync::mpsc::UnboundedReceiver<Ev>,
    tx: tokio::sync::mpsc::UnboundedSender<Ev>,
    st: [St; 2],
    jobs: [Option<tokio::task::JoinHandle<Result<ko_store::Purged, ko_store::StoreError>>>; 2],
    /// Points at which a purger is failed instead of let through.
    fail: Vec<(usize, PurgeHookPoint)>,
    /// The generation name each purger built under.
    names: Arc<Mutex<[Option<String>; 2]>>,
}

impl Duel {
    fn new(stores: [Arc<OmnigraphStore>; 2], t: &Tiny) -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let names = Arc::new(Mutex::new([None, None]));
        for (who, store) in stores.iter().enumerate() {
            let inner = scripted(who, tx.clone());
            let names = Arc::clone(&names);
            store.set_purge_hook(Some(Arc::new(move |point, name| {
                if point == PurgeHookPoint::Chosen {
                    names.lock().unwrap()[who] = Some(name.clone());
                }
                inner(point, name)
            })));
        }
        Self {
            stores,
            ctx: t.ctx.clone(),
            purge: t.purge.clone(),
            rx,
            tx,
            st: [St::NotStarted, St::NotStarted],
            jobs: [None, None],
            fail: Vec::new(),
            names,
        }
    }

    /// Runs `who` to its next point (or to its end).
    async fn step(&mut self, who: usize) {
        match std::mem::replace(&mut self.st[who], St::Running) {
            St::NotStarted => {
                let store = Arc::clone(&self.stores[who]);
                let (ctx, purge, tx) = (self.ctx.clone(), self.purge.clone(), self.tx.clone());
                self.jobs[who] = Some(tokio::spawn(async move {
                    let r = store.purge_history(&ctx, &purge).await;
                    let _ = tx.send(Ev::Done(who));
                    r
                }));
            }
            St::Waiting(point, grant) => {
                let answer = if self.fail.contains(&(who, point)) {
                    Err("injected".to_owned())
                } else {
                    Ok(())
                };
                let _ = grant.send(answer);
            }
            St::Running => unreachable!("a purger runs only while the scheduler waits for it"),
            St::Finished => {
                self.st[who] = St::Finished;
                return;
            }
        }
        while matches!(self.st[who], St::Running) {
            match self.rx.recv().await.unwrap() {
                Ev::At(w, point, grant) => self.st[w] = St::Waiting(point, grant),
                Ev::Done(w) => self.st[w] = St::Finished,
            }
        }
    }

    async fn run(
        mut self,
        schedule: &[usize],
    ) -> (
        [Result<ko_store::Purged, ko_store::StoreError>; 2],
        [Option<String>; 2],
    ) {
        for &who in schedule {
            self.step(who).await;
        }
        // Let every purger that started run on to its end; one that never started stays so.
        for _ in 0..6 {
            for who in 0..2 {
                if !matches!(self.st[who], St::NotStarted) {
                    self.step(who).await;
                }
            }
        }
        let mut out = Vec::new();
        for job in &mut self.jobs {
            out.push(match job.take() {
                Some(j) => j.await.unwrap(),
                None => Err(ko_store::StoreError::Backend("not started".to_owned())),
            });
        }
        let b = out.pop().unwrap();
        let a = out.pop().unwrap();
        let names = self.names.lock().unwrap().clone();
        for store in &self.stores {
            store.set_purge_hook(None);
        }
        ([a, b], names)
    }
}

/// Every way two purgers' five segments can interleave (252 of them).
fn schedules() -> Vec<Vec<usize>> {
    fn go(a: usize, b: usize, cur: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if a == 0 && b == 0 {
            out.push(cur.clone());
            return;
        }
        if a > 0 {
            cur.push(0);
            go(a - 1, b, cur, out);
            cur.pop();
        }
        if b > 0 {
            cur.push(1);
            go(a, b - 1, cur, out);
            cur.pop();
        }
    }
    let mut out = Vec::new();
    go(5, 5, &mut Vec::new(), &mut out);
    out
}

fn lost_race(r: &Result<ko_store::Purged, ko_store::StoreError>) -> bool {
    matches!(r, Err(ko_store::StoreError::Backend(m)) if m.contains("another writer won"))
}

/// The outcome every purger may have: it won (rewrote versions), had nothing left to rewrite,
/// or lost the race. Returns the winner, which must be exactly one.
fn winner_of(results: &[Result<ko_store::Purged, ko_store::StoreError>; 2], what: &str) -> usize {
    let mut winners = Vec::new();
    for (who, r) in results.iter().enumerate() {
        match r {
            Ok(p) if p.versions > 0 => winners.push(who),
            Ok(_) => {}
            Err(_) if lost_race(r) => {}
            Err(e) => panic!("{what}: purger {who}: unexpected {e:?}"),
        }
    }
    assert_eq!(winners.len(), 1, "{what}: winners {winners:?}: {results:?}");
    winners[0]
}

/// Every interleaving of two purgers: exactly one wins, the other loses the race or has nothing
/// to do, the pointer names the winner's own generation, which is the only one left and is
/// complete, and nothing of the winner's is deleted after the switch except what it replaced.
/// (Four buckets with a pair of stores each share the 252 schedules, to run in parallel.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_purgers_in_every_interleaving_leave_one_complete_generation() {
    const LANES: usize = 4;
    let all = schedules();
    assert_eq!(all.len(), 252);
    let mut jobs = Vec::new();
    for lane in 0..LANES {
        let mine: Vec<(usize, Vec<usize>)> = all
            .iter()
            .cloned()
            .enumerate()
            .filter(|(i, _)| i % LANES == lane)
            .collect();
        jobs.push(tokio::spawn(async move {
            let b = bucket(&format!("every-interleaving-{lane}"));
            let a = Arc::new(open(&b).await);
            let c = Arc::new(open(&b).await);
            let mut outcomes = std::collections::BTreeSet::new();
            for (i, schedule) in mine {
                let what = format!("schedule {i} {schedule:?}");
                let t = seed_tiny(&a).await;
                // The second store has the tenant open, as a second server process would.
                assert!(c.graph_exists(&t.ctx).await.unwrap());
                let _ = c.get_node(&t.ctx, &Ref::main(), t.claim.id).await.unwrap();
                let (results, names) = Duel::new([Arc::clone(&a), Arc::clone(&c)], &t)
                    .run(&schedule)
                    .await;
                let winner = winner_of(&results, &what);
                let live = assert_survivor(&b, &t, &what).await;
                if let Some(own) = &names[winner] {
                    assert_eq!(&live, own, "{what}: the pointer names the winner's build");
                }
                // After the switch nothing under the live generation or the pointer was deleted.
                for (m, k) in requests_after_the_pointer(t.ctx.tenant()) {
                    assert!(
                        !(m == "delete"
                            && (k == "graph.current" || k.starts_with(&format!("{live}/")))),
                        "{what}: deleted {k}"
                    );
                }
                outcomes.insert(match &results[1 - winner] {
                    Ok(_) => "nothing to do",
                    Err(_) => "lost the race",
                });
            }
            outcomes
        }));
    }
    let mut seen = std::collections::BTreeSet::new();
    for j in jobs {
        seen.extend(j.await.unwrap());
    }
    // Both outcomes of the loser happen across the schedules.
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        ["lost the race", "nothing to do"]
    );
}

/// The loser reaches the swap after the winner switched and cleaned up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_loser_never_deletes_the_live_generation() {
    let b = bucket("loser-swap");
    let (x, y) = (Arc::new(open(&b).await), Arc::new(open(&b).await));
    let t = seed_tiny(&x).await;
    assert!(y.graph_exists(&t.ctx).await.unwrap());
    // 0 = x, 1 = y. Both start and build; x switches and cleans up completely; y then tries.
    let schedule = [0, 1, 0, 1, 0, 0, 0, 0, 1, 1, 1];
    let (results, names) = Duel::new([x, y], &t).run(&schedule).await;
    assert!(
        results[0].as_ref().is_ok_and(|p| p.versions > 0),
        "{results:?}"
    );
    assert!(lost_race(&results[1]), "{results:?}");
    let live = assert_survivor(&b, &t, "loser at the swap").await;
    assert_eq!(Some(live.clone()), names[0]);
    assert_ne!(names[0], names[1], "two attempts, two names");
    for (m, k) in requests_after_the_pointer(t.ctx.tenant()) {
        assert!(
            !(m == "delete" && (k == "graph.current" || k.starts_with(&format!("{live}/")))),
            "deleted {k} of the live generation"
        );
    }
}

/// The loser's build breaks after the winner switched, once because the generation it reads is
/// gone and once because it is failed right before its swap: both end as the lost race.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_loser_that_fails_its_build_after_the_winner_switched_deletes_only_its_own() {
    for (fail, label) in [
        (false, "its source is gone"),
        (true, "failed before the swap"),
    ] {
        let b = bucket(&format!("loser-build-{fail}"));
        let (x, y) = (Arc::new(open(&b).await), Arc::new(open(&b).await));
        let t = seed_tiny(&x).await;
        assert!(y.graph_exists(&t.ctx).await.unwrap());
        // y starts (reaches Chosen, builds nothing yet); x runs to the end; y goes on.
        let schedule = [1, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1];
        let mut duel = Duel::new([Arc::clone(&x), Arc::clone(&y)], &t);
        if fail {
            duel.fail.push((1, PurgeHookPoint::Built));
        }
        let (results, names) = duel.run(&schedule).await;
        assert!(
            results[0].as_ref().is_ok_and(|p| p.versions > 0),
            "{label}: {results:?}"
        );
        assert!(lost_race(&results[1]), "{label}: {results:?}");
        let live = assert_survivor(&b, &t, label).await;
        assert_eq!(Some(live), names[0], "{label}");
        // The loser reads on: its store dropped the stale handle.
        assert!(y.graph_exists(&t.ctx).await.unwrap(), "{label}");
        assert!(
            y.get_node(&t.ctx, &Ref::main(), t.claim.id)
                .await
                .unwrap()
                .is_some(),
            "{label}"
        );
    }
}

/// A purge that fails before the switch while nobody else moved the pointer is a plain
/// failure: its own build is gone, the old graph untouched, and the error is its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_that_fails_alone_removes_its_own_build_and_says_why() {
    let b = bucket("fail-alone");
    let x = Arc::new(open(&b).await);
    let y = Arc::new(open(&b).await);
    let t = seed_tiny(&x).await;
    let mut duel = Duel::new([Arc::clone(&x), y], &t);
    duel.fail.push((0, PurgeHookPoint::Built));
    let (results, _) = duel.run(&[0, 0, 0, 0]).await;
    let y = open(&b).await;
    match &results[0] {
        Err(ko_store::StoreError::Backend(m)) => assert!(m.contains("injected"), "{m}"),
        other => panic!("{other:?}"),
    }
    let all = objects(&b, &t.ctx).await;
    assert_eq!(entries(&all, &t.ctx), ["graph.omni"], "only the old graph");
    // The next purge (nobody fails it) then does the job.
    assert!(y.purge_history(&t.ctx, &t.purge).await.unwrap().versions > 0);
    assert_survivor(&b, &t, "after the retry").await;
}

/// Real concurrency, many rounds: two purgers released together, no hooks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_purgers_released_together_never_collide() {
    const ROUNDS: usize = 16;
    let b = bucket("together");
    let (x, y) = (Arc::new(open(&b).await), Arc::new(open(&b).await));
    for round in 0..ROUNDS {
        let t = seed_tiny(&x).await;
        assert!(y.graph_exists(&t.ctx).await.unwrap());
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let go = |store: Arc<OmnigraphStore>| {
            let (ctx, purge, barrier) = (t.ctx.clone(), t.purge.clone(), Arc::clone(&barrier));
            tokio::spawn(async move {
                barrier.wait().await;
                store.purge_history(&ctx, &purge).await
            })
        };
        let (ra, rb) = tokio::join!(go(Arc::clone(&x)), go(Arc::clone(&y)));
        let results = [ra.unwrap(), rb.unwrap()];
        let what = format!("round {round}");
        winner_of(&results, &what);
        assert_survivor(&b, &t, &what).await;
        // Both stores read the survivor.
        for store in [&x, &y] {
            let claims = store
                .nodes_by_type(
                    &t.ctx,
                    &Ref::Commit(t.first.clone()),
                    &TypeName::new("Claim"),
                )
                .await
                .unwrap();
            assert_eq!(claims[0].props["statement"], json!("[erased]"), "{what}");
        }
    }
}

/// A build left by a purge that died: a purge started later leaves it alone while it is young
/// (it may be in progress), and a sweep removes it once the marker is older than the limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_abandoned_build_is_swept_only_when_old() {
    let b = bucket("abandoned");
    let crashed = open(&b).await;
    let t = seed_tiny(&crashed).await;
    crashed.fail_purge_after(Some(PurgeStep::Built));
    assert!(crashed.purge_history(&t.ctx, &t.purge).await.is_err());
    let before = objects(&b, &t.ctx).await;
    let dead: Vec<String> = entries(&before, &t.ctx)
        .into_iter()
        .filter(|n| n.starts_with("graph.omni.g1."))
        .collect();
    assert_eq!(dead.len(), 1, "the build the crashed purge left");
    let dead = dead[0].clone();
    assert!(entries(&before, &t.ctx).contains(&"graph.attempts".to_owned()));

    // A third purge, with the default limit: the young build is not touched, before, during
    // or after, although it has the number of the generation this purge makes.
    let third = open(&b).await;
    assert!(
        third.graph_exists(&t.ctx).await.unwrap(),
        "an open sweeps too"
    );
    assert!(entries(&objects(&b, &t.ctx).await, &t.ctx).contains(&dead));
    let done = third.purge_history(&t.ctx, &t.purge).await.unwrap();
    assert!(done.versions > 0);
    let mid = objects(&b, &t.ctx).await;
    let live = live_name(&mid, &t.ctx);
    assert_ne!(live, dead);
    assert!(
        entries(&mid, &t.ctx).contains(&dead),
        "the young build survives a purge: {:?}",
        entries(&mid, &t.ctx)
    );
    assert!(
        mid.keys()
            .any(|k| k.starts_with(&format!("kb/{}/graph.attempts/{dead}", t.ctx.tenant()))),
        "its marker too"
    );
    // The same purge again finds nothing to rewrite and leaves it alone as well.
    third.purge_history(&t.ctx, &t.purge).await.unwrap();
    assert!(entries(&objects(&b, &t.ctx).await, &t.ctx).contains(&dead));

    // A store that takes every build for abandoned (the limit is injectable) sweeps it, and
    // only it: the live generation and the pointer stay.
    let sweeper = open_sweeping(&b).await;
    assert!(sweeper.graph_exists(&t.ctx).await.unwrap());
    let after = objects(&b, &t.ctx).await;
    assert_eq!(
        entries(&after, &t.ctx),
        ["graph.current", live.as_str()],
        "{:?}",
        entries(&after, &t.ctx)
    );
    assert_survivor(&b, &t, "after the sweep").await;
}

/// Roots made before spec 0088: no pointer, or a pointer naming `graph.omni.g<N>` (with the
/// second line spec 0087 wrote and no `retired` line). The roots are made for real: a store
/// that names its builds as it did then purges once, and its pointer is rewritten in the old
/// form. A current store opens them, reads them, and its next purge moves on from them, leaving
/// only a name of the new kind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_style_pointer_still_opens() {
    let b = bucket("old-style");
    let old = open(&b).await;
    let t = seed_tiny(&old).await;
    // No pointer at all: `graph.omni`, every root before the first purge.
    let fresh = open(&b).await;
    assert!(fresh.graph_exists(&t.ctx).await.unwrap());
    assert_eq!(entries(&objects(&b, &t.ctx).await, &t.ctx), ["graph.omni"]);

    old.use_legacy_generation_names(true);
    old.purge_history(&t.ctx, &t.purge).await.unwrap();
    let key = KeyPath::from(format!("kb/{}/graph.current", t.ctx.tenant()));
    assert_eq!(
        live_name(&objects(&b, &t.ctx).await, &t.ctx),
        "graph.omni.g1"
    );
    // The pointer as spec 0087 wrote it.
    b.sim
        .put(&key, "graph.omni.g1\nan-old-attempt\n".to_owned().into())
        .await
        .unwrap();

    let reopened = open(&b).await;
    assert!(reopened.graph_exists(&t.ctx).await.unwrap());
    let claims = reopened
        .nodes_by_type(
            &t.ctx,
            &Ref::Commit(t.first.clone()),
            &TypeName::new("Claim"),
        )
        .await
        .unwrap();
    assert_eq!(claims[0].props["statement"], json!("[erased]"));
    // Work continues, a later purge moves on from `graph.omni.g1` to a name of the new kind
    // (generation 2), deletes the old-style generation and leaves nothing else.
    let again = node("Doc", &[("t", json!(format!("{SECRET} again")))]);
    commit(&reopened, &t.ctx, "main", 3, |s| {
        s.put_node(again.clone());
    })
    .await;
    let erased = with(&again, "t", json!("[erased]"));
    commit(&reopened, &t.ctx, "main", 4, |s| {
        s.put_node(erased.clone());
    })
    .await;
    let mut second = Purge::new(reopened.resolve(&t.ctx, &Ref::main()).await.unwrap());
    second.nodes.insert(
        again.id,
        Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
    );
    assert!(
        !holding(&objects(&b, &t.ctx).await, SECRET).is_empty(),
        "fixture"
    );
    assert!(
        reopened
            .purge_history(&t.ctx, &second)
            .await
            .unwrap()
            .versions
            > 0
    );
    let all = objects(&b, &t.ctx).await;
    let live = live_name(&all, &t.ctx);
    assert!(is_attempt_of(&live, 2), "{live}");
    assert_eq!(entries(&all, &t.ctx), ["graph.current", live.as_str()]);
    assert!(holding(&all, SECRET).is_empty());
    let last = open(&b).await;
    assert!(last.graph_exists(&t.ctx).await.unwrap());
    assert_eq!(
        last.nodes_by_type(&t.ctx, &Ref::main(), &TypeName::new("Doc"))
            .await
            .unwrap()
            .len(),
        2
    );
}
