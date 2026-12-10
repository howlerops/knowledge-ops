//! Runs the `ko-store` conformance kit against `SlateGraph` on slate-orm's in-memory backend and
//! on SlateDB over local files, and prints a table of results.
//!
//! `KNOWN_GAPS` lists cases the backend cannot satisfy, with the reason. The test fails if a case
//! outside the list fails, or if a case inside it passes. The kit is never edited.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use ko_store::testkit::{MakeStore, cases, run_all};
use ko_store::{MemoryStore, Store};
use ko_store_slate::SlateGraph;
use ko_store_slate::slate_kernel::memory::MemoryStore as KvMemory;
use ko_store_slate::slate_slatedb::SlateStore;
use slatedb::object_store::local::LocalFileSystem;

/// (case name, why this backend fails it).
const KNOWN_GAPS: &[(&str, &str)] = &[(
    "history_reads_find_versions",
    "the history reads of spec 0190 are not implemented here; the purge falls back to walking every commit",
)];

fn make_mem() -> MakeStore {
    Arc::new(|| {
        Box::pin(async { Arc::new(SlateGraph::new(KvMemory::new()).unwrap()) as Arc<dyn Store> })
    })
}

fn make_local(dirs: Arc<Mutex<Vec<tempfile::TempDir>>>) -> MakeStore {
    Arc::new(move || {
        let dirs = Arc::clone(&dirs);
        Box::pin(async move {
            let dir = tempfile::tempdir().unwrap();
            let fs = LocalFileSystem::new_with_prefix(dir.path()).unwrap();
            dirs.lock().unwrap().push(dir);
            let kv = SlateStore::open("/db", Arc::new(fs)).await.unwrap();
            Arc::new(SlateGraph::new(kv).unwrap()) as Arc<dyn Store>
        })
    })
}

fn judge(
    label: &str,
    results: &[(&'static str, Result<(), String>)],
    reference: &[(&'static str, Result<(), String>)],
) -> Vec<String> {
    println!("\n{label}\n{:<58} {:<8} {:<8}", "case", "memory", "this");
    let mut problems = Vec::new();
    let (mut pass, mut fail, mut gap) = (0, 0, 0);
    for ((name, got), (_, refr)) in results.iter().zip(reference) {
        let known = KNOWN_GAPS.iter().find(|(n, _)| n == name);
        let status = match (got, known) {
            (Ok(()), None) => {
                pass += 1;
                "pass"
            }
            (Ok(()), Some(_)) => {
                problems.push(format!(
                    "{label}: {name}: listed in KNOWN_GAPS but now passes"
                ));
                "PASS?"
            }
            (Err(_), Some(_)) => {
                gap += 1;
                "gap"
            }
            (Err(e), None) => {
                fail += 1;
                problems.push(format!("{label}: {name}: {e}"));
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
    println!(
        "{label}: {pass} passed, {fail} failed, {gap} known gaps, of {}",
        results.len()
    );
    for (name, reason) in KNOWN_GAPS {
        println!("known gap {name}: {reason}");
    }
    problems
}

async fn reference() -> Vec<(&'static str, Result<(), String>)> {
    let memory: MakeStore =
        Arc::new(|| Box::pin(async { Arc::new(MemoryStore::new()) as Arc<dyn Store> }));
    run_all(memory).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slate_graph_on_slate_orm_memory_conforms() {
    let results = run_all(make_mem()).await;
    assert_eq!(results.len(), cases().len());
    let problems = judge("slate-orm in-memory backend", &results, &reference().await);
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slate_graph_on_slatedb_local_files_conforms() {
    let dirs = Arc::new(Mutex::new(Vec::new()));
    let results = run_all(make_local(dirs)).await;
    assert_eq!(results.len(), cases().len());
    let problems = judge("SlateDB on local files", &results, &reference().await);
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
