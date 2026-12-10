//! Erasure experiment (spec 0090 question 3): after a purge, is the erased text still in any
//! file SlateDB wrote, and when does it go?
//!
//! Writes a marker through `SlateGraph`, replaces the node's text in a later commit, runs
//! `purge_history`, then scans EVERY file under the database directory for the marker bytes after
//! each step. Compaction and garbage collection are driven by configuration (a fast poll, a
//! zero `min_age`): SlateDB 0.17 has no public call that forces a compaction or a collection
//! on a running embedded database. Prints a timeline; exits 0 either way (it reports).
//!
//! W90_PHASE=fast (default) | defaults. `defaults` keeps SlateDB's compactor/GC settings and only
//! waits W90_WAIT_S seconds (default 20) to show nothing is removed in that time.
#![allow(clippy::unwrap_used, clippy::field_reassign_with_default)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use ko_kernel::BranchName;
use ko_store::{ChangeSet, Purge, Ref, Replacement, Store};
use ko_store_slate::SlateGraph;
use ko_store_slate::slate_slatedb::SlateStore;
use slatedb::Db;
use slatedb::config::{
    CompactorOptions, FlushOptions, FlushType, GarbageCollectorDirectoryOptions,
    GarbageCollectorOptions, Settings,
};

const MARKER: &str = "ZEBRAFISH-0090-ERASE-ME";

fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push(p);
            }
        }
    }
}

/// (files, files holding the marker, listing of the holders, total files per directory)
fn scan(
    root: &Path,
) -> (
    usize,
    Vec<String>,
    std::collections::BTreeMap<String, usize>,
) {
    let mut files = Vec::new();
    walk(root, &mut files);
    let mut holders = Vec::new();
    let mut per_dir = std::collections::BTreeMap::new();
    for f in &files {
        let rel = f.strip_prefix(root).unwrap().to_string_lossy().to_string();
        let dir = rel
            .rsplit_once('/')
            .map_or(rel.clone(), |(d, _)| d.to_owned());
        *per_dir.entry(dir).or_insert(0usize) += 1;
        let bytes = std::fs::read(f).unwrap_or_default();
        let n = bytes
            .windows(MARKER.len())
            .filter(|w| *w == MARKER.as_bytes())
            .count();
        if n > 0 {
            holders.push(format!("{rel} ({n}x)"));
        }
    }
    (files.len(), holders, per_dir)
}

fn show(t0: Instant, step: &str, root: &Path) -> usize {
    let (n, holders, per_dir) = scan(root);
    println!(
        "[{:>6.1}s] {step}: {n} files {:?}; marker in {} file(s): {}",
        t0.elapsed().as_secs_f64(),
        per_dir,
        holders.len(),
        holders.join(", ")
    );
    holders.len()
}

fn settings(fast: bool) -> Settings {
    let mut s = Settings::default();
    // Keep the WAL small so a memtable reaches L0 quickly.
    s.flush_interval = Some(Duration::from_millis(50));
    s.l0_sst_size_bytes = 64 * 1024;
    if fast {
        let mut c = CompactorOptions::default();
        c.poll_interval = Duration::from_millis(200);
        if let Some(ms) = std::env::var("W90_CKPT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            c.checkpoint_lifetime = Duration::from_millis(ms);
        }
        let minsrc = std::env::var("W90_MINSRC").unwrap_or_else(|_| "1".into());
        c.scheduler_options
            .insert("min_compaction_sources".into(), minsrc);
        s.compactor_options = Some(c);
        let gc = GarbageCollectorDirectoryOptions {
            interval: Some(Duration::from_millis(300)),
            min_age: Duration::ZERO,
            dry_run: false,
        };
        s.garbage_collector_options = Some(GarbageCollectorOptions {
            manifest_options: Some(gc),
            wal_options: Some(gc),
            compacted_options: Some(gc),
            compactions_options: Some(gc),
            ..GarbageCollectorOptions::default()
        });
    }
    s
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let fast = std::env::var("W90_PHASE").map_or(true, |p| p != "defaults");
    let wait_s: u64 = std::env::var("W90_WAIT_S")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(if fast { 60 } else { 20 });
    println!(
        "phase: {}",
        if fast {
            "fast (compactor poll 200 ms, min_compaction_sources 1, GC every 300 ms with min_age 0)"
        } else {
            "defaults (SlateDB compactor and GC defaults)"
        }
    );
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let db: Arc<Db> = Arc::new(
        Db::builder("/db".to_owned(), local(&root))
            .with_settings(settings(fast))
            .build()
            .await
            .unwrap(),
    );
    let g = SlateGraph::new(SlateStore::from_db(Arc::clone(&db))).unwrap();
    let ctx = ctx_for(7);
    let main = BranchName::main();
    let t0 = Instant::now();
    let mut rng = Rng(90);
    g.create_graph(&ctx, meta(0)).await.unwrap();

    // 1. The text, then filler, then the text replaced.
    let mut a = node(&mut rng, "Claim", 1);
    a.props.insert(
        "statement".into(),
        serde_json::json!(format!("{MARKER} is the secret")),
    );
    let mut cs = ChangeSet::new();
    cs.put_node(a.clone());
    g.commit(&ctx, &main, None, cs, meta(1)).await.unwrap();
    for i in 0..30 {
        let mut cs = ChangeSet::new();
        for j in 0..20 {
            cs.put_node(node(&mut rng, "Doc", i * 100 + j));
        }
        g.commit(&ctx, &main, None, cs, meta(2 + i as i64))
            .await
            .unwrap();
    }
    let mut a2 = a.clone();
    a2.props
        .insert("statement".into(), serde_json::json!("[erased]"));
    let mut cs = ChangeSet::new();
    cs.put_node(a2);
    let c_after = g.commit(&ctx, &main, None, cs, meta(100)).await.unwrap();
    show(t0, "after the commits (text replaced at head)", &root);

    // 2. The purge.
    let mut purge = Purge::new(c_after.id.clone());
    purge.nodes.insert(
        a.id,
        Replacement::Props(
            [("statement".to_owned(), serde_json::json!("[erased]"))]
                .into_iter()
                .collect(),
        ),
    );
    let done = g.purge_history(&ctx, &purge).await.unwrap();
    println!(
        "purge: {} version(s) rewritten in {} commit(s)",
        done.versions,
        done.commits.len()
    );
    let still = g.get_node(&ctx, &Ref::main(), a.id).await.unwrap();
    println!(
        "head after purge shows: {:?}",
        still.map(|n| n.props["statement"].clone())
    );
    show(t0, "right after purge_history returned", &root);

    // 3. Push everything to L0.
    db.flush_with_options(FlushOptions {
        flush_type: FlushType::MemTable,
    })
    .await
    .unwrap();
    show(t0, "after flushing the memtable to L0", &root);

    // 3b. Optionally force a full merge of every source through the public admin API
    // (`Admin::submit_compaction` with a `CompactionSpec` naming every L0 view and sorted run).
    if std::env::var("W90_FORCE").is_ok() {
        let admin = slatedb::admin::Admin::builder("/db".to_owned(), local(&root)).build();
        let m = admin.read_manifest(None).await.unwrap().unwrap();
        let v = serde_json::to_value(&m).unwrap();
        let mut sources = Vec::new();
        for l0 in v["l0"].as_array().cloned().unwrap_or_default() {
            let id = l0["id"].as_str().unwrap_or_default().parse().unwrap();
            sources.push(slatedb::compactor::SourceId::SstView(id));
        }
        let mut min_sr: Option<u32> = None;
        for sr in v["compacted"].as_array().cloned().unwrap_or_default() {
            let id = sr["id"].as_u64().unwrap() as u32;
            min_sr = Some(min_sr.map_or(id, |m| m.min(id)));
            sources.push(slatedb::compactor::SourceId::SortedRun(id));
        }
        println!(
            "forcing a merge of {} source(s) into SR {}",
            sources.len(),
            min_sr.unwrap_or(0)
        );
        let spec = slatedb::compactor::CompactionSpec::new(sources, min_sr.unwrap_or(0));
        match admin.submit_compaction(spec).await {
            Ok(c) => println!("submitted compaction {}", c.id()),
            Err(e) => println!("submit_compaction failed: {e}"),
        }
    }

    // 4. Wait for the compactor and the garbage collector.
    let deadline = Instant::now() + Duration::from_secs(wait_s);
    let mut last = usize::MAX;
    let mut gone_at = None;
    while Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let (_, holders, _) = scan(&root);
        if holders.len() != last {
            last = holders.len();
            show(t0, "waiting", &root);
        }
        if holders.is_empty() {
            gone_at = Some(t0.elapsed());
            break;
        }
    }
    match gone_at {
        Some(t) => println!(
            "RESULT: marker absent from every file at {:.1}s",
            t.as_secs_f64()
        ),
        None => println!("RESULT: marker STILL PRESENT after {wait_s}s of waiting"),
    }

    {
        let admin = slatedb::admin::Admin::builder("/db".to_owned(), local(&root)).build();
        let m = admin.read_manifest(None).await.unwrap().unwrap();
        let v = serde_json::to_value(&m).unwrap();
        let l0: Vec<_> = v["l0"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|x| x["id"].as_str().unwrap_or("?").to_owned())
            .collect();
        let sr: Vec<_> = v["compacted"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|r| {
                format!(
                    "SR{} {:?}",
                    r["id"],
                    r["ssts"].as_array().map(|a| a
                        .iter()
                        .map(|x| x["id"].as_str().unwrap_or("?").to_owned())
                        .collect::<Vec<_>>())
                )
            })
            .collect();
        println!(
            "manifest {}: l0 {:?}; compacted {:?}; checkpoints {}; recent_snapshot_min_seq {}",
            v["id"], l0, sr, v["checkpoints"], v["recent_snapshot_min_seq"]
        );
    }
    // 5. Close cleanly and scan again; reopen and scan again.
    db.close().await.unwrap();
    show(t0, "after close()", &root);
    println!("manifest/checkpoint listing:");
    let mut files = Vec::new();
    walk(&root, &mut files);
    files.sort();
    for f in files {
        println!(
            "  {} ({} bytes)",
            f.strip_prefix(&root).unwrap().display(),
            std::fs::metadata(&f).map_or(0, |m| m.len())
        );
    }
}
