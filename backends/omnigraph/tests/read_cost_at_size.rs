//! Spec 0089: what a read costs at realistic workspace size (a measurement, not a regression test).
//!
//! Every test returns at once, saying so on stderr, unless `KO_READ_COST_SIZES` is set (for example
//! `500,2000,5000`; the number is the count of items, nodes and edges together, in the final graph).
//! With `KO_TEST_S3_URI=s3://bucket/prefix` (plus the engine's `AWS_*` variables) the graph lives in
//! that bucket, otherwise in a temporary directory on local disk.
//!
//! S3 requests are counted from the request log of a Garage container: set
//! `KO_READ_COST_GARAGE=<container name>` and the test runs `docker logs` before and after each
//! measured call (a 250 ms settle before the second read, outside the timed part). Without it only
//! wall time is printed. `scripts/real/s3_size.sh` starts Garage and sets all of this.
//!
//! `KO_READ_COST_LOAD_SECS` (default 600) stops loading a size that takes longer; the size is then
//! reported as not reached and nothing is read.
//!
//! One `RESULT` line per measurement on stdout, run with `--nocapture --test-threads=1`.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::future::Future;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, Node, NodeId, Region, TenantCtx,
    TenantId, TypeName,
};
use ko_store::{ChangeSet, Ref, Store, StoreError};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use serde_json::json;

const BULK_COMMIT_ITEMS: usize = 200;

/// Items per bulk commit: 200 unless `KO_READ_COST_COMMIT_ITEMS` says otherwise (a file's worth, 20,
/// shows what many small commits do to a read).
fn bulk_commit_items() -> usize {
    std::env::var("KO_READ_COST_COMMIT_ITEMS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n| *n > 0)
        .unwrap_or(BULK_COMMIT_ITEMS)
}
const BACK: usize = 50;

fn meta(s: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{s}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + s, 0).unwrap(),
    }
}

fn ctx_of(tenant: TenantId) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), Actor::System)
}

// ---- data ------------------------------------------------------------------------------------

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

const WORDS: &[&str] = &[
    "payment",
    "terms",
    "net",
    "days",
    "invoice",
    "customer",
    "contract",
    "renewal",
    "annual",
    "price",
    "discount",
    "volume",
    "support",
    "escalation",
    "response",
    "hours",
    "severity",
    "incident",
    "review",
    "quarterly",
    "budget",
    "approved",
    "owner",
    "vendor",
    "security",
    "audit",
    "retention",
    "policy",
    "access",
    "region",
    "data",
    "export",
    "backup",
    "recovery",
    "objective",
    "target",
    "launch",
    "feature",
    "roadmap",
    "migration",
    "deprecated",
    "legacy",
    "integration",
    "partner",
    "usage",
    "limit",
    "seats",
    "plan",
    "tier",
    "upgrade",
];

fn sentence(r: &mut Rng, words: usize) -> String {
    let mut s = String::new();
    for i in 0..words {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(WORDS[(r.next() % WORDS.len() as u64) as usize]);
    }
    s
}

enum Item {
    Node(Node),
    Edge(Edge),
}

struct Dataset {
    items: Vec<Item>,
    /// Bytes of JSON of every item, as a stand-in for what the commit image holds.
    payload_bytes: usize,
    nodes: usize,
    edges: usize,
    docs: usize,
    claims: usize,
    probe_claim: NodeId,
    probe_doc: NodeId,
}

fn node(ty: &str, props: serde_json::Value) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: props
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        labels: Default::default(),
        scopes: Default::default(),
    }
}

/// `n` items in units of ten (a Doc, an Entity, four Claims, four `contains` edges Doc -> Claim),
/// cut at exactly `n`. A claim carries about 330 bytes of text plus four small fields.
fn dataset(n: usize) -> Dataset {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    let mut items = Vec::with_capacity(n);
    let probe_unit = (n / 10) / 5;
    let (mut probe_claim, mut probe_doc) = (None, None);
    let mut unit = 0usize;
    while items.len() < n {
        let doc = node(
            "Doc",
            json!({"name": format!("contract-{unit}.pdf"), "mime": "application/pdf",
                   "summary": sentence(&mut r, 50), "placement": "company"}),
        );
        let ent = node(
            "Entity",
            json!({"name": format!("Customer {unit}"), "kind": "organization"}),
        );
        let claims: Vec<Node> = (0..4)
            .map(|i| {
                node(
                    "Claim",
                    json!({"text": sentence(&mut r, 55), "source": format!("contract-{unit}.pdf"),
                           "confidence": 0.5 + (i as f64) / 10.0, "valid_from": "2026-01-01"}),
                )
            })
            .collect();
        if unit == probe_unit {
            probe_doc = Some(doc.id);
            probe_claim = Some(claims[1].id);
        }
        let edges: Vec<Edge> = claims
            .iter()
            .map(|c| Edge::new("contains", doc.id, c.id))
            .collect();
        items.push(Item::Node(doc));
        items.push(Item::Node(ent));
        items.extend(claims.into_iter().map(Item::Node));
        items.extend(edges.into_iter().map(Item::Edge));
        unit += 1;
    }
    items.truncate(n);
    let mut payload_bytes = 0;
    let (mut nodes, mut edges, mut docs, mut claims) = (0, 0, 0, 0);
    for it in &items {
        match it {
            Item::Node(x) => {
                nodes += 1;
                payload_bytes += serde_json::to_string(x).unwrap().len();
                match x.ty.as_str() {
                    "Doc" => docs += 1,
                    "Claim" => claims += 1,
                    _ => {}
                }
            }
            Item::Edge(x) => {
                edges += 1;
                payload_bytes += serde_json::to_string(x).unwrap().len();
            }
        }
    }
    Dataset {
        items,
        payload_bytes,
        nodes,
        edges,
        docs,
        claims,
        probe_claim: probe_claim.unwrap(),
        probe_doc: probe_doc.unwrap(),
    }
}

fn changeset(items: &[Item]) -> ChangeSet {
    let mut c = ChangeSet::new();
    for it in items {
        match it {
            Item::Node(n) => {
                c.put_node(n.clone());
            }
            Item::Edge(e) => {
                c.put_edge(e.clone());
            }
        }
    }
    c
}

// ---- measuring ---------------------------------------------------------------------------------

/// Counts S3 requests from a Garage container's log.
struct RequestLog {
    container: Option<String>,
    bucket: String,
}

impl RequestLog {
    fn lines(&self) -> Vec<String> {
        let Some(c) = &self.container else {
            return Vec::new();
        };
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("docker logs {c} 2>&1"))
            .output()
            .expect("docker logs");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let want = format!("/{}", self.bucket);
        text.lines()
            .filter_map(|l| {
                let toks: Vec<&str> = l.split_whitespace().collect();
                toks.windows(2).find_map(|w| {
                    let m = w[0];
                    let ok = matches!(m, "GET" | "HEAD" | "PUT" | "POST" | "DELETE")
                        && w[1].starts_with(&want)
                        && matches!(
                            w[1].as_bytes().get(want.len()),
                            None | Some(b'/') | Some(b'?')
                        );
                    ok.then(|| m.to_owned())
                })
            })
            .collect()
    }
    fn mark(&self) -> usize {
        self.lines().len()
    }
    async fn since(&self, mark: usize) -> BTreeMap<String, usize> {
        if self.container.is_none() {
            return BTreeMap::new();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        let mut out = BTreeMap::new();
        for m in self.lines().into_iter().skip(mark) {
            *out.entry(m).or_default() += 1;
        }
        out
    }
}

fn rss_mb() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find(|l| l.starts_with("VmRSS:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|k| k.parse::<f64>().ok())
        .map(|k| k / 1024.0)
        .unwrap_or(0.0)
}

struct Ctx {
    size: usize,
    backend: &'static str,
    log: RequestLog,
}

impl Ctx {
    fn fmt_reqs(&self, r: &BTreeMap<String, usize>) -> String {
        if self.log.container.is_none() {
            return "n/a".into();
        }
        let total: usize = r.values().sum();
        let parts: Vec<String> = r.iter().map(|(k, v)| format!("{k} {v}")).collect();
        format!("{total} ({})", parts.join(", "))
    }

    fn result(
        &self,
        op: &str,
        state: &str,
        wall: Duration,
        reqs: &BTreeMap<String, usize>,
        rows: usize,
        extra: &str,
    ) {
        println!(
            "RESULT size={} backend={} op=\"{}\" state=\"{}\" wall_ms={:.1} requests=\"{}\" rows={} {}",
            self.size,
            self.backend,
            op,
            state,
            wall.as_secs_f64() * 1000.0,
            self.fmt_reqs(reqs),
            rows,
            extra
        );
    }

    /// Runs `f` once, timed, with the requests it made.
    async fn once<Fut: Future<Output = Result<usize, StoreError>>>(
        &self,
        op: &str,
        state: &str,
        extra: &str,
        f: impl FnOnce() -> Fut,
    ) -> Duration {
        let mark = self.log.mark();
        let t = Instant::now();
        let rows = f().await.unwrap_or_else(|e| panic!("{op}: {e}"));
        let wall = t.elapsed();
        let reqs = self.log.since(mark).await;
        self.result(op, state, wall, &reqs, rows, extra);
        wall
    }

    /// `reps` repeats of `f`; prints the median wall time and the requests of the median-cost rep.
    async fn repeat<Fut: Future<Output = Result<usize, StoreError>>>(
        &self,
        op: &str,
        state: &str,
        reps: usize,
        mut f: impl FnMut() -> Fut,
    ) {
        let mut walls = Vec::new();
        let mut reqs_all = Vec::new();
        let mut rows = 0;
        for _ in 0..reps {
            let mark = self.log.mark();
            let t = Instant::now();
            rows = f().await.unwrap_or_else(|e| panic!("{op}: {e}"));
            walls.push(t.elapsed());
            let r = self.log.since(mark).await;
            reqs_all.push((r.values().sum::<usize>(), r));
        }
        walls.sort();
        reqs_all.sort_by_key(|(t, _)| *t);
        let (_, reqs) = &reqs_all[reqs_all.len() / 2];
        let min = walls[0];
        let max = walls[walls.len() - 1];
        self.result(
            op,
            state,
            walls[walls.len() / 2],
            reqs,
            rows,
            &format!(
                "reps={} min_ms={:.1} max_ms={:.1}",
                reps,
                min.as_secs_f64() * 1000.0,
                max.as_secs_f64() * 1000.0
            ),
        );
    }
}

#[derive(Clone, Copy, Debug)]
enum Op {
    GetNode,
    ListDocs,
    ListClaims,
    EdgesFrom,
    Search,
}

impl Op {
    fn name(self) -> &'static str {
        match self {
            Op::GetNode => "get_node",
            Op::ListDocs => "nodes_by_type(Doc)",
            Op::ListClaims => "nodes_by_type(Claim)",
            Op::EdgesFrom => "edges_from(doc)",
            Op::Search => "search_text(3 words, limit 32)",
        }
    }
}

async fn run_op(
    store: &OmnigraphStore,
    ctx: &TenantCtx,
    at: &Ref,
    op: Op,
    d: &Probes,
) -> Result<usize, StoreError> {
    match op {
        Op::GetNode => {
            let n = store.get_node(ctx, at, d.claim).await?;
            Ok(usize::from(n.is_some()))
        }
        Op::ListDocs => Ok(store
            .nodes_by_type(ctx, at, &TypeName::new("Doc"))
            .await?
            .len()),
        Op::ListClaims => Ok(store
            .nodes_by_type(ctx, at, &TypeName::new("Claim"))
            .await?
            .len()),
        Op::EdgesFrom => Ok(store.edges_from(ctx, at, d.doc, None).await?.len()),
        Op::Search => Ok(store
            .search_text(ctx, at, "payment renewal discount", None, 32)
            .await?
            .len()),
    }
}

struct Probes {
    claim: NodeId,
    doc: NodeId,
}

async fn fresh_store(root: &str, s3: bool) -> OmnigraphStore {
    let mut config = OmnigraphConfig::new(root.to_owned());
    // Garage ignores conditional writes; this only matters for a purge, which this test never runs.
    config.allow_unconditional_pointer = s3;
    // Spec 0092 knobs, for runs that compare settings: KO_READ_COST_COMPACT_EVERY (0 = never) and
    // KO_READ_COST_BUDGET_MB. Unset, the defaults of the store are measured.
    if let Some(n) = std::env::var("KO_READ_COST_COMPACT_EVERY")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        config.compact_every_commits = n;
    }
    if let Some(mb) = std::env::var("KO_READ_COST_BUDGET_MB")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        config.cache_budget_bytes = mb << 20;
    }
    OmnigraphStore::open(config).await.unwrap()
}

/// What the handle says it holds (spec 0092): images, estimated MiB, whether the table fit.
async fn held(store: &OmnigraphStore, ctx: &TenantCtx) -> String {
    match store.cache_stats(ctx).await {
        Ok(s) => format!(
            "held_images={} est_mb={:.0} budget_mb={:.0} too_big={}",
            s.images,
            s.bytes as f64 / 1048576.0,
            s.budget as f64 / 1048576.0,
            s.too_big
        ),
        Err(e) => format!("held=unknown({e})"),
    }
}

// ---- the measurement ---------------------------------------------------------------------------

async fn measure_size(size: usize) {
    let s3_uri = std::env::var("KO_TEST_S3_URI").ok();
    let (backend, root, bucket, _tmp) = match &s3_uri {
        Some(uri) => {
            let rest = uri.strip_prefix("s3://").expect("s3://bucket/prefix");
            let (bucket, base) = rest.split_once('/').unwrap_or((rest, ""));
            let base = base.trim_matches('/');
            let key = format!("size-{size}-{}", TenantId::new());
            let root = if base.is_empty() {
                format!("s3://{bucket}/{key}")
            } else {
                format!("s3://{bucket}/{base}/{key}")
            };
            ("s3", root, bucket.to_owned(), None)
        }
        None => {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_string_lossy().into_owned();
            ("local", root, String::new(), Some(dir))
        }
    };
    let s3 = backend == "s3";
    let m = Ctx {
        size,
        backend,
        log: RequestLog {
            container: if s3 {
                std::env::var("KO_READ_COST_GARAGE").ok()
            } else {
                None
            },
            bucket,
        },
    };
    let load_limit = Duration::from_secs(
        std::env::var("KO_READ_COST_LOAD_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(600),
    );
    let data = dataset(size);
    println!(
        "DATA size={size} backend={backend} nodes={} edges={} docs={} claims={} payload_bytes={} \
         (image limits: 2000 rows, 4194304 bytes of body text)",
        data.nodes, data.edges, data.docs, data.claims, data.payload_bytes
    );
    let probes = Probes {
        claim: data.probe_claim,
        doc: data.probe_doc,
    };
    let tenant = TenantId::new();
    let ctx = ctx_of(tenant);

    // ---- load: bulk commits of 200 items, then `BACK` small commits (the tail) --------------
    let tail_item = (size / 100).clamp(2, 10);
    let tail_total = (tail_item * BACK).min(size / 2);
    let bulk_total = size - tail_total;
    let started = Instant::now();
    let load_mark = m.log.mark();
    {
        let store = fresh_store(&root, s3).await;
        store.create_graph(&ctx, meta(0)).await.unwrap();
        let mut commits = 0usize;
        let mut written = 0usize;
        let mut seq = 1i64;
        let mut chunks: Vec<(usize, usize)> = Vec::new();
        let mut at = 0;
        while at < bulk_total {
            let end = (at + bulk_commit_items()).min(bulk_total);
            chunks.push((at, end));
            at = end;
        }
        let mut at = bulk_total;
        while at < size {
            let end = (at + tail_item).min(size);
            chunks.push((at, end));
            at = end;
        }
        for (a, b) in chunks {
            if started.elapsed() > load_limit {
                println!(
                    "ABORT size={size} backend={backend}: loading took more than {}s; stopped after {commits} commits / {written} of {size} items; size not reached",
                    load_limit.as_secs()
                );
                return;
            }
            store
                .commit(
                    &ctx,
                    &BranchName::main(),
                    None,
                    changeset(&data.items[a..b]),
                    meta(seq),
                )
                .await
                .unwrap();
            seq += 1;
            commits += 1;
            written = b;
        }
        let reqs = m.log.since(load_mark).await;
        println!(
            "LOAD size={size} backend={backend} items={size} commits={commits} (bulk {} items each, then {} of {} items) secs={:.1} requests=\"{}\"",
            bulk_commit_items(),
            BACK,
            tail_item,
            started.elapsed().as_secs_f64(),
            m.fmt_reqs(&reqs)
        );
    }

    // ---- what is the head, what is 50 commits back --------------------------------------------
    let probe_store = fresh_store(&root, s3).await;
    let t = Instant::now();
    let mark = m.log.mark();
    let log = probe_store
        .log(&ctx, &Ref::main(), BACK + 10)
        .await
        .unwrap();
    let reqs = m.log.since(mark).await;
    m.result(
        "log(main, 60)",
        "cold handle",
        t.elapsed(),
        &reqs,
        log.len(),
        "",
    );
    assert!(log.len() > BACK, "log shorter than {BACK}: {}", log.len());
    let head: CommitId = probe_store.resolve(&ctx, &Ref::main()).await.unwrap();
    assert_eq!(log[0].id, head, "log is not newest first");
    let old: CommitId = log[BACK].id.clone();
    drop(probe_store);
    let at_head = Ref::Commit(head.clone());
    let at_old = Ref::Commit(old.clone());
    let main_ref = Ref::main();

    // ---- open the tenant cold -----------------------------------------------------------------
    for i in 0..3 {
        let rss0 = rss_mb();
        let store = fresh_store(&root, s3).await;
        m.once(
            "open tenant cold: resolve(main)",
            if i == 0 { "first" } else { "again, new handle" },
            "",
            || async {
                store.resolve(&ctx, &Ref::main()).await?;
                Ok(1)
            },
        )
        .await;
        m.once("get_commit(head)", "handle just opened", "", || async {
            store.get_commit(&ctx, &head).await?;
            Ok(1)
        })
        .await;
        println!(
            "RSS size={size} backend={backend} after=\"open + resolve + get_commit (handle {i})\" rss_mb={:.0} delta_mb={:.0}",
            rss_mb(),
            rss_mb() - rss0
        );
    }

    // ---- head and 50 commits back, per operation ---------------------------------------------
    for op in [
        Op::GetNode,
        Op::ListDocs,
        Op::ListClaims,
        Op::EdgesFrom,
        Op::Search,
    ] {
        let rss0 = rss_mb();
        let store = fresh_store(&root, s3).await;
        let name = op.name();
        // The first read of a handle at the head commit (pinned, as a View reads it).
        m.once(
            &format!("{name} @head"),
            "first read of a cold handle",
            "",
            || run_op(&store, &ctx, &at_head, op, &probes),
        )
        .await;
        m.repeat(&format!("{name} @head"), "repeat, same handle", 3, || {
            run_op(&store, &ctx, &at_head, op, &probes)
        })
        .await;
        println!(
            "RSS size={size} backend={backend} after=\"{name} @head x4 on one fresh handle\" rss_mb={:.0} delta_mb={:.0} {}",
            rss_mb(),
            rss_mb() - rss0,
            held(&store, &ctx).await
        );
        // 50 commits back, on the same (warm at head) handle.
        m.once(
            &format!("{name} @{BACK} back"),
            "first read of that commit",
            "",
            || run_op(&store, &ctx, &at_old, op, &probes),
        )
        .await;
        m.repeat(&format!("{name} @{BACK} back"), "repeat", 3, || {
            run_op(&store, &ctx, &at_old, op, &probes)
        })
        .await;
        println!(
            "RSS size={size} backend={backend} after=\"{name} also @{BACK} back\" rss_mb={:.0} delta_mb={:.0} {}",
            rss_mb(),
            rss_mb() - rss0,
            held(&store, &ctx).await
        );
        // Back at the head: is it still served from memory?
        m.repeat(
            &format!("{name} @head"),
            "after reading the old commit",
            2,
            || run_op(&store, &ctx, &at_head, op, &probes),
        )
        .await;
        // The same read through the branch name instead of the pinned commit.
        m.repeat(&format!("{name} @main"), "branch ref, repeat", 2, || {
            run_op(&store, &ctx, &main_ref, op, &probes)
        })
        .await;
        // A cold handle reading the old commit directly.
        let cold = fresh_store(&root, s3).await;
        m.once(
            &format!("{name} @{BACK} back"),
            "first read of a cold handle",
            "",
            || run_op(&cold, &ctx, &at_old, op, &probes),
        )
        .await;
    }

    // ---- the first read after a new commit ---------------------------------------------------
    let mut seq = 10_000i64;
    for op in [Op::GetNode, Op::ListDocs, Op::EdgesFrom, Op::Search] {
        let store = fresh_store(&root, s3).await;
        run_op(&store, &ctx, &at_head, op, &probes).await.unwrap();
        run_op(&store, &ctx, &main_ref, op, &probes).await.unwrap();
        // One small ingest of ten new items by the same handle.
        let extra = dataset(10);
        seq += 1;
        let mut new_head = None;
        m.once("commit of 10 items", "same handle, warm", "", || async {
            let c = store
                .commit(
                    &ctx,
                    &BranchName::main(),
                    None,
                    changeset(&extra.items),
                    meta(seq),
                )
                .await?;
            new_head = Some(c.id);
            Ok(10)
        })
        .await;
        let at_new = Ref::Commit(new_head.unwrap());
        let name = op.name();
        m.once(
            &format!("{name} after a new commit"),
            "first read, pinned to the new commit",
            "",
            || run_op(&store, &ctx, &at_new, op, &probes),
        )
        .await;
        m.repeat(&format!("{name} after a new commit"), "repeat", 3, || {
            run_op(&store, &ctx, &at_new, op, &probes)
        })
        .await;
        // A second ingest, read through the branch name this time.
        let extra = dataset(10);
        seq += 1;
        store
            .commit(
                &ctx,
                &BranchName::main(),
                None,
                changeset(&extra.items),
                meta(seq),
            )
            .await
            .unwrap();
        m.once(
            &format!("{name} after a new commit"),
            "first read, branch ref",
            "",
            || run_op(&store, &ctx, &main_ref, op, &probes),
        )
        .await;
    }
    println!("DONE size={size} backend={backend}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_cost_at_size() {
    let Ok(sizes) = std::env::var("KO_READ_COST_SIZES") else {
        eprintln!("read_cost_at_size: skipped (KO_READ_COST_SIZES is not set)");
        return;
    };
    for size in sizes
        .split(',')
        .filter_map(|s| s.trim().parse::<usize>().ok())
    {
        measure_size(size).await;
    }
}
