//! Spec 0115 (spike): what one `Store::commit` costs on an object-store root.
//!
//! The engine runs on its in-memory simulated bucket, which reports every request it receives
//! (`SimulatedBucket::with_request_observer`, as `tests/read_cost.rs` does). A commit is
//! counted by request kind (HEAD, GET, PUT, LIST, conditional PUT, DELETE), by the part of the
//! tree the key is in (the graph manifest of `main`, the manifest of the `ko/index` branch,
//! branch refs, and the `Item`, `Ledger` and `Index` tables) and by phase (the data commit on
//! `main`, then the index commit on `ko/index`, then compaction when the commit crosses the
//! line). Bytes are the size of the objects the commit added to the bucket.
//!
//! Request counts are exact and carry over to a real bucket. Wall times on this machine do not
//! (and are not asserted).
//!
//! `cargo test --test write_cost -- --nocapture` runs a tenant of 100 commits and prints the
//! table. `KO_WRITE_COST_HISTORY=100,1000,5000` sets the sizes of history to measure at (each
//! size continues the same tenant; 5,000 takes a while).
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{TimeZone, Utc};
use futures::TryStreamExt;
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, Edge, Node, NodeId, Region, TenantCtx, TenantId, TypeName,
};
use ko_store::{ChangeSet, Ref, Store};
use ko_store_omnigraph::{CommitHook, OmnigraphConfig, OmnigraphStore};
use object_store::ObjectStore;
use omnigraph_storage::simulated_bucket::{BucketNames, Provider, SimulatedBucket};
use serde_json::json;

/// Every request the bucket saw: (method, key). The log is process-wide, so the tests of this
/// file take `SERIAL`.
static REQUESTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Position in `REQUESTS` when the commit hook ran (between the data and the index commit).
static HOOKED_AT: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Microseconds each request blocks its thread (the latency probe sets it).
static LATENCY_US: AtomicUsize = AtomicUsize::new(0);

fn observe(method: &'static str, key: &str) {
    let us = LATENCY_US.load(Ordering::Relaxed);
    if us > 0 {
        std::thread::sleep(std::time::Duration::from_micros(us as u64));
    }
    REQUESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((method.to_owned(), key.to_owned()));
}

fn mark() -> usize {
    REQUESTS.lock().unwrap_or_else(|e| e.into_inner()).len()
}

fn log_between(from: usize, to: usize) -> Vec<(String, String)> {
    REQUESTS.lock().unwrap_or_else(|e| e.into_inner())[from..to].to_vec()
}

struct Bucket {
    root: String,
    sim: Arc<SimulatedBucket>,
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

fn node(text: &str) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Doc"),
        props: [("t".to_owned(), json!(text))].into_iter().collect(),
        labels: Default::default(),
        scopes: Default::default(),
    }
}

/// The request kinds of the spec: HEAD, GET, PUT, LIST, conditional PUT (create or compare and
/// swap), DELETE.
fn kind(method: &str) -> &'static str {
    match method {
        "head" => "HEAD",
        "get" => "GET",
        "put" | "multipart" => "PUT",
        "list" => "LIST",
        "create" | "cas" => "CPUT",
        "delete" => "DEL",
        _ => "OTHER",
    }
}

/// Where in the tenant's tree a key is. The tables are numbered in schema order by name:
/// `Index` 1, `Item` 2, `Ledger` 3 (checked by `table_numbers_are_as_assumed`).
fn area(key: &str) -> &'static str {
    let k = key.split_once("graph.omni").map_or(key, |(_, r)| r);
    let k = k.split_once('/').map_or(k, |(_, r)| r);
    if k.starts_with("__manifest/_refs/") {
        "branch ref"
    } else if k.starts_with("__manifest/tree/ko/index") {
        "index-branch manifest"
    } else if k.starts_with("__manifest/tree/") {
        "other-branch manifest"
    } else if k.starts_with("__manifest/") {
        "main manifest"
    } else if k.starts_with("nodes/0000000000000001-") {
        "Index table"
    } else if k.starts_with("nodes/0000000000000002-") {
        "Item table"
    } else if k.starts_with("nodes/0000000000000003-") {
        "Ledger table"
    } else {
        "other"
    }
}

/// What the request is for, by method and by the object it touches.
fn what(method: &str, key: &str) -> &'static str {
    let part = if key.contains("/_versions/") {
        "version"
    } else if key.contains("/_transactions/") {
        "txn"
    } else if key.contains("/data/") {
        "data"
    } else if key.contains("/_refs/") {
        "ref"
    } else {
        "other"
    };
    match (part, method) {
        ("version", "head") => "version probe",
        ("version", "get") => "version read",
        ("version", "list") => "version list",
        ("version", "create" | "cas") => "version publish",
        ("txn", _) => "txn write",
        ("data", "get") => "data read",
        ("data", "head") => "data check",
        ("data", _) => "data write",
        ("ref", _) => "ref read",
        (_, "list") => "list",
        _ => "other",
    }
}

#[derive(Default, Clone)]
struct Cost {
    total: usize,
    kinds: BTreeMap<&'static str, usize>,
    by_area: BTreeMap<&'static str, usize>,
    by_what: BTreeMap<&'static str, usize>,
    /// Objects written: PUT and conditional PUT requests.
    objects: usize,
    /// Bytes added to the bucket (new or changed objects, by their size after the commit).
    bytes: usize,
    /// The same, by part of the tree.
    bytes_by_area: BTreeMap<&'static str, usize>,
}

impl Cost {
    fn of(log: &[(String, String)]) -> Self {
        let mut c = Cost::default();
        for (m, k) in log {
            c.total += 1;
            *c.kinds.entry(kind(m)).or_default() += 1;
            *c.by_area.entry(area(k)).or_default() += 1;
            *c.by_what.entry(what(m, k)).or_default() += 1;
            if matches!(kind(m), "PUT" | "CPUT") {
                c.objects += 1;
            }
        }
        c
    }

    fn n(&self, k: &str) -> usize {
        self.kinds.get(k).copied().unwrap_or(0)
    }

    fn line(&self) -> String {
        format!(
            "total {:>4}  HEAD {:>3} GET {:>3} PUT {:>3} LIST {:>2} CPUT {:>2} DEL {:>2}  objects {:>3} bytes {:>8}",
            self.total,
            self.n("HEAD"),
            self.n("GET"),
            self.n("PUT"),
            self.n("LIST"),
            self.n("CPUT"),
            self.n("DEL"),
            self.objects,
            self.bytes
        )
    }
}

/// One measured commit: the whole, and its phases.
struct Measured {
    all: Cost,
    /// Requests before the data commit landed (head, integrity check, record, data commit).
    data: Cost,
    /// Requests from there to the return of `commit` (index commit, compaction when due).
    index: Cost,
    ms: u128,
}

async fn sizes(b: &Bucket) -> BTreeMap<String, usize> {
    let metas: Vec<_> = b.sim.list(None).try_collect().await.unwrap();
    metas
        .into_iter()
        .map(|o| (o.location.to_string(), o.size as usize))
        .collect()
}

/// A change of `k` new nodes and one edge from the first to an anchor node that exists.
fn change(k: usize, tag: &str, anchor: NodeId) -> ChangeSet {
    let mut c = ChangeSet::new();
    let mut first = None;
    for i in 0..k {
        let n = node(&format!("{tag} {i} lorem ipsum dolor sit amet consectetur"));
        first.get_or_insert(n.id);
        c.put_node(n);
    }
    if let Some(f) = first {
        c.put_edge(Edge::new("about", f, anchor));
    }
    c
}

struct Tenant {
    store: OmnigraphStore,
    ctx: TenantCtx,
    anchor: NodeId,
    /// Commits made so far (the root commit is not counted).
    commits: usize,
}

async fn open_tenant(b: &Bucket, config: impl FnOnce(&mut OmnigraphConfig)) -> Tenant {
    let mut cfg = OmnigraphConfig::new(b.root.clone());
    if let Some(n) = std::env::var("KO_WRITE_COST_COMPACT")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        cfg.compact_every_commits = n;
    }
    config(&mut cfg);
    let store = OmnigraphStore::open(cfg).await.unwrap();
    let hook: CommitHook = Arc::new(|_| {
        Box::pin(async {
            HOOKED_AT.store(mark(), Ordering::SeqCst);
            Ok(())
        })
    });
    store.set_commit_hook(Some(hook));
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    let anchor = node("anchor");
    let mut c = ChangeSet::new();
    c.put_node(anchor.clone());
    store
        .commit(&ctx, &BranchName::main(), None, c, meta(1))
        .await
        .unwrap();
    Tenant {
        store,
        ctx,
        anchor: anchor.id,
        commits: 1,
    }
}

impl Tenant {
    /// One commit of `k` nodes, not measured.
    async fn grow(&mut self, k: usize) {
        self.commits += 1;
        let tag = format!("seed {}", self.commits);
        self.store
            .commit(
                &self.ctx,
                &BranchName::main(),
                None,
                change(k, &tag, self.anchor),
                meta(self.commits as i64 + 1),
            )
            .await
            .unwrap();
    }

    /// One commit of `k` nodes, measured.
    async fn measured(&mut self, b: &Bucket, k: usize) -> Measured {
        self.commits += 1;
        let tag = format!("measured {}", self.commits);
        let cs = change(k, &tag, self.anchor);
        let before = sizes(b).await;
        let (from, t0) = (mark(), std::time::Instant::now());
        HOOKED_AT.store(usize::MAX, Ordering::SeqCst);
        self.store
            .commit(
                &self.ctx,
                &BranchName::main(),
                None,
                cs,
                meta(self.commits as i64 + 1),
            )
            .await
            .unwrap();
        let (to, ms) = (mark(), t0.elapsed().as_millis());
        let mid = HOOKED_AT.load(Ordering::SeqCst).clamp(from, to);
        let after = sizes(b).await;
        let mut bytes = 0;
        let mut bytes_by_area: BTreeMap<&'static str, usize> = BTreeMap::new();
        for (k, v) in after.iter().filter(|(k, v)| before.get(*k) != Some(*v)) {
            bytes += *v;
            *bytes_by_area.entry(area(k)).or_default() += *v;
        }
        let log = log_between(from, to);
        if std::env::var_os("KO_WRITE_COST_KEYS").is_some() {
            for (i, (m, k)) in log.iter().enumerate() {
                let short = k.split_once("graph.omni").map_or(k.as_str(), |(_, r)| r);
                eprintln!("  KEY {i:>3} {}{m} {short}", if from + i >= mid { "I " } else { "D " });
            }
        }
        let mut all = Cost::of(&log);
        all.bytes = bytes;
        all.bytes_by_area = bytes_by_area;
        Measured {
            data: Cost::of(&log_between(from, mid)),
            index: Cost::of(&log_between(mid, to)),
            all,
            ms,
        }
    }
}

fn histories() -> Vec<usize> {
    std::env::var("KO_WRITE_COST_HISTORY")
        .ok()
        .map(|s| s.split(',').filter_map(|p| p.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![100])
}

fn report(history: usize, late: bool, k: usize, m: &Measured) {
    eprintln!(
        "ROW history={history} at={} nodes={k} :: {} ({} ms)",
        if late { "late" } else { "fresh" },
        m.all.line(),
        m.ms
    );
    eprintln!("    data phase : {}", m.data.line());
    eprintln!("    index phase: {}", m.index.line());
    eprintln!("    by area : {:?}", m.all.by_area);
    eprintln!("    by what : {:?}", m.all.by_what);
    eprintln!("    bytes by area : {:?}", m.all.bytes_by_area);
}

/// Reaches `target` commits of history, then measures 1, 10 and 100 nodes right after a
/// compaction ("fresh": the tables have a few fragments) and again 3 commits before the next
/// one ("late": about 97 fragments since the last compaction).
async fn measure_history(
    t: &mut Tenant,
    b: &Bucket,
    target: usize,
) -> Vec<(bool, usize, Measured)> {
    let mut out = Vec::new();
    // The commit that crosses a multiple of 100 compacts, so `target` (a multiple of 100)
    // leaves the tables just compacted.
    while t.commits < target {
        t.grow(1).await;
    }
    for k in [1usize, 10, 100] {
        let m = t.measured(b, k).await;
        report(target, false, k, &m);
        out.push((false, k, m));
    }
    while t.commits % 100 != 96 {
        t.grow(1).await;
    }
    for k in [1usize, 10, 100] {
        let m = t.measured(b, k).await;
        report(target, true, k, &m);
        out.push((true, k, m));
    }
    // The next commit crosses the line and compacts.
    let m = t.measured(b, 1).await;
    eprintln!("COMPACTING COMMIT history={target}");
    report(target, true, 1, &m);
    out.push((true, 0, m));
    // Back to a multiple of 100 for the next size.
    while t.commits % 100 != 0 {
        t.grow(1).await;
    }
    out
}

/// The tables are numbered by name in the engine's directory names; `area` relies on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn table_numbers_are_as_assumed() {
    let _one = SERIAL.lock().await;
    let b = bucket("tables");
    let mut t = open_tenant(&b, |_| {}).await;
    t.grow(1).await;
    let m = t.measured(&b, 1).await;
    // The data commit writes Item and Ledger; the index commit writes Index and nothing else.
    let data = REQUESTS.lock().unwrap().clone();
    let _ = data;
    assert!(m.data.by_area.contains_key("Item table"), "{:?}", m.data.by_area);
    assert!(m.data.by_area.contains_key("Ledger table"));
    assert!(!m.data.by_area.contains_key("Index table"));
    assert!(m.index.by_area.contains_key("Index table"));
    assert!(!m.index.by_area.contains_key("Item table"));
    assert!(!m.all.by_area.contains_key("other"), "{:?}", m.all.by_area);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_commit_costs() {
    let _one = SERIAL.lock().await;
    let b = bucket("cost");
    let mut t = open_tenant(&b, |_| {}).await;
    let mut all = Vec::new();
    for h in histories() {
        let rows = measure_history(&mut t, &b, h).await;
        all.push((h, rows));
    }
    // A read of the head, for scale: the freshness probe of `resolve`.
    let m = mark();
    t.store.resolve(&t.ctx, &Ref::main()).await.unwrap();
    eprintln!(
        "RESOLVE(head, warm): {}",
        Cost::of(&log_between(m, mark())).line()
    );
}

/// Time with a blocking delay per request, to see how many of a commit's requests overlap.
/// Each request blocks the thread that issues it for `L` microseconds, so requests the engine
/// issues from different tasks overlap and requests it issues one after another do not
/// (requests polled together by one task also wait one after another: this is a bound, not
/// the engine's best case). The slope of the wall time against `L` is the number of requests
/// the commit waits for in sequence. Wall times of a shared machine: only the slope is read.
/// `KO_WRITE_COST_LATENCY_US=1000,3000` runs it.
#[tokio::test(flavor = "multi_thread", worker_threads = 16)]
async fn how_many_requests_wait_for_each_other() {
    let Some(list) = std::env::var("KO_WRITE_COST_LATENCY_US").ok() else {
        eprintln!("how_many_requests_wait_for_each_other: set KO_WRITE_COST_LATENCY_US to run");
        return;
    };
    let _one = SERIAL.lock().await;
    let b = bucket("latency");
    let mut t = open_tenant(&b, |_| {}).await;
    for _ in 0..4 {
        t.grow(1).await;
    }
    let mut points = Vec::new();
    for us in std::iter::once(0).chain(list.split(',').filter_map(|p| p.trim().parse().ok())) {
        for _ in 0..3 {
            LATENCY_US.store(us, Ordering::Relaxed);
            let m = t.measured(&b, 10).await;
            LATENCY_US.store(0, Ordering::Relaxed);
            eprintln!("LAT us={us} requests={} ms={}", m.all.total, m.ms);
            points.push((us, m.all.total, m.ms));
        }
        t.grow(1).await;
    }
    // Least-squares slope of ms against microseconds, in requests-in-sequence.
    let n = points.len() as f64;
    let (sx, sy): (f64, f64) = points
        .iter()
        .fold((0.0, 0.0), |a, p| (a.0 + p.0 as f64, a.1 + p.2 as f64));
    let (mx, my) = (sx / n, sy / n);
    let num: f64 = points
        .iter()
        .map(|p| (p.0 as f64 - mx) * (p.2 as f64 - my))
        .sum();
    let den: f64 = points.iter().map(|p| (p.0 as f64 - mx).powi(2)).sum();
    let reqs = points.last().map_or(0, |p| p.1);
    eprintln!(
        "LATENCY SLOPE: {:.1} requests in sequence (of {reqs} requests per commit); intercept {:.0} ms",
        num / den * 1000.0,
        my - num / den * mx
    );
}
