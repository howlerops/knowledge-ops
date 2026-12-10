//! Spike 0116 measurement driver. One JSON line per measurement on stdout.
//!
//!   bench init
//!   bench seed --from 0 --to 100000
//!   bench writes --writers 8 --size 10 --mode update|new [--unconditional] --secs 15 --max-rows 20000 --nodes N
//!   bench reads --op get|get_branch|list_first|list_all|old_get|older_get|old_list_first|history|log|search|edges
//!               --readers 64 --secs 10 [--iters 3] --nodes N --seed-commits C
//!   bench hot --updates 1000 --nodes N
//!   bench sizes
//!   bench erase --targets 100 --versions 5 --nodes N
//!
//! The data is deterministic: node i has a fixed id and type; per block of ten nodes there is one
//! Doc, one Entity and eight Claims, and the Doc `contains` four of the Claims.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, EdgeId, LabelSet, Node, NodeId, Region,
    TenantCtx, TenantId, TypeName,
};
use ko_pg_store_spike::{PgStore, connect_with};
use ko_store::{ChangeSet, Purge, Ref, Replacement, Store, StoreError};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

const TENANT: u128 = 0x0116_0000_0000_0000_0000_0000_0000_0116;
const COMMIT_NODES: usize = 200;

fn tenant_ctx() -> TenantCtx {
    TenantCtx::new(
        TenantId::from_uuid(Uuid::from_u128(TENANT)),
        Region::new("us-east"),
        Actor::System,
    )
}

fn nid(i: u64) -> NodeId {
    NodeId::from_uuid(Uuid::from_u128(
        0x7000_0000_0000_0000_0000_0000_0000_0000 + i as u128,
    ))
}

fn eid(i: u64) -> EdgeId {
    EdgeId::from_uuid(Uuid::from_u128(
        0x8000_0000_0000_0000_0000_0000_0000_0000 + i as u128,
    ))
}

fn ty_of(i: u64) -> &'static str {
    match i % 10 {
        0 => "Doc",
        1 => "Entity",
        _ => "Claim",
    }
}

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9e3779b97f4a7c15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// A word from a skewed vocabulary of 8,000 words.
    fn word(&mut self) -> String {
        let u = self.unit();
        format!("w{}", (8000.0 * u * u * u) as u64)
    }
    fn words(&mut self, n: usize) -> String {
        (0..n).map(|_| self.word()).collect::<Vec<_>>().join(" ")
    }
}

fn make_node(i: u64, version: u64) -> Node {
    let mut r = Rng::new(i * 1_000_003 + version);
    let mut props = BTreeMap::new();
    match i % 10 {
        0 => {
            props.insert("title".to_owned(), json!(r.words(8)));
            props.insert("body".to_owned(), json!(r.words(40)));
        }
        1 => {
            props.insert("name".to_owned(), json!(r.words(3)));
            props.insert("summary".to_owned(), json!(r.words(20)));
        }
        _ => {
            props.insert("statement".to_owned(), json!(r.words(50)));
            props.insert("source".to_owned(), json!(format!("doc-{}", i / 10)));
            props.insert(
                "confidence".to_owned(),
                json!(0.5 + (r.below(50) as f64) / 100.0),
            );
            props.insert("kind".to_owned(), json!("claim"));
        }
    }
    Node {
        id: nid(i),
        ty: TypeName::new(ty_of(i)),
        props,
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn meta(n: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("bench {n}"),
        derived_from: vec![],
        at: DateTime::<Utc>::from_timestamp(1_700_000_000 + n, 0).unwrap_or_default(),
    }
}

// ---------------------------------------------------------------------------------------------

struct Args(Vec<String>);
impl Args {
    fn get(&self, k: &str) -> Option<String> {
        let key = format!("--{k}");
        self.0
            .iter()
            .position(|a| *a == key)
            .and_then(|i| self.0.get(i + 1).cloned())
    }
    fn num(&self, k: &str, default: u64) -> u64 {
        self.get(k).and_then(|v| v.parse().ok()).unwrap_or(default)
    }
    fn flag(&self, k: &str) -> bool {
        self.0.contains(&format!("--{k}"))
    }
}

fn load1() -> f64 {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|x| x.parse().ok()))
        .unwrap_or(-1.0)
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn summarize(mut ms: Vec<f64>) -> Value {
    ms.sort_by(|a, b| a.total_cmp(b));
    json!({"n": ms.len(), "p50_ms": r3(pct(&ms, 0.5)), "p95_ms": r3(pct(&ms, 0.95)), "p99_ms": r3(pct(&ms, 0.99)), "max_ms": r3(pct(&ms, 1.0))})
}

fn url() -> String {
    std::env::var("KO_BENCH_URL")
        .unwrap_or_else(|_| "postgres://ko@127.0.0.1:55432/ko_w116".to_owned())
}

fn merge(mut a: Value, b: Value) -> Value {
    if let (Some(x), Value::Object(y)) = (a.as_object_mut(), b) {
        x.extend(y);
    }
    a
}

#[tokio::main]
async fn main() -> Result<(), StoreError> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cmd = argv.first().cloned().unwrap_or_default();
    let args = Args(argv);
    let pool_size = (args.num("writers", 1).max(args.num("readers", 1)) + 6) as u32;
    // Diagnostic only: `--sync-off` sets synchronous_commit=off for this run's sessions.
    let extra: Vec<(&str, &str)> = if args.flag("sync-off") {
        vec![("synchronous_commit", "off")]
    } else {
        vec![]
    };
    let pool = connect_with(&url(), None, pool_size, &extra).await?;
    let mut store = PgStore::new(pool.clone());
    if args.flag("group") {
        store = store.with_group_commit(args.num("group-max", 64) as usize);
    }
    let ctx = tenant_ctx();
    match cmd.as_str() {
        "init" => {
            store.migrate().await?;
            if !store.graph_exists(&ctx).await? {
                store.create_graph(&ctx, meta(0)).await?;
            }
            println!("{}", json!({"event": "init"}));
        }
        "seed" => seed(&store, &ctx, &args).await?,
        "writes" => writes(&store, &ctx, &args).await?,
        "reads" => reads(&store, &ctx, &args).await?,
        "hot" => hot(&store, &ctx, &args).await?,
        "sizes" => sizes(&store).await?,
        "reset" => reset(&store, &args).await?,
        "mergetest" => mergetest(&store, &ctx, &args).await?,
        "wipe" => {
            // Drops every table of the spike so the next seed is a clean bulk load.
            for t in [
                "node_versions",
                "edge_versions",
                "commits",
                "branches",
                "lines",
                "graphs",
            ] {
                sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {t}")))
                    .execute(&pool)
                    .await
                    .map_err(|e| StoreError::Backend(e.to_string()))?;
            }
            println!("{}", json!({"event": "wipe"}));
        }
        "erase" => erase(&store, &ctx, &args).await?,
        other => eprintln!("unknown command {other:?}"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------

async fn seed(store: &PgStore, ctx: &TenantCtx, a: &Args) -> Result<(), StoreError> {
    let (from, to) = (a.num("from", 0), a.num("to", 10_000));
    let start = Instant::now();
    let l0 = load1();
    let mut i = from;
    let mut commits = 0u64;
    let mut commit_ms = Vec::new();
    let main = BranchName::main();
    while i < to {
        let end = (i + COMMIT_NODES as u64).min(to);
        let mut cs = ChangeSet::new();
        for k in i..end {
            cs.put_node(make_node(k, 0));
            if k % 10 == 0 {
                // the Doc contains four Claims of its block (nodes k+2..k+5), in the same commit
                // when the block is whole in this commit (blocks are aligned to 10 and 200).
                for c in 0..4u64 {
                    if k + 2 + c < end {
                        cs.put_edge(Edge {
                            id: eid(k / 10 * 4 + c),
                            ty: TypeName::new("contains"),
                            from: nid(k),
                            to: nid(k + 2 + c),
                            props: Default::default(),
                        });
                    }
                }
            }
        }
        let t = Instant::now();
        store
            .commit(ctx, &main, None, cs, meta(i as i64 + 1))
            .await?;
        commit_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        commits += 1;
        i = end;
    }
    let secs = start.elapsed().as_secs_f64();
    let t = Instant::now();
    sqlx::query("ANALYZE")
        .execute(store.pool())
        .await
        .map_err(|e| StoreError::Backend(e.to_string()))?;
    println!(
        "{}",
        merge(
            json!({"event": "seed", "from": from, "to": to, "commits": commits, "secs": r3(secs),
                   "nodes_per_s": r3((to - from) as f64 / secs), "analyze_s": r3(t.elapsed().as_secs_f64()),
                   "load_start": l0, "load_end": load1()}),
            summarize(commit_ms)
        )
    );
    Ok(())
}

async fn writes(store: &PgStore, ctx: &TenantCtx, a: &Args) -> Result<(), StoreError> {
    let writers = a.num("writers", 1) as usize;
    let size = a.num("size", 10) as usize;
    let secs = a.num("secs", 15);
    let max_rows = a.num("max-rows", 20_000);
    let nodes = a.num("nodes", 10_000);
    let mode = a.get("mode").unwrap_or_else(|| "update".to_owned());
    let uncond = a.flag("unconditional");
    let backoff_us = a.num("backoff-us", 0);
    let run = a.num("run", 0);
    let rows = Arc::new(AtomicU64::new(0));
    let next_new = Arc::new(AtomicU64::new(1_000_000_000 + run * 10_000_000));
    let attempts = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let main = BranchName::main();
    let head0 = store.resolve(ctx, &Ref::main()).await?;
    let l0 = load1();
    let start = Instant::now();
    let deadline = start + Duration::from_secs(secs);
    let mut tasks = Vec::new();
    for w in 0..writers {
        let (store, ctx, main) = (store.clone(), ctx.clone(), main.clone());
        let (rows, next_new, attempts, stop) = (
            rows.clone(),
            next_new.clone(),
            attempts.clone(),
            stop.clone(),
        );
        let (mode, head0) = (mode.clone(), head0.clone());
        tasks.push(tokio::spawn(async move {
            let mut rng = Rng::new(w as u64 + 1 + run * 1000);
            let mut exp: CommitId = head0;
            let mut lat = Vec::new();
            let mut errors = 0u64;
            let mut seq = 0u64;
            while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
                seq += 1;
                let mut cs = ChangeSet::new();
                if mode == "new" {
                    for _ in 0..size {
                        let id = next_new.fetch_add(1, Ordering::Relaxed);
                        let mut n = make_node(id * 10 + 2, 0); // a Claim
                        n.id = nid(id);
                        cs.put_node(n);
                    }
                } else {
                    let mut seen = std::collections::BTreeSet::new();
                    while seen.len() < size {
                        let i = rng.below(nodes);
                        if seen.insert(i) {
                            cs.put_node(make_node(i, 1 + (w as u64) * 1_000_000 + seq + run * 77));
                        }
                    }
                }
                let t = Instant::now();
                loop {
                    attempts.fetch_add(1, Ordering::Relaxed);
                    let r = store
                        .commit(
                            &ctx,
                            &main,
                            if uncond { None } else { Some(&exp) },
                            cs.clone(),
                            meta(0),
                        )
                        .await;
                    match r {
                        Ok(c) => {
                            exp = c.id;
                            break;
                        }
                        Err(StoreError::HeadMoved { actual, .. }) => {
                            exp = CommitId::new(actual);
                            if backoff_us > 0 {
                                tokio::time::sleep(Duration::from_micros(rng.below(backoff_us)))
                                    .await;
                            }
                            if Instant::now() > deadline + Duration::from_secs(30) {
                                errors += 1;
                                break;
                            }
                        }
                        Err(_) => {
                            errors += 1;
                            break;
                        }
                    }
                }
                lat.push(t.elapsed().as_secs_f64() * 1000.0);
                if rows.fetch_add(size as u64, Ordering::Relaxed) + size as u64 >= max_rows {
                    stop.store(true, Ordering::Relaxed);
                }
            }
            (lat, errors)
        }));
    }
    let mut lat = Vec::new();
    let mut errors = 0;
    for t in tasks {
        let (l, e) = t.await.map_err(|e| StoreError::Backend(e.to_string()))?;
        lat.extend(l);
        errors += e;
    }
    let elapsed = start.elapsed().as_secs_f64();
    let commits = lat.len() as f64;
    let att = attempts.load(Ordering::Relaxed);
    println!(
        "{}",
        merge(
            json!({"event": "writes", "writers": writers, "size": size, "mode": mode, "unconditional": uncond, "sync_off": a.flag("sync-off"), "group": a.flag("group"), "backoff_us": backoff_us,
                   "nodes_stored": nodes, "secs": r3(elapsed), "commits": lat.len(), "attempts": att,
                   "retries_per_commit": r3((att as f64 - commits) / commits.max(1.0)),
                   "commits_per_s": r3(commits / elapsed), "node_rows_per_s": r3(commits * size as f64 / elapsed),
                   "errors": errors, "load_start": l0, "load_end": load1()}),
            summarize(lat)
        )
    );
    Ok(())
}

async fn commit_by_depth(store: &PgStore, depth: i32) -> Result<CommitId, StoreError> {
    let id: String = sqlx::query_scalar(
        "SELECT id FROM commits WHERE tenant = $1 AND depth = $2 ORDER BY seq LIMIT 1",
    )
    .bind(Uuid::from_u128(TENANT))
    .bind(depth)
    .fetch_one(store.pool())
    .await
    .map_err(|e| StoreError::Backend(e.to_string()))?;
    Ok(CommitId::new(id))
}

async fn reads(store: &PgStore, ctx: &TenantCtx, a: &Args) -> Result<(), StoreError> {
    let op = a.get("op").unwrap_or_else(|| "get".to_owned());
    let readers = a.num("readers", 1) as usize;
    let secs = a.num("secs", 10);
    let iters = a.num("iters", 0);
    let nodes = a.num("nodes", 10_000);
    let seed_commits = a.num("seed-commits", nodes / COMMIT_NODES as u64) as i32;
    let head = store.resolve(ctx, &Ref::main()).await?;
    let old = commit_by_depth(store, (seed_commits - 50).max(1)).await?;
    let older = commit_by_depth(store, (seed_commits / 10).max(1)).await?;
    let old_nodes = (((seed_commits - 50).max(1) as u64) * COMMIT_NODES as u64).min(nodes);
    let older_nodes = (((seed_commits / 10).max(1) as u64) * COMMIT_NODES as u64).min(nodes);
    let l0 = load1();
    let start = Instant::now();
    let deadline = start + Duration::from_secs(secs);
    let mut tasks = Vec::new();
    let returned = Arc::new(AtomicU64::new(0));
    for r in 0..readers {
        let (store, ctx, op) = (store.clone(), ctx.clone(), op.clone());
        let (head, old, older, returned) =
            (head.clone(), old.clone(), older.clone(), returned.clone());
        tasks.push(tokio::spawn(async move {
            let mut rng = Rng::new(r as u64 + 99);
            let mut lat = Vec::new();
            let mut errors = 0u64;
            let mut k = 0u64;
            loop {
                if iters > 0 {
                    if k >= iters {
                        break;
                    }
                } else if Instant::now() >= deadline {
                    break;
                }
                k += 1;
                let t = Instant::now();
                let res: Result<u64, StoreError> = async {
                    Ok(match op.as_str() {
                        "get" => store
                            .get_node(&ctx, &Ref::Commit(head.clone()), nid(rng.below(nodes)))
                            .await?
                            .map_or(0, |_| 1),
                        "get_branch" => store
                            .get_node(&ctx, &Ref::main(), nid(rng.below(nodes)))
                            .await?
                            .map_or(0, |_| 1),
                        "old_get" => store
                            .get_node(&ctx, &Ref::Commit(old.clone()), nid(rng.below(old_nodes)))
                            .await?
                            .map_or(0, |_| 1),
                        "older_get" => store
                            .get_node(
                                &ctx,
                                &Ref::Commit(older.clone()),
                                nid(rng.below(older_nodes)),
                            )
                            .await?
                            .map_or(0, |_| 1),
                        "list_first" => store
                            .nodes_by_type_page(
                                &ctx,
                                &Ref::Commit(head.clone()),
                                &TypeName::new("Doc"),
                                None,
                                50,
                            )
                            .await?
                            .len() as u64,
                        "list_page_mid" => {
                            let after = nid(rng.below(nodes / 10) * 10);
                            store
                                .nodes_by_type_page(
                                    &ctx,
                                    &Ref::Commit(head.clone()),
                                    &TypeName::new("Doc"),
                                    Some(after),
                                    50,
                                )
                                .await?
                                .len() as u64
                        }
                        "list_all" => store
                            .nodes_by_type(&ctx, &Ref::Commit(head.clone()), &TypeName::new("Doc"))
                            .await?
                            .len() as u64,
                        "old_list_first" => store
                            .nodes_by_type_page(
                                &ctx,
                                &Ref::Commit(old.clone()),
                                &TypeName::new("Doc"),
                                None,
                                50,
                            )
                            .await?
                            .len() as u64,
                        "old_list_all" => store
                            .nodes_by_type(&ctx, &Ref::Commit(old.clone()), &TypeName::new("Doc"))
                            .await?
                            .len() as u64,
                        "history" => store
                            .node_history(
                                &ctx,
                                &Ref::Commit(head.clone()),
                                nid(rng.below(nodes)),
                                50,
                            )
                            .await?
                            .len() as u64,
                        "log" => {
                            store.log(&ctx, &Ref::Commit(head.clone()), 50).await?.len() as u64
                        }
                        "search" => {
                            let q = format!("{} {} {}", rng.word(), rng.word(), rng.word());
                            store
                                .search_text(&ctx, &Ref::Commit(head.clone()), &q, None, 10)
                                .await?
                                .len() as u64
                        }
                        "edges" => store
                            .edges_from(
                                &ctx,
                                &Ref::Commit(head.clone()),
                                nid(rng.below(nodes / 10) * 10),
                                None,
                            )
                            .await?
                            .len() as u64,
                        other => return Err(StoreError::Backend(format!("unknown op {other}"))),
                    })
                }
                .await;
                match res {
                    Ok(n) => {
                        returned.fetch_add(n, Ordering::Relaxed);
                        lat.push(t.elapsed().as_secs_f64() * 1000.0);
                    }
                    Err(_) => errors += 1,
                }
            }
            (lat, errors)
        }));
    }
    let mut lat = Vec::new();
    let mut errors = 0;
    for t in tasks {
        let (l, e) = t.await.map_err(|e| StoreError::Backend(e.to_string()))?;
        lat.extend(l);
        errors += e;
    }
    let elapsed = start.elapsed().as_secs_f64();
    let n = lat.len() as f64;
    println!(
        "{}",
        merge(
            json!({"event": "reads", "op": op, "readers": readers, "nodes_stored": nodes, "secs": r3(elapsed),
                   "per_s": r3(n / elapsed), "rows_returned_per_op": r3(returned.load(Ordering::Relaxed) as f64 / n.max(1.0)),
                   "errors": errors, "load_start": l0, "load_end": load1()}),
            summarize(lat)
        )
    );
    Ok(())
}

/// One node updated many times: the cost of a long history on a read of the head.
async fn hot(store: &PgStore, ctx: &TenantCtx, a: &Args) -> Result<(), StoreError> {
    let updates = a.num("updates", 1000);
    let nodes = a.num("nodes", 10_000);
    let hot_id = 7u64; // a Claim in the first block
    let main = BranchName::main();
    let t = Instant::now();
    for v in 0..updates {
        let mut cs = ChangeSet::new();
        cs.put_node(make_node(hot_id, 5_000_000 + v));
        store.commit(ctx, &main, None, cs, meta(0)).await?;
    }
    let write_s = t.elapsed().as_secs_f64();
    let head = Ref::Commit(store.resolve(ctx, &Ref::main()).await?);
    let mut get_ms = Vec::new();
    let mut hist_ms = Vec::new();
    let mut list_ms = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        store.get_node(ctx, &head, nid(hot_id)).await?;
        get_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let t = Instant::now();
        store.node_history(ctx, &head, nid(hot_id), 50).await?;
        hist_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    for _ in 0..20 {
        let t = Instant::now();
        store
            .nodes_by_type_page(ctx, &head, &TypeName::new("Claim"), Some(nid(0)), 50)
            .await?;
        list_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    println!(
        "{}",
        json!({"event": "hot", "updates": updates, "nodes_stored": nodes, "write_s": r3(write_s),
               "get": summarize(get_ms), "history_50": summarize(hist_ms), "claim_page_after_first": summarize(list_ms)})
    );
    Ok(())
}

async fn sizes(store: &PgStore) -> Result<(), StoreError> {
    let be = |e: sqlx::Error| StoreError::Backend(e.to_string());
    let rows = sqlx::query(
        "SELECT c.relname, c.relkind::text AS kind, pg_relation_size(c.oid) AS bytes, c.reltuples::bigint AS tuples \
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = 'public' AND c.relkind IN ('r', 'i') ORDER BY c.relname",
    )
    .fetch_all(store.pool())
    .await
    .map_err(be)?;
    let mut out = Vec::new();
    for r in &rows {
        let name: String = r.try_get("relname").map_err(be)?;
        let kind: String = r.try_get("kind").map_err(be)?;
        let bytes: i64 = r.try_get("bytes").map_err(be)?;
        let tuples: i64 = r.try_get("tuples").map_err(be)?;
        out.push(json!({"name": name, "kind": kind, "mib": r3(bytes as f64 / 1_048_576.0), "reltuples": tuples}));
    }
    let toast: i64 = sqlx::query_scalar(
        "SELECT coalesce(sum(pg_relation_size(reltoastrelid)), 0)::bigint FROM pg_class WHERE relname IN ('node_versions', 'edge_versions', 'commits') AND reltoastrelid <> 0",
    )
    .fetch_one(store.pool())
    .await
    .map_err(be)?;
    let counts = sqlx::query(
        "SELECT (SELECT count(*) FROM node_versions) AS nv, (SELECT count(DISTINCT node_id) FROM node_versions) AS nodes, \
         (SELECT count(*) FROM edge_versions) AS ev, (SELECT count(*) FROM commits) AS commits",
    )
    .fetch_one(store.pool())
    .await
    .map_err(be)?;
    let total: i64 = sqlx::query_scalar("SELECT pg_database_size(current_database())")
        .fetch_one(store.pool())
        .await
        .map_err(be)?;
    println!(
        "{}",
        json!({"event": "sizes", "relations": out, "toast_mib": r3(toast as f64 / 1_048_576.0),
               "node_versions_rows": counts.try_get::<i64, _>("nv").map_err(be)?,
               "distinct_nodes": counts.try_get::<i64, _>("nodes").map_err(be)?,
               "edge_versions_rows": counts.try_get::<i64, _>("ev").map_err(be)?,
               "commits": counts.try_get::<i64, _>("commits").map_err(be)?,
               "database_mib": r3(total as f64 / 1_048_576.0)})
    );
    Ok(())
}

async fn wal_lsn(store: &PgStore) -> Result<i64, StoreError> {
    sqlx::query_scalar("SELECT (pg_current_wal_lsn() - '0/0'::pg_lsn)::bigint")
        .fetch_one(store.pool())
        .await
        .map_err(|e| StoreError::Backend(e.to_string()))
}

/// Erasure at the current size: `targets` nodes each get `versions` old versions holding a marker
/// text, a commit then replaces the text (the erasure itself, one commit of `targets` nodes), and
/// `purge_history` rewrites every older version. Then the physical side: dead tuples, VACUUM.
async fn erase(store: &PgStore, ctx: &TenantCtx, a: &Args) -> Result<(), StoreError> {
    let be = |e: sqlx::Error| StoreError::Backend(e.to_string());
    let targets = a.num("targets", 100);
    let versions = a.num("versions", 5);
    let nodes = a.num("nodes", 100_000);
    let remove = a.flag("remove");
    let marker = format!("zebrafish{}", a.num("run", 0));
    let main = BranchName::main();
    // targets: Claims spread over the graph
    let ids: Vec<u64> = (0..targets)
        .map(|k| (k * (nodes / targets.max(1)) / 10) * 10 + 2)
        .collect();
    for v in 0..versions {
        let mut cs = ChangeSet::new();
        for &i in &ids {
            let mut n = make_node(i, 9_000_000 + v);
            n.props.insert(
                "statement".to_owned(),
                json!(format!("{marker} secret {v} of {i}")),
            );
            cs.put_node(n);
        }
        store.commit(ctx, &main, None, cs, meta(0)).await?;
    }
    let mut cs = ChangeSet::new();
    for &i in &ids {
        let mut n = make_node(i, 9_100_000);
        n.props.insert("statement".to_owned(), json!("[erased]"));
        cs.put_node(n);
    }
    let boundary = store.commit(ctx, &main, None, cs, meta(0)).await?;
    // more commits after the boundary, as in life
    let mut cs = ChangeSet::new();
    cs.put_node(make_node(3, 9_200_000));
    store.commit(ctx, &main, None, cs, meta(0)).await?;

    let count_marker = |m: String| async move {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM node_versions WHERE tenant = $1 AND props::text LIKE $2",
        )
        .bind(Uuid::from_u128(TENANT))
        .bind(format!("%{m}%"))
        .fetch_one(&store.pool().clone())
        .await
        .map_err(be)?;
        Ok::<i64, StoreError>(n)
    };
    let before_rows = count_marker(marker.clone()).await?;
    let mut purge = Purge::new(boundary.id.clone());
    for &i in &ids {
        purge.nodes.insert(
            nid(i),
            if remove {
                Replacement::Remove
            } else {
                Replacement::Props(
                    [("statement".to_owned(), json!("[erased]"))]
                        .into_iter()
                        .collect(),
                )
            },
        );
    }
    sqlx::query("CHECKPOINT")
        .execute(store.pool())
        .await
        .map_err(be)?;
    let wal0 = wal_lsn(store).await?;
    let t = Instant::now();
    let done = store.purge_history(ctx, &purge).await?;
    let purge_s = t.elapsed().as_secs_f64();
    let wal1 = wal_lsn(store).await?;
    let after_rows = count_marker(marker.clone()).await?;
    let t = Instant::now();
    let again = store.purge_history(ctx, &purge).await?;
    let again_s = t.elapsed().as_secs_f64();
    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(store.pool())
        .await
        .ok();
    let dead: i64 = sqlx::query_scalar(
        "SELECT n_dead_tup FROM pg_stat_user_tables WHERE relname = 'node_versions'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap_or(-1);
    let t = Instant::now();
    if !a.flag("no-vacuum") {
        sqlx::query("VACUUM node_versions")
            .execute(store.pool())
            .await
            .map_err(be)?;
    }
    let vacuum_s = t.elapsed().as_secs_f64();
    println!(
        "{}",
        json!({"event": "erase", "nodes_stored": nodes, "targets": targets, "versions_each": versions, "remove": remove,
               "marker_rows_before_purge": before_rows, "marker_rows_after_purge": after_rows,
               "purge_s": r3(purge_s), "purge_versions": done.versions, "purge_commits": done.commits.len(),
               "second_purge_s": r3(again_s), "second_purge_versions": again.versions,
               "wal_mib": r3((wal1 - wal0) as f64 / 1_048_576.0), "n_dead_tup_after": dead, "vacuum_s": r3(vacuum_s),
               "marker": marker})
    );
    Ok(())
}

/// Puts the graph back to the state right after seeding (`--seed-commits` commits on main):
/// deletes every later commit and version, so each measurement starts from the same data.
async fn reset(store: &PgStore, a: &Args) -> Result<(), StoreError> {
    let be = |e: sqlx::Error| StoreError::Backend(e.to_string());
    let depth = a.num("seed-commits", 50) as i32;
    let tenant = Uuid::from_u128(TENANT);
    let t = Instant::now();
    let mut tx = store.pool().begin().await.map_err(be)?;
    let row = sqlx::query("SELECT id, seq, line, depth, lin_lines, lin_max FROM commits WHERE tenant = $1 AND depth = $2 ORDER BY seq LIMIT 1")
        .bind(tenant)
        .bind(depth)
        .fetch_one(&mut *tx)
        .await
        .map_err(be)?;
    let (id, seq, line, d): (String, i64, i64, i32) = (
        row.try_get("id").map_err(be)?,
        row.try_get("seq").map_err(be)?,
        row.try_get("line").map_err(be)?,
        row.try_get("depth").map_err(be)?,
    );
    let (lines, maxs): (Vec<i64>, Vec<i64>) = (
        row.try_get("lin_lines").map_err(be)?,
        row.try_get("lin_max").map_err(be)?,
    );
    let mut deleted = 0u64;
    for table in ["node_versions", "edge_versions", "commits"] {
        let sql = format!("DELETE FROM {table} WHERE tenant = $1 AND seq > $2");
        deleted += sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(tenant)
            .bind(seq)
            .execute(&mut *tx)
            .await
            .map_err(be)?
            .rows_affected();
    }
    sqlx::query("DELETE FROM lines WHERE tenant = $1 AND line > $2")
        .bind(tenant)
        .bind(seq)
        .execute(&mut *tx)
        .await
        .map_err(be)?;
    sqlx::query("UPDATE lines SET tip_seq = $3 WHERE tenant = $1 AND line = $2")
        .bind(tenant)
        .bind(line)
        .bind(seq)
        .execute(&mut *tx)
        .await
        .map_err(be)?;
    sqlx::query("UPDATE branches SET head_id = $2, head_seq = $3, head_line = $4, head_depth = $5, lin_lines = $6, lin_max = $7 WHERE tenant = $1 AND name = 'main'")
        .bind(tenant).bind(&id).bind(seq).bind(line).bind(d).bind(&lines).bind(&maxs)
        .execute(&mut *tx).await.map_err(be)?;
    tx.commit().await.map_err(be)?;
    let t_del = t.elapsed().as_secs_f64();
    if !a.flag("no-vacuum") {
        sqlx::query("VACUUM (ANALYZE) node_versions")
            .execute(store.pool())
            .await
            .map_err(be)?;
        sqlx::query("VACUUM (ANALYZE) edge_versions")
            .execute(store.pool())
            .await
            .map_err(be)?;
        sqlx::query("VACUUM (ANALYZE) commits")
            .execute(store.pool())
            .await
            .map_err(be)?;
    }
    println!(
        "{}",
        json!({"event": "reset", "deleted_rows": deleted, "delete_s": r3(t_del), "total_s": r3(t.elapsed().as_secs_f64())})
    );
    Ok(())
}

/// `diff` and `merge` are linear in the graph in this prototype (they load whole snapshots):
/// times of one diff of an old commit against the head, and of one merge of a side branch (one
/// node changed, forked 50 commits back) into main.
async fn mergetest(store: &PgStore, ctx: &TenantCtx, a: &Args) -> Result<(), StoreError> {
    let nodes = a.num("nodes", 100_000);
    let seed_commits = a.num("seed-commits", nodes / COMMIT_NODES as u64) as i32;
    let old = commit_by_depth(store, (seed_commits - 50).max(1)).await?;
    let side = BranchName::new("side").map_err(StoreError::Kernel)?;
    let t = Instant::now();
    let d = store
        .diff(ctx, &Ref::Commit(old.clone()), &Ref::main())
        .await?;
    let diff_s = t.elapsed().as_secs_f64();
    store.create_branch(ctx, &side, &Ref::Commit(old)).await?;
    let mut cs = ChangeSet::new();
    cs.put_node(make_node(2, 31_337));
    store.commit(ctx, &side, None, cs, meta(0)).await?;
    let t = Instant::now();
    let out = store
        .merge(ctx, &side, &BranchName::main(), &[], meta(0))
        .await?;
    let merge_s = t.elapsed().as_secs_f64();
    store.delete_branch(ctx, &side).await?;
    println!(
        "{}",
        json!({"event": "mergetest", "nodes_stored": nodes, "diff_entries": d.entries.len(), "diff_s": r3(diff_s),
               "merge_s": r3(merge_s), "merge_outcome": format!("{:?}", out).chars().take(30).collect::<String>()})
    );
    Ok(())
}
