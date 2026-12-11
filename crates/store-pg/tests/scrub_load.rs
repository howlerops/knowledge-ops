//! Spec 0193 measurement (ignored by default): how long a scrub blocks the tenant's reads and
//! commits, `VACUUM FULL` (`scrub_blocking`) against the steps (`scrub`), at two tenant sizes in
//! one session. Run:
//!
//!   KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres KO_SCRUB_SIZES=3000,30000 \
//!     cargo test -p ko-store-pg --test scrub_load -- --ignored --nocapture
//!
//! A record is one commit of a claim whose text is about 11 KB (spec 0190: 3,000 records are about
//! 35 MB of `node_text`). While the scrub runs, one task commits a small claim every 10 ms and one
//! reads the target node every 2 ms; the longest wait of either is the blocking time reported.
#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use ko_kernel::{BranchName, LabelSet, Node, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::{ChangeSet, Purge, Ref, Replacement, Store};
use ko_store_pg::PgStore;
use serde_json::json;

use common::{ctx, meta};

fn claim(text: String) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Claim"),
        props: [("statement".to_owned(), json!(text))]
            .into_iter()
            .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

async fn seed(store: &PgStore, c: &TenantCtx, records: usize) -> Node {
    let target = claim("the secret quokka marker".to_owned());
    let mut cs = ChangeSet::new();
    cs.put_node(target.clone());
    store
        .commit(c, &BranchName::main(), None, cs, meta(1))
        .await
        .unwrap();
    for i in 0..records {
        // 11 KB of words that differ per record (deterministic).
        let words: String = (0..1_100)
            .map(|w| format!("w{}x{} ", (i * 31 + w * 7) % 9_973, w % 13))
            .collect();
        let mut cs = ChangeSet::new();
        cs.put_node(claim(format!("record {i} {words}")));
        store
            .commit(c, &BranchName::main(), None, cs, meta(2 + i as i64))
            .await
            .unwrap();
    }
    target
}

async fn erase(store: &PgStore, c: &TenantCtx, target: &Node, i: i64) {
    let mut t = target.clone();
    t.props.insert("statement".to_owned(), json!("[erased]"));
    let mut cs = ChangeSet::new();
    cs.put_node(t);
    store
        .commit(c, &BranchName::main(), None, cs, meta(i))
        .await
        .unwrap();
    let before = store.resolve(c, &Ref::main()).await.unwrap();
    let mut p = Purge::new(before);
    p.nodes.insert(
        target.id,
        Replacement::Props(
            [("statement".to_owned(), json!("[erased]"))]
                .into_iter()
                .collect(),
        ),
    );
    store.purge_history(c, &p).await.unwrap();
}

/// Longest wait of a read and of a commit made while `work` runs, and how long `work` took.
async fn with_probes<F: std::future::Future<Output = ()>>(
    store: &PgStore,
    c: &TenantCtx,
    target: NodeId,
    work: F,
) -> (Duration, Duration, Duration, usize) {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (s1, c1, st1) = (store.clone(), c.clone(), stop.clone());
    let reader = tokio::spawn(async move {
        let mut worst = Duration::ZERO;
        while !st1.load(std::sync::atomic::Ordering::Relaxed) {
            let t = Instant::now();
            s1.get_node(&c1, &Ref::main(), target).await.unwrap();
            worst = worst.max(t.elapsed());
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        worst
    });
    let (s2, c2, st2) = (store.clone(), c.clone(), stop.clone());
    let writer = tokio::spawn(async move {
        let (mut worst, mut n) = (Duration::ZERO, 0usize);
        while !st2.load(std::sync::atomic::Ordering::Relaxed) {
            let mut cs = ChangeSet::new();
            cs.put_node(claim(format!("probe write {n}")));
            let t = Instant::now();
            s2.commit(
                &c2,
                &BranchName::main(),
                None,
                cs,
                meta(1_000_000 + n as i64),
            )
            .await
            .unwrap();
            worst = worst.max(t.elapsed());
            n += 1;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        (worst, n)
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let t = Instant::now();
    work.await;
    let took = t.elapsed();
    tokio::time::sleep(Duration::from_millis(200)).await;
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let read = reader.await.unwrap();
    let (write, n) = writer.await.unwrap();
    (read, write, took, n)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a test"]
async fn blocking_time_of_the_scrub_at_two_sizes() {
    let sizes: Vec<usize> = std::env::var("KO_SCRUB_SIZES")
        .unwrap_or_else(|_| "3000,30000".to_owned())
        .split(',')
        .map(|s| s.trim().parse().unwrap())
        .collect();
    let Some(db) = common::test_db("scrub_load").await else {
        return;
    };
    let store = db.store().await.with_auto_scrub(false);
    for records in sizes {
        let modes =
            std::env::var("KO_SCRUB_MODES").unwrap_or_else(|_| "vacuum_full,steps".to_owned());
        for mode in modes.split(',') {
            let c = ctx(TenantId::new());
            store.create_graph(&c, meta(0)).await.unwrap();
            let seeded = Instant::now();
            let target = seed(&store, &c, records).await;
            let seed_s = seeded.elapsed();
            erase(&store, &c, &target, 5_000_000).await;
            let bytes: i64 =
                sqlx::query_scalar("SELECT pg_total_relation_size(('node_text_' || $1)::regclass)")
                    .bind(c.tenant().as_uuid().simple().to_string())
                    .fetch_one(&db.pool)
                    .await
                    .unwrap();
            let (read, write, took, writes) = if mode == "vacuum_full" {
                with_probes(&store, &c, target.id, async {
                    let r = store.scrub_blocking(&c).await.unwrap();
                    assert!(r.complete, "{r:?}");
                })
                .await
            } else {
                with_probes(&store, &c, target.id, async {
                    let r = common::scrub_complete(&store, &c).await;
                    assert!(r.complete);
                })
                .await
            };
            println!(
                "RESULT records={records} mode={mode} partition_mb={:.1} seed_s={:.1} scrub_s={:.2} \
                 longest_read_ms={} longest_commit_ms={} probe_commits={writes} swap_ms={} ({})",
                bytes as f64 / 1_048_576.0,
                seed_s.as_secs_f64(),
                took.as_secs_f64(),
                read.as_millis(),
                write.as_millis(),
                ko_store_pg::last_swap_millis(),
                ko_store_pg::last_swap_detail()
            );
        }
    }
    db.cleanup().await;
}
