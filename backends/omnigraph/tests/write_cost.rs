//! Specs 0115 and 0117: what one `Store::commit` costs on an object-store root.
//!
//! Spec 0117 made a commit on `main` one engine commit (the index row of its parent goes with
//! it) on a handle that holds the tenant's writer epoch: a fresh 10-node commit went from 56 to
//! 25 requests and the average over a compaction cycle from 108 to about 43 (with the cadence
//! from 100 to 25). The asserts below are tight on purpose: a regression of 10 requests fails.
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
                eprintln!(
                    "  KEY {i:>3} {}{m} {short}",
                    if from + i >= mid { "I " } else { "D " }
                );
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

/// Commits between compactions: `KO_WRITE_COST_COMPACT`, else the store's default.
fn cadence() -> usize {
    std::env::var("KO_WRITE_COST_COMPACT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(OmnigraphConfig::new("s3://unused/kb").compact_every_commits)
}

/// The most a compacting commit may cost at history 100: measured 238 at the default cadence of
/// 25 and 513 at 100 (an override of the cadence only gets the wide bound). The tables are
/// rewritten whole, so it grows with history.
fn compacting_max() -> usize {
    if std::env::var_os("KO_WRITE_COST_COMPACT").is_some() {
        560
    } else {
        250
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

/// Reaches `target` commits of history (a multiple of the compaction cadence), then measures 1,
/// 10 and 100 nodes right after a compaction ("fresh": the tables have a few fragments) and
/// again 3 commits before the next one ("late": a cadence's worth of fragments since the last
/// compaction, 96 at a cadence of 100).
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
    let cycle = cadence();
    while t.commits % cycle != cycle - 4 {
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
    while !t.commits.is_multiple_of(100) || !t.commits.is_multiple_of(cycle) {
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
    // One engine commit on `main` writes Item, Ledger and the parent's Index row; nothing is
    // written on `ko/index` (its manifest and the branch refs are not touched).
    for table in ["Item table", "Ledger table", "Index table"] {
        assert!(m.data.by_area.contains_key(table), "{:?}", m.data.by_area);
    }
    assert_eq!(m.index.total, 0, "no second phase: {:?}", m.index.by_area);
    assert!(
        !m.all.by_area.contains_key("index-branch manifest")
            && !m.all.by_area.contains_key("branch ref"),
        "{:?}",
        m.all.by_area
    );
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
    // Tight on purpose (a regression of 10 requests fails). Measured after spec 0117, history 100
    // to 5,000: fresh 25 (31 for the first 1-node commit of a run), late 120 to 123, compacting
    // 513 at history 100 (it also writes the compaction record on `ko/index`; more at larger
    // history: the tables are rewritten whole). Before: 56, 152, 436 to 464.
    for (h, rows) in &all {
        for (late, k, m) in rows {
            let n = m.all.total;
            match (*late, *k) {
                (false, 1) => assert!((15..=36).contains(&n), "fresh, history {h}, {k} nodes: {n}"),
                (false, _) => assert!((15..=30).contains(&n), "fresh, history {h}, {k} nodes: {n}"),
                (true, 0) => assert!(
                    (100..=compacting_max() + if *h > 100 { 70 } else { 0 }).contains(&n),
                    "compacting, history {h}: {n}"
                ),
                (true, _) => assert!(
                    (25..=26 + cadence()).contains(&n),
                    "late, history {h}, {k} nodes: {n}"
                ),
            }
            if *k != 0 {
                // One engine commit on `main`: the Index table is written with the others and
                // nothing is written on `ko/index` or its branch refs.
                for table in ["Item table", "Ledger table", "Index table"] {
                    assert!(m.data.by_area.contains_key(table), "{:?}", m.data.by_area);
                }
                assert!(
                    !m.all.by_area.contains_key("index-branch manifest")
                        && !m.all.by_area.contains_key("branch ref"),
                    "{:?}",
                    m.all.by_area
                );
                assert_eq!(m.index.total, 0, "no second phase: {:?}", m.index.by_area);
            }
        }
        // Flat in the number of nodes: 10 and 100 nodes cost about the same.
        let at = |late: bool, k: usize| {
            rows.iter()
                .find(|r| r.0 == late && r.1 == k)
                .map(|r| r.2.all.total)
        };
        if let (Some(a), Some(c)) = (at(false, 10), at(false, 100)) {
            assert!(a.abs_diff(c) <= 5, "10 nodes {a}, 100 nodes {c}");
        }
    }
    // Flat in history: the same shape at every history measured.
    let fresh10: Vec<usize> = all
        .iter()
        .filter_map(|(_, rows)| {
            rows.iter()
                .find(|r| !r.0 && r.1 == 10)
                .map(|r| r.2.all.total)
        })
        .collect();
    if let (Some(lo), Some(hi)) = (fresh10.iter().min(), fresh10.iter().max()) {
        assert!(
            hi - lo <= 6,
            "fresh 10-node commit varies with history: {fresh10:?}"
        );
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

/// What a commit costs on average over whole compaction cycles: commits of 10 nodes, from just
/// after a compaction, for two cycles (the commits that compact included). The cycle is
/// `KO_WRITE_COST_COMPACT` commits (default 100); history is `KO_WRITE_COST_AVG_HISTORY`
/// commits (default 200).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn average_cost_over_compaction_cycles() {
    let _one = SERIAL.lock().await;
    let b = bucket("average");
    let cycle: usize = std::env::var("KO_WRITE_COST_COMPACT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(OmnigraphConfig::new("s3://unused/kb").compact_every_commits);
    let history: usize = std::env::var("KO_WRITE_COST_AVG_HISTORY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);
    let mut t = open_tenant(&b, |_| {}).await;
    let history = history.div_ceil(cycle) * cycle;
    while t.commits < history {
        t.grow(1).await;
    }
    let at_history: usize = sizes(&b).await.values().sum();
    eprintln!(
        "BUCKET cycle={cycle} after {} commits: stored bytes {at_history}",
        t.commits
    );
    let n = cycle * 2;
    let (mut all, mut worst) = (Cost::default(), 0usize);
    let mut data = Cost::default();
    for _ in 0..n {
        let m = t.measured(&b, 10).await;
        worst = worst.max(m.all.total);
        for (k, v) in &m.all.kinds {
            *all.kinds.entry(k).or_default() += v;
        }
        all.total += m.all.total;
        all.objects += m.all.objects;
        all.bytes += m.all.bytes;
        data.total += m.data.total;
    }
    let f = |x: usize| x as f64 / n as f64;
    // Before spec 0117: 107.7 per commit at cycle 100, 73.5 at 25, 72.7 at 10. After: 77.7 at
    // 100 (history 200), 43 at 25. The default cadence must stay under 50 at history 1,000
    // (spec 0117); a run with another `KO_WRITE_COST_COMPACT` only prints.
    if std::env::var_os("KO_WRITE_COST_COMPACT").is_none() {
        assert!(
            (30.0..=50.0).contains(&f(all.total)),
            "average requests per commit {:.1}",
            f(all.total)
        );
    }
    assert!(
        worst >= 100,
        "no compacting commit seen in {n} commits (worst {worst})"
    );
    let stored: usize = sizes(&b).await.values().sum();
    eprintln!(
        "BUCKET cycle={cycle} commits={} stored bytes {stored}",
        t.commits
    );
    eprintln!(
        "AVG cycle={cycle} history={history} commits={n}: requests/commit {:.1} (data phase {:.1}), max {worst}, HEAD {:.1} GET {:.1} PUT {:.1} LIST {:.1} CPUT {:.1}, objects/commit {:.1}, bytes/commit {:.0}",
        f(all.total),
        f(data.total),
        f(all.n("HEAD")),
        f(all.n("GET")),
        f(all.n("PUT")),
        f(all.n("LIST")),
        f(all.n("CPUT")),
        f(all.objects),
        f(all.bytes)
    );
}

/// A restart (a second `OmnigraphStore` on the same root): what opening the tenant and the
/// first commits after it cost. Printed, with an assert that the commits work. It runs in one
/// process, so it says nothing about two processes writing at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_and_second_process() {
    let _one = SERIAL.lock().await;
    let b = bucket("restart");
    let mut t = open_tenant(&b, |_| {}).await;
    for _ in 0..30 {
        t.grow(1).await;
    }
    // A restart: a new store on the same root.
    let second = OmnigraphStore::open(OmnigraphConfig::new(b.root.clone()))
        .await
        .unwrap();
    let m = mark();
    let head = second.resolve(&t.ctx, &Ref::main()).await.unwrap();
    eprintln!(
        "RESTART resolve (open the tenant): {}",
        Cost::of(&log_between(m, mark())).line()
    );
    let m = mark();
    second.get_commit(&t.ctx, &head).await.unwrap();
    eprintln!(
        "RESTART get_commit(head): {}",
        Cost::of(&log_between(m, mark())).line()
    );
    let m = mark();
    let r = second
        .commit(
            &t.ctx,
            &BranchName::main(),
            None,
            change(10, "second", t.anchor),
            meta(9000),
        )
        .await;
    eprintln!(
        "RESTART first commit: ok={} {}",
        r.is_ok(),
        Cost::of(&log_between(m, mark())).line()
    );
    assert!(r.is_ok(), "{r:?}");
    let m = mark();
    let r = second
        .commit(
            &t.ctx,
            &BranchName::main(),
            None,
            change(10, "second2", t.anchor),
            meta(9001),
        )
        .await;
    eprintln!(
        "RESTART second commit: ok={} {}",
        r.is_ok(),
        Cost::of(&log_between(m, mark())).line()
    );
    assert!(r.is_ok(), "{r:?}");
}

/// Records or commits? 100 commits of 50 nodes (5,000 nodes) against 100 commits of one node:
/// the same history, a 50 times larger table.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cost_follows_commits_not_records() {
    let _one = SERIAL.lock().await;
    let mut fresh = Vec::new();
    for per in [1usize, 50] {
        let b = bucket(&format!("records{per}"));
        let mut t = open_tenant(&b, |_| {}).await;
        while t.commits < 100 {
            t.grow(per).await;
        }
        for k in [1usize, 10, 100] {
            let m = t.measured(&b, k).await;
            eprintln!(
                "RECORDS commits=100 nodes_per_commit={per} measured_nodes={k}: {}",
                m.all.line()
            );
            if k == 10 {
                fresh.push(m.all.total);
            }
        }
        while t.commits % 100 != 96 {
            t.grow(per).await;
        }
        for k in [1usize, 10, 100] {
            let m = t.measured(&b, k).await;
            eprintln!(
                "RECORDS late commits={} nodes_per_commit={per} measured_nodes={k}: {}",
                t.commits,
                m.all.line()
            );
        }
        let m = t.measured(&b, 1).await;
        eprintln!(
            "RECORDS compacting commit nodes_per_commit={per}: {}",
            m.all.line()
        );
    }
    // 50 times the records, the same history: the same number of requests (measured: equal).
    assert!(fresh[0].abs_diff(fresh[1]) <= 3, "{fresh:?}");
}

/// One commit that carries a group: 1, 10, 100, 1,000 and 4,000 nodes (the engine takes at
/// most 8,192 rows of a table in one load).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_group_commit_costs_about_the_same() {
    let _one = SERIAL.lock().await;
    let b = bucket("group");
    let mut t = open_tenant(&b, |_| {}).await;
    for _ in 0..5 {
        t.grow(1).await;
    }
    let mut totals = Vec::new();
    for k in [1usize, 10, 100, 1000, 4000] {
        let m = t.measured(&b, k).await;
        eprintln!("GROUP nodes={k}: {} ({} ms)", m.all.line(), m.ms);
        totals.push(m.all.total);
        t.grow(1).await;
    }
    // Measured: +2 requests per tenfold group; allow 20 over the whole range.
    assert!(totals[4] <= totals[0] + 20, "{totals:?}");
}

/// What a read costs, on a handle that holds the writer epoch and on one that never wrote (which
/// is exactly the read path before spec 0117: the engine probes the branch). Another process's
/// commit must be seen by the claiming handle, and its reads must not cost more than the
/// probing handle's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_read_costs_what_it_did_before() {
    let _one = SERIAL.lock().await;
    let sim = SimulatedBucket::with_request_observer(Provider::S3, Some(observe));
    let (n1, n2, n3) = ("ko-wcost-read-a", "ko-wcost-read-b", "ko-wcost-read-c");
    let _names = sim.answer_to(&[n1, n2, n3]).unwrap();
    let open_at = |n: &str| {
        let root = format!("s3://{n}/kb");
        async move {
            OmnigraphStore::open(OmnigraphConfig::new(root))
                .await
                .unwrap()
        }
    };
    let (writer, claimer, reader) = (open_at(n1).await, open_at(n2).await, open_at(n3).await);
    let ctx = ctx_of(TenantId::new());
    writer.create_graph(&ctx, meta(0)).await.unwrap();
    let anchor = node("anchor");
    let mut c = ChangeSet::new();
    c.put_node(anchor.clone());
    let main = BranchName::main();
    writer.commit(&ctx, &main, None, c, meta(1)).await.unwrap();
    claimer
        .commit(&ctx, &main, None, change(3, "c", anchor.id), meta(2))
        .await
        .unwrap();
    // `claimer` holds the epoch and has read nothing since; `reader` never wrote.
    let x = writer
        .commit(&ctx, &main, None, change(3, "x", anchor.id), meta(3))
        .await
        .unwrap();
    let cost = |from: usize| Cost::of(&log_between(from, mark()));
    // The first read after another process's commit, then a repeat of it.
    let mut lines = Vec::new();
    for (who, store) in [("claimer", &claimer), ("reader", &reader)] {
        let m = mark();
        assert_eq!(
            store.resolve(&ctx, &Ref::main()).await.unwrap(),
            x.id,
            "{who}"
        );
        let first = cost(m);
        let m = mark();
        assert_eq!(
            store.resolve(&ctx, &Ref::main()).await.unwrap(),
            x.id,
            "{who}"
        );
        let again = cost(m);
        let m = mark();
        store
            .get_node(&ctx, &Ref::main(), anchor.id)
            .await
            .unwrap()
            .unwrap();
        let node_read = cost(m);
        let m = mark();
        store
            .get_node(&ctx, &Ref::main(), anchor.id)
            .await
            .unwrap()
            .unwrap();
        let node_again = cost(m);
        eprintln!(
            "READ {who}: resolve after a foreign commit {} | resolve again {} | get_node {} | get_node again {}",
            first.line(),
            again.line(),
            node_read.line(),
            node_again.line()
        );
        lines.push((first.total, again.total, node_read.total, node_again.total));
    }
    let (claim, probe) = (lines[0], lines[1]);
    // A repeated read of the claiming handle costs no more than the probing handle's.
    assert!(
        claim.1 <= probe.1 + 2,
        "claimer {claim:?}, reader {probe:?}"
    );
    assert!(
        claim.3 <= probe.3 + 2,
        "claimer {claim:?}, reader {probe:?}"
    );
}
