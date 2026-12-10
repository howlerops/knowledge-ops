//! Runs the `ko-store` conformance kit against `PgStore`. Skipped (with a message) unless
//! `KO_TEST_DATABASE_URL` is set, like the control-pg tests. Each run uses a private schema.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use ko_pg_store_spike::{PgStore, connect};
use ko_store::testkit::{MakeStore, cases, run_all};
use ko_store::{MemoryStore, Store};

/// (case name, why this backend fails it).
const KNOWN_GAPS: &[(&str, &str)] = &[];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pg_store_conforms() {
    run(0).await;
}

/// The same kit with group commit on (commits without an expected head are batched).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pg_store_conforms_with_group_commit() {
    run(16).await;
}

async fn run(group: usize) {
    let Ok(url) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!("SKIPPED pg_store_conforms: KO_TEST_DATABASE_URL is not set");
        return;
    };
    let schema = format!("ko_t_{}", uuid::Uuid::new_v4().simple());
    let admin = connect(&url, None, 1).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    // The kit expects `make()` to give a fresh, empty store (one case reuses a tenant id across
    // stores), so every call gets its own schema.
    // Cases run one after another: the pool of the previous case is closed when the next starts,
    // so the shared server never holds more than a few of our connections.
    let schemas = Arc::new(std::sync::Mutex::new(vec![schema.clone()]));
    let pools: Arc<std::sync::Mutex<Vec<sqlx::PgPool>>> = Arc::default();
    let (u2, sc2, p2) = (url.clone(), Arc::clone(&schemas), Arc::clone(&pools));
    let make: MakeStore = Arc::new(move || {
        let (url, schemas, pools) = (u2.clone(), Arc::clone(&sc2), Arc::clone(&p2));
        Box::pin(async move {
            let old: Vec<sqlx::PgPool> = std::mem::take(&mut *pools.lock().unwrap());
            for p in old {
                p.close().await;
            }
            let admin = connect(&url, None, 1).await.unwrap();
            let schema = format!("ko_t_{}", uuid::Uuid::new_v4().simple());
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
                .execute(&admin)
                .await
                .unwrap();
            admin.close().await;
            schemas.lock().unwrap().push(schema.clone());
            let pool = connect(&url, Some(&schema), 8).await.unwrap();
            pools.lock().unwrap().push(pool.clone());
            let store = PgStore::new(pool).with_group_commit(group);
            store.migrate().await.unwrap();
            Arc::new(store) as Arc<dyn Store>
        })
    });
    let results = run_all(make).await;
    assert_eq!(results.len(), cases().len());

    let memory: MakeStore =
        Arc::new(|| Box::pin(async { Arc::new(MemoryStore::new()) as Arc<dyn Store> }));
    let reference = run_all(memory).await;

    println!("\n{:<58} {:<8} {:<8}", "case", "memory", "postgres");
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
    let old: Vec<sqlx::PgPool> = std::mem::take(&mut *pools.lock().unwrap());
    for p in old {
        p.close().await;
    }
    let all = schemas.lock().unwrap().clone();
    for schema in all {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
    }
    assert!(
        problems.is_empty(),
        "conformance problems:\n{}",
        problems.join("\n")
    );
}
