//! Cost of one SlateDB database per tenant (spec 0090 question 2): open N databases in one
//! process on local files, create a graph and a commit in each, report time, resident memory and
//! thread count, then the time to read one back after all are open. W90_N (default "10,50,200").
#![allow(clippy::unwrap_used)]

mod common;

use std::time::Instant;

use common::*;
use ko_kernel::BranchName;
use ko_store::{ChangeSet, Ref, Store};
use ko_store_slate::SlateGraph;
use ko_store_slate::slate_slatedb::SlateStore;

fn status(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find(|l| l.starts_with(key))
        .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        .unwrap_or(0)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let counts: Vec<u64> = std::env::var("W90_N")
        .unwrap_or_else(|_| "10,50,200".into())
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    for n in counts {
        let dir = tempfile::tempdir().unwrap();
        let rss0 = status("VmRSS:");
        let thr0 = status("Threads:");
        let t = Instant::now();
        let mut graphs = Vec::new();
        for i in 0..n {
            let db = open_db(local(dir.path()), &format!("/tenant-{i}"), None).await;
            let g = SlateGraph::new(SlateStore::from_db(db)).unwrap();
            let ctx = ctx_for(u128::from(i) + 1);
            g.create_graph(&ctx, meta(0)).await.unwrap();
            let mut cs = ChangeSet::new();
            cs.put_node(node(&mut Rng(i), "Doc", i));
            g.commit(&ctx, &BranchName::main(), None, cs, meta(1))
                .await
                .unwrap();
            graphs.push((g, ctx));
        }
        let open_time = t.elapsed();
        let t = Instant::now();
        let (g, ctx) = &graphs[(n / 2) as usize];
        let log = g.log(ctx, &Ref::main(), 10).await.unwrap();
        println!(
            "{n} databases (one per tenant): opened+created+1 commit each in {:.2}s ({:.0} ms each); RSS +{} MiB ({} KiB each); threads {} -> {}; one read afterwards {:?} ({} commits)",
            open_time.as_secs_f64(),
            open_time.as_secs_f64() * 1000.0 / n as f64,
            (status("VmRSS:") - rss0) / 1024,
            (status("VmRSS:") - rss0) / n,
            thr0,
            status("Threads:"),
            t.elapsed(),
            log.len()
        );
        drop(graphs);
    }
}
