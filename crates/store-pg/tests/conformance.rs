//! Runs the `ko-store` conformance kit against `PgStore`, plain and with group commit, next to
//! `MemoryStore`. Skipped (with a message) unless `KO_TEST_DATABASE_URL` is set. Each store the
//! kit asks for gets its own schema, dropped at the end.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use ko_store::testkit::{MakeStore, cases, run_all};
use ko_store::{MemoryStore, Store};
use ko_store_pg::PgStore;
use sqlx::PgPool;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pg_store_conforms() {
    run("pg_store_conforms", false).await;
}

/// The same kit with group commit on (commits without an expected head are batched).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pg_store_conforms_with_group_commit() {
    run("pg_store_conforms_with_group_commit", true).await;
}

async fn run(test: &str, group: bool) {
    let Ok(url) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!("SKIPPED {test}: KO_TEST_DATABASE_URL is not set");
        return;
    };
    let admin = common::pool_in(&url, "public", 1).await;
    let schemas: Arc<Mutex<Vec<String>>> = Arc::default();
    let pools: Arc<Mutex<Vec<PgPool>>> = Arc::default();
    let (u2, sc2, p2) = (url.clone(), Arc::clone(&schemas), Arc::clone(&pools));
    // The kit expects `make()` to give a fresh, empty store (one case reuses a tenant id across
    // stores), so every call gets its own schema. The pool of the previous case is closed when
    // the next starts, so the shared server never holds more than a few of our connections.
    let make: MakeStore = Arc::new(move || {
        let (url, schemas, pools) = (u2.clone(), Arc::clone(&sc2), Arc::clone(&p2));
        Box::pin(async move {
            let old: Vec<PgPool> = std::mem::take(&mut *pools.lock().unwrap());
            for p in old {
                p.close().await;
            }
            let admin = common::pool_in(&url, "public", 1).await;
            let schema = format!("ko_t_{}", uuid::Uuid::new_v4().simple());
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
                .execute(&admin)
                .await
                .unwrap();
            admin.close().await;
            schemas.lock().unwrap().push(schema.clone());
            let pool = common::pool_in(&url, &schema, 8).await;
            pools.lock().unwrap().push(pool.clone());
            let store = PgStore::from_pool(pool).with_group_commit(group);
            store.migrate().await.unwrap();
            // Purges end complete even when another test's statement holds an older snapshot.
            Arc::new(common::Settled(store)) as Arc<dyn Store>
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
        if let Err(e) = got {
            problems.push(format!("{name}: {e}"));
        }
        println!(
            "{:<58} {:<8} {:<8}",
            name,
            if refr.is_ok() { "pass" } else { "FAIL" },
            if got.is_ok() { "pass" } else { "FAIL" }
        );
    }
    let old: Vec<PgPool> = std::mem::take(&mut *pools.lock().unwrap());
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
