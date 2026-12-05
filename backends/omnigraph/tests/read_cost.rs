//! Spec 0086: what a read costs on an object-store root.
//!
//! Garage showed 4 to 6 seconds per read of a nearly empty workspace because every read
//! opened its tables cold over the network. These tests run the engine on its in-memory
//! simulated bucket and count the requests it receives: a repeated read must cost no more
//! than the first warm one, and it must never grow with the number of reads.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, Edge, Node, NodeId, Region, TenantCtx, TenantId, TypeName,
};
use ko_store::{ChangeSet, Ref, Store};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use omnigraph_storage::simulated_bucket::{BucketNames, Provider, SimulatedBucket};
use serde_json::json;

/// Every request the bucket saw: (method, key). One test at a time may count: the log is
/// process-wide, so the tests of this file take `SERIAL`.
static REQUESTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn observe(method: &'static str, key: &str) {
    REQUESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((method.to_owned(), key.to_owned()));
}

fn mark() -> usize {
    REQUESTS.lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// Requests since `from`, by method.
fn since(from: usize) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for (m, _) in REQUESTS.lock().unwrap_or_else(|e| e.into_inner())[from..].iter() {
        *out.entry(m.clone()).or_default() += 1;
    }
    out
}

fn total(from: usize) -> usize {
    since(from).values().sum()
}

fn reads(from: usize) -> usize {
    REQUESTS.lock().unwrap_or_else(|e| e.into_inner())[from..]
        .iter()
        .filter(|(m, _)| !matches!(m.as_str(), "create" | "cas" | "put" | "delete"))
        .count()
}

struct Bucket {
    root: String,
    _sim: std::sync::Arc<SimulatedBucket>,
    _names: BucketNames,
}

fn bucket(test: &str) -> Bucket {
    let sim = SimulatedBucket::with_request_observer(Provider::S3, Some(observe));
    let name = format!("ko-cost-{test}");
    let names = sim.answer_to(&[&name]).unwrap();
    Bucket {
        root: format!("s3://{name}/kb"),
        _sim: sim,
        _names: names,
    }
}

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

fn node(ty: &str, text: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: [("t".to_owned(), json!(text))].into_iter().collect(),
        labels: Default::default(),
        scopes: Default::default(),
    }
}

fn cs(f: impl FnOnce(&mut ChangeSet)) -> ChangeSet {
    let mut c = ChangeSet::new();
    f(&mut c);
    c
}

/// One round of the reads a request makes: a point read, a listing, edges both ways, the
/// head and a commit record.
async fn round(store: &OmnigraphStore, ctx: &TenantCtx, at: &Ref, a: &Node) {
    assert!(store.get_node(ctx, at, a.id).await.unwrap().is_some());
    assert_eq!(
        store
            .nodes_by_type(ctx, at, &TypeName::new("Doc"))
            .await
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        store.edges_from(ctx, at, a.id, None).await.unwrap().len(),
        1
    );
    assert_eq!(store.edges_to(ctx, at, a.id, None).await.unwrap().len(), 0);
    let head = store.resolve(ctx, at).await.unwrap();
    store.get_commit(ctx, &head).await.unwrap();
}

async fn seeded(b: &Bucket) -> (OmnigraphStore, TenantCtx, Node) {
    let store = OmnigraphStore::open(OmnigraphConfig::new(b.root.clone()))
        .await
        .unwrap();
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    let (a, b2, c) = (node("Doc", "a"), node("Doc", "b"), node("Doc", "c"));
    let e = Edge::new("about", a.id, b2.id);
    store
        .commit(
            &ctx,
            &BranchName::main(),
            None,
            cs(|s| {
                s.put_node(a.clone())
                    .put_node(b2.clone())
                    .put_node(c.clone())
                    .put_edge(e.clone());
            }),
            meta(1),
        )
        .await
        .unwrap();
    (store, ctx, a)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_reads_cost_the_same_and_do_not_grow() {
    let _one = SERIAL.lock().await;
    let b = bucket("repeat");
    let (store, ctx, a) = seeded(&b).await;
    let at = Ref::main();
    let mut costs = Vec::new();
    for _ in 0..8 {
        let m = mark();
        round(&store, &ctx, &at, &a).await;
        costs.push((total(m), reads(m), since(m)));
    }
    for (i, c) in costs.iter().enumerate() {
        eprintln!("round {i}: {} requests ({} reads) {:?}", c.0, c.1, c.2);
    }
    let first_warm = costs[1].0;
    let last = costs[7].0;
    assert!(
        last <= first_warm,
        "request count grows with the number of reads: {costs:?}"
    );
    // Once a commit has been read, reading it again touches no table data: all that is left
    // is the freshness probe of the branch head (a HEAD of the next manifest version).
    for (i, c) in costs.iter().enumerate().skip(1) {
        assert_eq!(
            c.2.get("get").copied().unwrap_or(0),
            0,
            "round {i} read table data again: {costs:?}"
        );
    }
    // The cold first round is far cheaper than it was when every read opened its tables
    // (75 requests for this round on the engine at the pinned revision).
    assert!(costs[0].0 < 40, "first round cost {} requests", costs[0].0);
}

/// Reads at a pinned commit (what a `View` does) cost the same as reads at a branch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reads_at_a_commit_do_not_reopen_tables() {
    let _one = SERIAL.lock().await;
    let b = bucket("commit");
    let (store, ctx, a) = seeded(&b).await;
    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
    let at = Ref::Commit(head);
    round(&store, &ctx, &at, &a).await;
    let m = mark();
    for _ in 0..10 {
        round(&store, &ctx, &at, &a).await;
    }
    let n = since(m);
    assert_eq!(n.get("get").copied().unwrap_or(0), 0, "{n:?}");
}

/// A write by this process is visible to the next read at the branch; a commit pinned before
/// it still reads the old state (the cache is by commit, so neither goes stale).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_is_visible_to_the_next_read_and_the_old_commit_is_unchanged() {
    let _one = SERIAL.lock().await;
    let b = bucket("fresh");
    let (store, ctx, a) = seeded(&b).await;
    let before = store.resolve(&ctx, &Ref::main()).await.unwrap();
    round(&store, &ctx, &Ref::main(), &a).await;
    round(&store, &ctx, &Ref::Commit(before.clone()), &a).await;
    let doc = TypeName::new("Doc");
    for i in 0..3 {
        let extra = node("Doc", &format!("extra{i}"));
        store
            .commit(
                &ctx,
                &BranchName::main(),
                None,
                cs(|s| {
                    s.put_node(extra.clone());
                }),
                meta(10 + i),
            )
            .await
            .unwrap();
        // The very next read sees it, at the branch and at the new head.
        let got = store.get_node(&ctx, &Ref::main(), extra.id).await.unwrap();
        assert_eq!(got.map(|n| n.id), Some(extra.id));
        let n = store.nodes_by_type(&ctx, &Ref::main(), &doc).await.unwrap();
        assert_eq!(n.len(), 4 + i as usize);
        let now = store.resolve(&ctx, &Ref::main()).await.unwrap();
        assert_ne!(now, before);
        let n = store
            .nodes_by_type(&ctx, &Ref::Commit(now), &doc)
            .await
            .unwrap();
        assert_eq!(n.len(), 4 + i as usize);
        // The old commit reads as it did.
        let old = Ref::Commit(before.clone());
        assert_eq!(
            store.nodes_by_type(&ctx, &old, &doc).await.unwrap().len(),
            3
        );
        assert!(
            store
                .get_node(&ctx, &old, extra.id)
                .await
                .unwrap()
                .is_none()
        );
    }
    // A delete is visible at once too.
    let gone = node("Doc", "gone");
    for change in [true, false] {
        store
            .commit(
                &ctx,
                &BranchName::main(),
                None,
                cs(|s| {
                    if change {
                        s.put_node(gone.clone());
                    } else {
                        s.delete_node(gone.id);
                    }
                }),
                meta(30 + i64::from(change)),
            )
            .await
            .unwrap();
        let there = store.get_node(&ctx, &Ref::main(), gone.id).await.unwrap();
        assert_eq!(there.is_some(), change);
    }
}

/// Tenants never share a cache entry: the same reads on two tenants of one store see only
/// their own data, however warm the other is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tenants_do_not_share_reads() {
    let _one = SERIAL.lock().await;
    let b = bucket("tenants");
    let (store, ctx, a) = seeded(&b).await;
    round(&store, &ctx, &Ref::main(), &a).await;
    let other = ctx_of(TenantId::new());
    store.create_graph(&other, meta(0)).await.unwrap();
    assert!(
        store
            .get_node(&other, &Ref::main(), a.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .nodes_by_type(&other, &Ref::main(), &TypeName::new("Doc"))
            .await
            .unwrap()
            .is_empty()
    );
    round(&store, &ctx, &Ref::main(), &a).await;
}

/// A purge replaces the generation: a read of a commit that was warm before the purge shows
/// the rewritten text after it, never the cached original.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_invalidates_what_was_cached() {
    use ko_store::{Purge, Replacement};
    let _one = SERIAL.lock().await;
    let b = bucket("purge");
    let store = OmnigraphStore::open(OmnigraphConfig::new(b.root.clone()))
        .await
        .unwrap();
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    let secret = node("Claim", "zebrafish");
    let c1 = store
        .commit(
            &ctx,
            &BranchName::main(),
            None,
            cs(|s| {
                s.put_node(secret.clone());
            }),
            meta(1),
        )
        .await
        .unwrap();
    let mut redacted = secret.clone();
    redacted.props.insert("t".to_owned(), json!("[erased]"));
    let c2 = store
        .commit(
            &ctx,
            &BranchName::main(),
            None,
            cs(|s| {
                s.put_node(redacted.clone());
            }),
            meta(2),
        )
        .await
        .unwrap();
    let text = |n: Option<Node>| n.map(|n| n.props["t"].to_string());
    let old = Ref::Commit(c1.id.clone());
    for _ in 0..3 {
        assert_eq!(
            text(store.get_node(&ctx, &old, secret.id).await.unwrap()),
            Some("\"zebrafish\"".to_owned())
        );
    }
    let mut purge = Purge::new(c2.id.clone());
    purge.nodes.insert(
        secret.id,
        Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
    );
    let done = store.purge_history(&ctx, &purge).await.unwrap();
    assert!(done.versions >= 1, "{done:?}");
    for _ in 0..2 {
        assert_eq!(
            text(store.get_node(&ctx, &old, secret.id).await.unwrap()),
            Some("\"[erased]\"".to_owned())
        );
        let all = store
            .nodes_by_type(&ctx, &Ref::main(), &TypeName::new("Claim"))
            .await
            .unwrap();
        assert!(
            all.iter()
                .all(|n| !n.props["t"].to_string().contains("zebrafish"))
        );
    }
}
