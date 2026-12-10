//! Latency of the `Store` reads and of a 50-item commit on SlateGraph over SlateDB local files.
//!
//! Environment: W90_SIZES (default "2000,20000"), W90_FLUSH_MS (SlateDB WAL flush interval,
//! default: SlateDB's 100 ms). Fixed seed; prints a Markdown table. Build mode is whatever you
//! ran it with: pass `--release` for the numbers in the report.
#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use ko_kernel::{BranchName, CommitId, Edge, EdgeId, NodeId, TypeName};
use ko_store::{ChangeSet, Ref, Store};

const TYPES: u64 = 5;

async fn time_many<F, Fut>(reps: usize, mut f: F) -> (Duration, Duration, usize)
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = usize>,
{
    let mut samples = Vec::with_capacity(reps);
    let mut size = 0;
    for i in 0..reps {
        let t = Instant::now();
        size = f(i).await;
        samples.push(t.elapsed());
    }
    samples.sort();
    (pct(&samples, 0.5), pct(&samples, 0.99), size)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let sizes: Vec<u64> = std::env::var("W90_SIZES")
        .unwrap_or_else(|_| "2000,20000".into())
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    let flush: Option<u64> = std::env::var("W90_FLUSH_MS")
        .ok()
        .and_then(|s| s.parse().ok());
    println!(
        "flush_ms: {}",
        flush.map_or("default (100)".into(), |m| m.to_string())
    );
    println!("| nodes+edges | operation | at | reps | p50 | p99 | result size |");
    println!("|---|---|---|---|---|---|---|");
    for n in sizes {
        run(n, flush).await;
    }
}

async fn run(n: u64, flush: Option<u64>) {
    let dir = tempfile::tempdir().unwrap();
    let g = open_graph(dir.path(), flush).await;
    let ctx = ctx_for(1);
    let main = BranchName::main();
    let mut rng = Rng(0x5EED_0090);
    g.create_graph(&ctx, meta(0)).await.unwrap();

    // Load: n nodes over TYPES types, then n edges, 500 items per commit.
    let t_load = Instant::now();
    let mut ids: Vec<NodeId> = Vec::new();
    let mut batch = ChangeSet::new();
    let mut t = 1;
    let mut old: Option<CommitId> = None;
    let half = n / 2;
    let mut stored = 0u64;
    for i in 0..n {
        let nd = node(&mut rng, &format!("T{}", i % TYPES), i);
        ids.push(nd.id);
        batch.put_node(nd);
        if batch.changes.len() == 500 || i + 1 == n {
            let c = g
                .commit(&ctx, &main, None, std::mem::take(&mut batch), meta(t))
                .await
                .unwrap();
            t += 1;
            stored += 500.min(n);
            if old.is_none() && i + 1 >= half {
                old = Some(c.id);
            }
        }
    }
    let _ = stored;
    let mut old_e: Option<CommitId> = None;
    for i in 0..n {
        let from = ids[rng.below(n) as usize];
        let to = ids[rng.below(n) as usize];
        let mut e = Edge::new("rel", from, to);
        e.id = EdgeId::from_uuid(rng.uuid());
        batch.put_edge(e);
        if batch.changes.len() == 500 || i + 1 == n {
            let c = g
                .commit(&ctx, &main, None, std::mem::take(&mut batch), meta(t))
                .await
                .unwrap();
            old_e = Some(c.id);
            t += 1;
        }
    }
    // Extra versions: 20 commits of 50 updates to random nodes.
    for _ in 0..20 {
        let mut cs = ChangeSet::new();
        for _ in 0..50 {
            let id = ids[rng.below(n / 2) as usize];
            if let Some(mut nd) = g.get_node(&ctx, &Ref::main(), id).await.unwrap() {
                nd.props.insert("rev".into(), serde_json::json!(t));
                cs.put_node(nd);
            }
        }
        g.commit(&ctx, &main, None, cs, meta(t)).await.unwrap();
        t += 1;
    }
    if std::env::var("W90_EXPLAIN").is_ok() {
        eprintln!("{}", g.explain(&ctx).await.unwrap());
    }
    eprintln!("n={n}: loaded in {:.1}s", t_load.elapsed().as_secs_f64());
    let old = Ref::Commit(old.unwrap());
    let old_e = Ref::Commit(old_e.unwrap());
    let head = Ref::main();
    let label = format!("{}+{}", n, n);

    let row = |op: &str, at: &str, reps: usize, r: (Duration, Duration, usize)| {
        println!(
            "| {label} | {op} | {at} | {reps} | {} | {} | {} |",
            fmt(r.0),
            fmt(r.1),
            r.2
        );
    };

    for (at_name, at, at_e) in [
        ("head", &head, &head),
        (
            "old commit (half the nodes; edges: the commit that finished loading)",
            &old,
            &old_e,
        ),
    ] {
        let reps = 200;
        let r = time_many(reps, |_| {
            let id = ids[(rng_pick(n / 2, reps as u64)) as usize % (n as usize / 2)];
            let (g, ctx, at) = (&g, &ctx, at.clone());
            async move { usize::from(g.get_node(ctx, &at, id).await.unwrap().is_some()) }
        })
        .await;
        row("get_node", at_name, reps, r);

        let reps = if n >= 20_000 { 5 } else { 10 };
        let r = time_many(reps, |_| {
            let (g, ctx, at) = (&g, &ctx, at.clone());
            async move {
                g.nodes_by_type(ctx, &at, &TypeName::new("T0"))
                    .await
                    .unwrap()
                    .len()
            }
        })
        .await;
        row("nodes_by_type (1 of 5 types)", at_name, reps, r);

        let reps = 200;
        let mut k = 0u64;
        let r = time_many(reps, |_| {
            k += 7;
            let id = ids[(k % (n / 2)) as usize];
            let (g, ctx, at) = (&g, &ctx, at_e.clone());
            async move { g.edges_from(ctx, &at, id, None).await.unwrap().len() }
        })
        .await;
        row("edges_from(node)", at_name, reps, r);
        let r = time_many(reps, |_| {
            k += 7;
            let id = ids[(k % (n / 2)) as usize];
            let (g, ctx, at) = (&g, &ctx, at_e.clone());
            async move { g.edges_to(ctx, &at, id, None).await.unwrap().len() }
        })
        .await;
        row("edges_to(node)", at_name, reps, r);
    }

    // A commit of 50 items on main (new nodes), then the same on a fresh branch.
    let reps = 20;
    let r = time_many(reps, |i| {
        let mut cs = ChangeSet::new();
        let mut rr = Rng(0xC0DE + i as u64);
        for j in 0..50 {
            cs.put_node(node(&mut rr, "T0", j));
        }
        let (g, ctx, main) = (&g, &ctx, main.clone());
        async move {
            g.commit(ctx, &main, None, cs, meta(10_000 + i as i64))
                .await
                .unwrap();
            50
        }
    })
    .await;
    row("commit of 50 new nodes", "main", reps, r);
    let (c, k, gu) = g.counters().snapshot();
    eprintln!("n={n}: commits={c} conflicts={k} gave_up={gu}");
}

fn rng_pick(bound: u64, salt: u64) -> u64 {
    static CTR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let c = CTR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Rng(c.wrapping_mul(salt | 1)).next() % bound.max(1)
}
