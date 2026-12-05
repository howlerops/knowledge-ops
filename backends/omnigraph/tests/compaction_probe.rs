//! Spec 0092 experiment: does the engine's `optimize` (Lance compaction) remove the
//! one-request-per-commit growth, and what does it do to our commit tags?
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Mutex;

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, Node, NodeId, Region, TenantCtx, TenantId, TypeName,
};
use ko_store::{ChangeSet, Ref, Store};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use omnigraph::db::{Omnigraph, OptimizeRequest};
use omnigraph_storage::simulated_bucket::{BucketNames, Provider, SimulatedBucket};
use serde_json::json;

static REQUESTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn observe(method: &'static str, key: &str) {
    REQUESTS
        .lock()
        .unwrap()
        .push((method.to_owned(), key.to_owned()));
}

fn mark() -> usize {
    REQUESTS.lock().unwrap().len()
}

fn since(from: usize) -> (usize, usize) {
    let r = REQUESTS.lock().unwrap();
    let all = r[from..].len();
    let gets = r[from..].iter().filter(|(m, _)| m == "get").count();
    (all, gets)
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

fn node(text: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Claim"),
        props: [("t".to_owned(), json!(text))].into_iter().collect(),
        labels: Default::default(),
        scopes: Default::default(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn probe() {
    let sim = SimulatedBucket::with_request_observer(Provider::S3, Some(observe));
    let _names: BucketNames = sim.answer_to(&["ko-probe"]).unwrap();
    let root = "s3://ko-probe/kb".to_owned();
    let store = OmnigraphStore::open(OmnigraphConfig::new(root.clone()))
        .await
        .unwrap();
    let tenant = TenantId::new();
    let ctx = TenantCtx::new(tenant, Region::new("us-east"), Actor::System);
    store.create_graph(&ctx, meta(0)).await.unwrap();
    let mut first = None;
    let mut ids = Vec::new();
    let mut commits = Vec::new();
    for i in 0..300 {
        let mut cs = ChangeSet::new();
        for j in 0..10 {
            let n = node(&format!("claim {i} {j} payment terms"));
            ids.push(n.id);
            cs.put_node(n);
        }
        let c = store
            .commit(&ctx, &BranchName::main(), None, cs, meta(i + 1))
            .await
            .unwrap();
        commits.push(c.id.clone());
        if first.is_none() {
            first = Some(ids[0]);
        }
    }
    let target = ids[ids.len() - 1];
    let old = commits[100].clone();
    let old_node = ids[1005];
    let head_before = store.resolve(&ctx, &Ref::main()).await.unwrap();

    async fn measure(label: &str, root: &str, ctx: &TenantCtx, target: NodeId, old: &ko_kernel::CommitId, old_node: NodeId) {
        let s2 = OmnigraphStore::open(OmnigraphConfig::new(root.to_owned()))
            .await
            .unwrap();
        let m = mark();
        let r = s2.get_node(ctx, &Ref::main(), target).await.unwrap();
        assert!(r.is_some());
        eprintln!("{label}: cold handle first get_node: {:?}", since(m));
        let m = mark();
        s2.get_node(ctx, &Ref::main(), target).await.unwrap();
        eprintln!("{label}: repeat get_node: {:?}", since(m));
        let m = mark();
        let r = s2
            .get_node(ctx, &Ref::Commit(old.clone()), old_node)
            .await
            .unwrap();
        assert!(r.is_some(), "old commit read lost its node");
        eprintln!("{label}: old commit get_node: {:?}", since(m));
        let m = mark();
        s2.search_text(ctx, &Ref::main(), "payment", None, 5)
            .await
            .unwrap();
        eprintln!("{label}: search: {:?}", since(m));
    }
    measure("before optimize", &root, &ctx, target, &old, old_node).await;

    // optimize on a separate engine handle on the same graph
    let uri = format!("{root}/{tenant}/graph.omni");
    let db = Omnigraph::open(&uri).await.unwrap();
    let tag = format!("ko:{head_before}");
    let m = mark();
    let rep = db
        .optimize_as(Some(&tag), OptimizeRequest::default())
        .await
        .unwrap();
    eprintln!("optimize took {:?} requests; published {:?}", since(m), rep.graph_commit_id);
    for d in &rep.datasets {
        eprintln!(
            "  {} {:?} removed {} added {}",
            d.type_key, d.outcome, d.fragments_removed, d.fragments_added
        );
    }
    drop(db);
    measure("after optimize", &root, &ctx, target, &old, old_node).await;

    // head, tags and log still fine
    let s3 = OmnigraphStore::open(OmnigraphConfig::new(root.clone()))
        .await
        .unwrap();
    let head_after = s3.resolve(&ctx, &Ref::main()).await.unwrap();
    assert_eq!(head_before, head_after);
    let log = s3.log(&ctx, &Ref::main(), 1000).await.unwrap();
    eprintln!("log length {}", log.len());
}
