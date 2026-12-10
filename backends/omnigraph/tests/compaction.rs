//! Spec 0092 item 3: compacting the tables of `main` (the engine's `optimize`).
//!
//! What had to hold before it could ship, each checked here on the engine's simulated bucket:
//! our commit tags and the `ko/index` branch survive; reads at old commits, the log, branches
//! and merges are unchanged; it makes a cold read and a write cheaper; and a purge afterwards
//! still leaves the erased text in no object of the tenant.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use chrono::{TimeZone, Utc};
use futures::TryStreamExt;
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, LabelSet, Node, NodeId, Region, TenantCtx,
    TenantId, TypeName,
};
use ko_store::{ChangeSet, MemoryStore, MergeOutcome, Purge, Ref, Replacement, Store};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use object_store::path::Path as KeyPath;
use object_store::{ObjectStore, ObjectStoreExt};
use omnigraph::Session;
use omnigraph::db::Omnigraph;
use omnigraph::settings::SessionSettings;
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

fn since(from: usize) -> usize {
    REQUESTS.lock().unwrap_or_else(|e| e.into_inner())[from..].len()
}

struct Bucket {
    sim: Arc<SimulatedBucket>,
    root: String,
    _names: BucketNames,
}

fn bucket(test: &str) -> Bucket {
    let sim = SimulatedBucket::with_request_observer(Provider::S3, Some(observe));
    let name = format!("ko-compact-{test}");
    let names = sim.answer_to(&[&name]).unwrap();
    Bucket {
        sim,
        root: format!("s3://{name}/kb"),
        _names: names,
    }
}

async fn open(b: &Bucket, compact_every: usize) -> OmnigraphStore {
    OmnigraphStore::open(OmnigraphConfig {
        compact_every_commits: compact_every,
        ..OmnigraphConfig::new(b.root.clone())
    })
    .await
    .unwrap()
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

fn claim(text: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Claim"),
        props: [("t".to_owned(), json!(text))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

async fn put(
    stores: &[&dyn Store],
    ctx: &TenantCtx,
    branch: &str,
    s: i64,
    nodes: &[Node],
) -> CommitId {
    let mut ids = Vec::new();
    for store in stores {
        let mut cs = ChangeSet::new();
        for n in nodes {
            cs.put_node(n.clone());
        }
        let c = store
            .commit(ctx, &BranchName::new(branch).unwrap(), None, cs, meta(s))
            .await
            .unwrap();
        ids.push(c.id);
    }
    assert!(ids.windows(2).all(|w| w[0] == w[1]), "commit ids differ");
    ids.remove(0)
}

/// Everything a reader sees at `at`, as text.
async fn view(store: &dyn Store, ctx: &TenantCtx, at: &Ref) -> String {
    let mut out = String::new();
    for ty in ["Claim"] {
        let mut ns = store
            .nodes_by_type(ctx, at, &TypeName::new(ty))
            .await
            .unwrap();
        ns.sort_by_key(|n| n.id);
        out.push_str(&format!("{ns:?}"));
    }
    let hits = store
        .search_text(ctx, at, "alpha beta", None, 10)
        .await
        .unwrap();
    out.push_str(&format!("{hits:?}"));
    out
}

/// The engine's own view of the graph, through a second handle: head, its actor, its parent's
/// actor and the branch names.
async fn engine_view(
    b: &Bucket,
    ctx: &TenantCtx,
) -> (String, Option<String>, Option<String>, Vec<String>) {
    let uri = format!("{}/{}/graph.omni", b.root, ctx.tenant());
    let db = Arc::new(Omnigraph::open(&uri).await.unwrap());
    let session = Session::from_defaults(db, SessionSettings::default());
    let head = session.resolve_snapshot("main").await.unwrap();
    let gc = session.get_commit(head.as_str()).await.unwrap();
    let parent = match &gc.parent_commit_id {
        Some(p) => session.get_commit(p).await.unwrap().actor_id,
        None => None,
    };
    let mut branches = session.branch_list().await.unwrap();
    branches.sort();
    (head.as_str().to_owned(), gc.actor_id, parent, branches)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compaction_keeps_tags_old_snapshots_the_log_branches_and_merges() {
    let _one = SERIAL.lock().await;
    let b = bucket("tags");
    let store = open(&b, 0).await;
    let mem = MemoryStore::new();
    let ctx = ctx_of(TenantId::new());
    let both: [&dyn Store; 2] = [&store, &mem];
    for s in both {
        s.create_graph(&ctx, meta(0)).await.unwrap();
    }
    let mut commits = Vec::new();
    for i in 0..24 {
        let ns: Vec<Node> = (0..3)
            .map(|j| claim(&format!("alpha {i} {j} beta")))
            .collect();
        commits.push(put(&both, &ctx, "main", 1 + i, &ns).await);
    }
    for s in both {
        s.create_branch(
            &ctx,
            &BranchName::new("side").unwrap(),
            &Ref::Commit(commits[10].clone()),
        )
        .await
        .unwrap();
    }
    commits.push(put(&both, &ctx, "side", 100, &[claim("alpha side beta")]).await);

    // First compaction.
    let head_before = store.resolve(&ctx, &Ref::main()).await.unwrap();
    assert!(store.compact(&ctx).await.unwrap(), "something to compact");
    assert_eq!(
        store.resolve(&ctx, &Ref::main()).await.unwrap(),
        head_before
    );
    let (og_head, actor, parent_actor, branches) = engine_view(&b, &ctx).await;
    assert_eq!(
        actor.as_deref(),
        Some(format!("ko:{head_before}").as_str()),
        "{og_head}"
    );
    assert_eq!(
        parent_actor, actor,
        "the compaction follows the commit it is tagged with"
    );
    assert!(branches.contains(&"ko/index".to_owned()), "{branches:?}");
    assert!(branches.contains(&"b/side".to_owned()), "{branches:?}");
    // Nothing to compact twice in a row is not an error and publishes nothing new that matters.
    commits.push(put(&both, &ctx, "main", 200, &[claim("alpha more beta")]).await);
    commits.push(put(&both, &ctx, "main", 201, &[claim("alpha more still beta")]).await);
    assert!(store.compact(&ctx).await.unwrap());
    for i in 0..4 {
        commits.push(put(&both, &ctx, "main", 300 + i, &[claim("alpha again beta")]).await);
    }
    // A merge of the branch made before the compactions.
    let m = mem
        .merge(
            &ctx,
            &BranchName::new("side").unwrap(),
            &BranchName::main(),
            &[],
            meta(400),
        )
        .await
        .unwrap();
    let o = store
        .merge(
            &ctx,
            &BranchName::new("side").unwrap(),
            &BranchName::main(),
            &[],
            meta(400),
        )
        .await
        .unwrap();
    match (&m, &o) {
        (MergeOutcome::Merged(a), MergeOutcome::Merged(b)) => assert_eq!(a.id, b.id),
        other => panic!("expected merges: {other:?}"),
    }

    // The same answers as the reference store at the head, at every commit (reads pinned at
    // commits before, between and after the compactions), on the branch, and after a restart.
    for s in [&store, &open(&b, 0).await] {
        assert_eq!(
            view(s, &ctx, &Ref::main()).await,
            view(&mem, &ctx, &Ref::main()).await
        );
        assert_eq!(
            view(s, &ctx, &Ref::Branch(BranchName::new("side").unwrap())).await,
            view(&mem, &ctx, &Ref::Branch(BranchName::new("side").unwrap())).await
        );
        for c in &commits {
            let at = Ref::Commit(c.clone());
            assert_eq!(
                view(s, &ctx, &at).await,
                view(&mem, &ctx, &at).await,
                "at {c}"
            );
        }
        assert_eq!(
            s.log(&ctx, &Ref::main(), 1000).await.unwrap(),
            mem.log(&ctx, &Ref::main(), 1000).await.unwrap()
        );
        assert_eq!(
            s.branches(&ctx).await.unwrap(),
            mem.branches(&ctx).await.unwrap()
        );
        assert_eq!(
            s.redacted_commits(&ctx).await.unwrap(),
            mem.redacted_commits(&ctx).await.unwrap()
        );
    }
}

/// Spec 0092: what compaction buys. The number of requests a cold handle's first read and one
/// write make, with 150 commits uncompacted and compacted every 50.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compaction_makes_a_cold_read_and_a_write_cheaper() {
    let _one = SERIAL.lock().await;
    let mut costs = Vec::new();
    for every in [0usize, 50] {
        let b = bucket(&format!("cost{every}"));
        let store = open(&b, every).await;
        let ctx = ctx_of(TenantId::new());
        store.create_graph(&ctx, meta(0)).await.unwrap();
        let mut last = None;
        for i in 0..150 {
            let ns: Vec<Node> = (0..10).map(|j| claim(&format!("alpha {i} {j}"))).collect();
            last = Some(ns[0].id);
            put(&[&store], &ctx, "main", 1 + i, &ns).await;
        }
        drop(store);
        let cold = open(&b, every).await;
        let m = mark();
        assert!(
            cold.get_node(&ctx, &Ref::main(), last.unwrap())
                .await
                .unwrap()
                .is_some()
        );
        let first_read = since(m);
        let m = mark();
        put(&[&cold], &ctx, "main", 1000, &[claim("one more")]).await;
        let write = since(m);
        eprintln!(
            "compact every {every}: cold first read {first_read} requests, one write {write}"
        );
        costs.push((first_read, write));
    }
    assert!(
        costs[1].0 < costs[0].0 && costs[1].1 < costs[0].1,
        "compaction did not make reads and writes cheaper: {costs:?}"
    );
}

// ---- the purge after compaction ---------------------------------------------------------------

async fn objects(b: &Bucket, ctx: &TenantCtx) -> BTreeMap<String, Vec<u8>> {
    let p = KeyPath::from(format!("kb/{}", ctx.tenant()));
    let metas: Vec<_> = b.sim.list(Some(&p)).try_collect().await.unwrap();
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

fn holding(all: &BTreeMap<String, Vec<u8>>, needle: &str) -> Vec<String> {
    let n = needle.as_bytes();
    all.iter()
        .filter(|(k, v)| k.contains(needle) || v.windows(n.len()).any(|w| w == n))
        .map(|(k, _)| k.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_after_compaction_leaves_the_erased_text_in_no_object() {
    let _one = SERIAL.lock().await;
    const SECRET: &str = "zebrafish";
    let b = bucket("purge");
    let store = open(&b, 4).await;
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    let secret = claim(&format!("the {SECRET} is blue"));
    let c1 = put(&[&store], &ctx, "main", 1, std::slice::from_ref(&secret)).await;
    for i in 0..9 {
        put(
            &[&store],
            &ctx,
            "main",
            2 + i,
            &[claim(&format!("filler {i}"))],
        )
        .await;
    }
    let mut erased = secret.clone();
    erased.props.insert("t".to_owned(), json!("[erased]"));
    let before = put(&[&store], &ctx, "main", 20, &[erased]).await;
    for i in 0..5 {
        put(
            &[&store],
            &ctx,
            "main",
            21 + i,
            &[claim(&format!("later {i}"))],
        )
        .await;
    }
    assert!(store.compact(&ctx).await.unwrap());
    let stats = store.cache_stats(&ctx).await.unwrap();
    assert!(
        stats.compacted_depth >= 8,
        "compacted on the way: {stats:?}"
    );

    let all = objects(&b, &ctx).await;
    let copies = holding(&all, SECRET);
    assert!(
        !copies.is_empty(),
        "fixture: the text is still in the bucket"
    );

    let mut purge = Purge::new(before.clone());
    purge.nodes.insert(
        secret.id,
        Replacement::Props([("t".to_owned(), json!("[erased]"))].into_iter().collect()),
    );
    let done = store.purge_history(&ctx, &purge).await.unwrap();
    assert!(done.versions >= 1, "{done:?}");
    let left = holding(&objects(&b, &ctx).await, SECRET);
    assert!(left.is_empty(), "text left in {left:?}");

    // The purged graph reads as erased at the old commit, and the new generation compacts too.
    let old = store
        .get_node(&ctx, &Ref::Commit(c1.clone()), secret.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.props["t"], json!("[erased]"));
    for i in 0..6 {
        put(
            &[&store],
            &ctx,
            "main",
            100 + i,
            &[claim(&format!("after {i}"))],
        )
        .await;
    }
    assert!(store.compact(&ctx).await.unwrap());
    assert!(holding(&objects(&b, &ctx).await, SECRET).is_empty());
    // A restart reads it all.
    let again = open(&b, 4).await;
    assert_eq!(
        again
            .get_node(&ctx, &Ref::Commit(c1), secret.id)
            .await
            .unwrap()
            .unwrap()
            .props["t"],
        json!("[erased]")
    );
}
