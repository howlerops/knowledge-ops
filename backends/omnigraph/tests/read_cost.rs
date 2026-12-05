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
    assert_eq!(store.edges_from(ctx, at, a.id, None).await.unwrap().len(), 1);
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
    if std::env::var("KO_COST_DETAIL").is_ok() {
        round(&store, &ctx, &at, &a).await;
        let m = mark();
        store.get_node(&ctx, &at, a.id).await.unwrap();
        eprintln!("get_node {:?}", since(m));
        for (m, k) in REQUESTS.lock().unwrap()[m..].iter() { eprintln!("   {m} {k}"); }
        let m = mark();
        store.resolve(&ctx, &at).await.unwrap();
        eprintln!("resolve {:?}", since(m));
        for (m, k) in REQUESTS.lock().unwrap()[m..].iter() { eprintln!("   {m} {k}"); }
    }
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
}
