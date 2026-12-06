//! Spec 0115 (spike): what one `Store::commit` costs on an object-store root, by request kind
//! and by purpose, counted on the engine's simulated bucket.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use chrono::{TimeZone, Utc};
use futures::TryStreamExt;
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, Edge, Node, NodeId, Region, TenantCtx, TenantId, TypeName,
};
use ko_store::{ChangeSet, Store};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use object_store::ObjectStore;
use omnigraph_storage::simulated_bucket::{BucketNames, Provider, SimulatedBucket};
use serde_json::json;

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

fn log_since(from: usize) -> Vec<(String, String)> {
    REQUESTS.lock().unwrap_or_else(|e| e.into_inner())[from..].to_vec()
}

struct Bucket {
    root: String,
    sim: std::sync::Arc<SimulatedBucket>,
    _names: BucketNames,
}

fn bucket(test: &str) -> Bucket {
    let sim = SimulatedBucket::with_request_observer(Provider::S3, Some(observe));
    let name = format!("ko-wcost-{test}");
    let names = sim.answer_to(&[&name]).unwrap();
    Bucket {
        root: format!("s3://{name}/kb"),
        sim,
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

async fn commit_nodes(store: &OmnigraphStore, ctx: &TenantCtx, n: usize, s: i64) {
    let mut c = ChangeSet::new();
    for i in 0..n {
        c.put_node(node("Doc", &format!("doc {s} {i} lorem ipsum dolor sit amet")));
    }
    store
        .commit(ctx, &BranchName::main(), None, c, meta(s))
        .await
        .unwrap();
}

async fn sizes(b: &Bucket) -> BTreeMap<String, usize> {
    let m = mark();
    let mut out = BTreeMap::new();
    let metas: Vec<_> = b.sim.list(None).try_collect().await.unwrap();
    for o in metas {
        out.insert(o.location.to_string(), o.size as usize);
    }
    let _ = m;
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dump() {
    let _one = SERIAL.lock().await;
    let b = bucket("dump");
    let store = OmnigraphStore::open(OmnigraphConfig::new(b.root.clone()))
        .await
        .unwrap();
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    for i in 1..=5 {
        commit_nodes(&store, &ctx, 1, i).await;
    }
    let _ = Edge::new("about", NodeId::new(), NodeId::new());
    let _ = ChangeSet::new();
    let before = sizes(&b).await;
    let m = mark();
    commit_nodes(&store, &ctx, 1, 100).await;
    let log = log_since(m);
    for (meth, k) in &log {
        eprintln!("REQ {meth} {k}");
    }
    let after = sizes(&b).await;
    for (k, v) in &after {
        if before.get(k) != Some(v) {
            eprintln!("OBJ {k} {v}");
        }
    }
}
