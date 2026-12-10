//! Runs the `ko-store` conformance kit against `OmnigraphStore`, one fresh temp directory per
//! store, and prints a table of results.
//!
//! `KNOWN_GAPS` lists cases the backend cannot satisfy, with the reason. The test fails if a
//! case outside the list fails, or if a case inside it passes (so the list cannot rot). The kit
//! is never edited to make this backend pass.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use ko_store::testkit::{MakeStore, cases, run_all};
use ko_store::{MemoryStore, Store};
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};

/// (case name, why this backend fails it).
const KNOWN_GAPS: &[(&str, &str)] = &[(
    "history_reads_find_versions",
    "the history reads of spec 0190 are not implemented here; the purge falls back to walking every commit",
)];

fn make(dirs: Arc<Mutex<Vec<tempfile::TempDir>>>) -> MakeStore {
    Arc::new(move || {
        let dirs = Arc::clone(&dirs);
        Box::pin(async move {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_str().unwrap().to_owned();
            dirs.lock().unwrap().push(dir);
            Arc::new(
                OmnigraphStore::open(OmnigraphConfig::new(root))
                    .await
                    .unwrap(),
            ) as Arc<dyn Store>
        })
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn omnigraph_store_conforms() {
    let dirs = Arc::new(Mutex::new(Vec::new()));
    let results = run_all(make(dirs)).await;
    assert_eq!(results.len(), cases().len());

    let memory: MakeStore =
        Arc::new(|| Box::pin(async { Arc::new(MemoryStore::new()) as Arc<dyn Store> }));
    let reference = run_all(memory).await;

    println!("\n{:<58} {:<8} {:<8}", "case", "memory", "omnigraph");
    let mut problems = Vec::new();
    for ((name, got), (_, refr)) in results.iter().zip(&reference) {
        let gap = KNOWN_GAPS.iter().find(|(n, _)| n == name);
        let status = match (got, gap) {
            (Ok(()), None) => "pass",
            (Ok(()), Some(_)) => {
                problems.push(format!("{name}: listed in KNOWN_GAPS but now passes"));
                "PASS?"
            }
            (Err(_), Some(_)) => "gap",
            (Err(e), None) => {
                problems.push(format!("{name}: {e}"));
                "FAIL"
            }
        };
        println!(
            "{:<58} {:<8} {:<8}",
            name,
            if refr.is_ok() { "pass" } else { "FAIL" },
            status
        );
    }
    for (name, reason) in KNOWN_GAPS {
        println!("known gap {name}: {reason}");
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
