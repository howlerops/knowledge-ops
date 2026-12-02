//! Runs the conformance kit against `MemoryStore`; every case must pass.
#![cfg(feature = "testkit")]

use std::sync::Arc;

use ko_store::testkit::{MakeStore, cases, run_all};
use ko_store::{MemoryStore, Store};

fn make() -> MakeStore {
    Arc::new(|| Box::pin(async { Arc::new(MemoryStore::new()) as Arc<dyn Store> }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_store_passes_every_case() {
    let results = run_all(make()).await;
    assert_eq!(results.len(), cases().len());
    let failures: Vec<String> = results
        .iter()
        .filter_map(|(name, r)| r.as_ref().err().map(|e| format!("{name}: {e}")))
        .collect();
    assert!(
        failures.is_empty(),
        "failing cases:\n{}",
        failures.join("\n")
    );
}
