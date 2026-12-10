//! Parallel writers and readers on ONE tenant of ONE SlateDB database (local files).
//!
//! W90_WRITERS (32), W90_READERS (256), W90_SECS (10), W90_FLUSH_MS (SlateDB default 100),
//! W90_LAYOUT = main | branches (all writers on `main`, or one branch each), W90_DURABILITY =
//! durable (default) | visible. Reads are 90% get_node and 10% edges_from at head. Fixed seeds.
//! Reports throughput, p50/p99, the write loop's conflicts, and WAL objects written per commit
//! (group commit).
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::*;
use ko_kernel::{BranchName, Edge, EdgeId, NodeId};
use ko_store::{ChangeSet, Ref, Store};
use ko_store_slate::SlateGraph;
use ko_store_slate::slate_kernel::RetryPolicy;
use ko_store_slate::slate_slatedb::{Durability, SlateStore};

fn env_u(name: &str, d: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(d)
}

fn count_files(dir: &std::path::Path, sub: &str) -> usize {
    std::fs::read_dir(dir.join("db").join(sub)).map_or(0, |rd| rd.count())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 8)]
async fn main() {
    let writers = env_u("W90_WRITERS", 32);
    let readers = env_u("W90_READERS", 256);
    let secs = env_u("W90_SECS", 10);
    let flush = std::env::var("W90_FLUSH_MS")
        .ok()
        .and_then(|s| s.parse().ok());
    let layout = std::env::var("W90_LAYOUT").unwrap_or_else(|_| "main".into());
    let visible = std::env::var("W90_DURABILITY").is_ok_and(|d| d == "visible");

    let dir = tempfile::tempdir().unwrap();
    let db = open_db(local(dir.path()), "/db", flush).await;
    let kv = SlateStore::from_db(db);
    let kv = if visible {
        kv.with_durability(Durability::Visible)
    } else {
        kv
    };
    let g = Arc::new(SlateGraph::new(kv).unwrap().with_retry(RetryPolicy {
        max_attempts: 200,
        initial_backoff: Duration::from_millis(2),
        max_backoff: Duration::from_millis(100),
    }));
    let ctx = ctx_for(9);
    g.create_graph(&ctx, meta(0)).await.unwrap();

    // Preload 2000 nodes and 2000 edges so readers have something to read.
    let mut rng = Rng(0xFEED);
    let mut ids: Vec<NodeId> = Vec::new();
    for b in 0..4 {
        let mut cs = ChangeSet::new();
        for i in 0..500 {
            let n = node(&mut rng, "Doc", b * 500 + i);
            ids.push(n.id);
            cs.put_node(n);
        }
        g.commit(&ctx, &BranchName::main(), None, cs, meta(1 + b as i64))
            .await
            .unwrap();
    }
    let mut cs = ChangeSet::new();
    for _ in 0..2000 {
        let mut e = Edge::new(
            "rel",
            ids[rng.below(2000) as usize],
            ids[rng.below(2000) as usize],
        );
        e.id = EdgeId::from_uuid(rng.uuid());
        cs.put_edge(e);
    }
    g.commit(&ctx, &BranchName::main(), None, cs, meta(10))
        .await
        .unwrap();
    let ids = Arc::new(ids);

    let branch_of = |w: u64| -> BranchName {
        if layout == "branches" {
            BranchName::new(&format!("w{w}")).unwrap()
        } else {
            BranchName::main()
        }
    };
    if layout == "branches" {
        for w in 0..writers {
            g.create_branch(&ctx, &branch_of(w), &Ref::main())
                .await
                .unwrap();
        }
    }

    let wal_before = count_files(dir.path(), "wal");
    let (c0, k0, _) = g.counters().snapshot();
    let stop = Arc::new(AtomicBool::new(false));
    let t0 = Instant::now();
    let mut wtasks = Vec::new();
    for w in 0..writers {
        let (g, ctx, stop, b) = (Arc::clone(&g), ctx.clone(), Arc::clone(&stop), branch_of(w));
        wtasks.push(tokio::spawn(async move {
            let mut rng = Rng(1000 + w);
            let mut lat = Vec::new();
            let mut errs = 0u64;
            let mut i = 0;
            while !stop.load(Ordering::Relaxed) {
                let mut cs = ChangeSet::new();
                for j in 0..5 {
                    cs.put_node(node(&mut rng, "Doc", i * 5 + j));
                }
                let t = Instant::now();
                match g.commit(&ctx, &b, None, cs, meta(1000 + i as i64)).await {
                    Ok(_) => lat.push(t.elapsed()),
                    Err(_) => errs += 1,
                }
                i += 1;
            }
            (lat, errs)
        }));
    }
    let mut rtasks = Vec::new();
    for r in 0..readers {
        let (g, ctx, stop, ids) = (
            Arc::clone(&g),
            ctx.clone(),
            Arc::clone(&stop),
            Arc::clone(&ids),
        );
        rtasks.push(tokio::spawn(async move {
            let mut rng = Rng(5000 + r);
            let mut lat = Vec::new();
            let mut errs = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let id = ids[rng.below(2000) as usize];
                let t = Instant::now();
                let ok = if rng.below(10) == 0 {
                    g.edges_from(&ctx, &Ref::main(), id, None).await.is_ok()
                } else {
                    g.get_node(&ctx, &Ref::main(), id).await.is_ok()
                };
                if ok { lat.push(t.elapsed()) } else { errs += 1 }
            }
            (lat, errs)
        }));
    }
    tokio::time::sleep(Duration::from_secs(secs)).await;
    stop.store(true, Ordering::Relaxed);
    let (mut wl, mut werr) = (Vec::new(), 0);
    for t in wtasks {
        let (l, e) = t.await.unwrap();
        wl.extend(l);
        werr += e;
    }
    let (mut rl, mut rerr) = (Vec::new(), 0);
    for t in rtasks {
        let (l, e) = t.await.unwrap();
        rl.extend(l);
        rerr += e;
    }
    let elapsed = t0.elapsed().as_secs_f64();
    wl.sort();
    rl.sort();
    let (c1, k1, gave) = g.counters().snapshot();
    let wal_after = count_files(dir.path(), "wal");
    println!(
        "writers={writers} readers={readers} layout={layout} flush_ms={} durability={} secs={secs}",
        flush.map_or("default(100)".to_owned(), |f: u64| f.to_string()),
        if visible { "visible" } else { "durable" }
    );
    println!(
        "writes: {} ok, {} failed; {:.1}/s; p50 {} p99 {} max {}",
        wl.len(),
        werr,
        wl.len() as f64 / elapsed,
        fmt(pct(&wl, 0.5)),
        fmt(pct(&wl, 0.99)),
        fmt(wl.last().copied().unwrap_or_default())
    );
    println!(
        "reads: {} ok, {} failed; {:.0}/s; p50 {} p99 {}",
        rl.len(),
        rerr,
        rl.len() as f64 / elapsed,
        fmt(pct(&rl, 0.5)),
        fmt(pct(&rl, 0.99))
    );
    println!(
        "write loop: {} transactions committed, {} lost a conflict (retried), {} gave up; {:.2} attempts per successful commit",
        c1 - c0,
        k1 - k0,
        gave,
        ((c1 - c0) + (k1 - k0)) as f64 / (c1 - c0).max(1) as f64
    );
    println!(
        "WAL objects written during the run: {} for {} commits",
        wal_after - wal_before.min(wal_after),
        c1 - c0
    );
}
