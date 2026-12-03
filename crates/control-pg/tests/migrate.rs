#![allow(clippy::unwrap_used)]

mod common;
use common::test_db;
use ko_control_pg::{MIGRATIONS, PgError, migrate};
use sqlx::Row;

#[tokio::test]
async fn migrations_apply_once_and_are_idempotent() {
    let Some(db) = test_db("migrations_apply_once_and_are_idempotent").await else {
        return;
    };
    let all: Vec<i32> = MIGRATIONS.iter().map(|m| m.version).collect();
    assert_eq!(migrate(&db.pool).await.unwrap(), all);
    assert_eq!(migrate(&db.pool).await.unwrap(), Vec::<i32>::new());

    let rows = sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    let recorded: Vec<i32> = rows.iter().map(|r| r.get("version")).collect();
    assert_eq!(recorded, all);
    for table in [
        "tenants",
        "tenant_domains",
        "tenant_model_settings",
        "usage_events",
        "jobs",
        "sessions",
        "download_tickets",
    ] {
        let n: i64 = sqlx::query(
            "SELECT count(*) AS n FROM information_schema.tables
             WHERE table_schema = current_schema() AND table_name = $1",
        )
        .bind(table)
        .fetch_one(&db.pool)
        .await
        .unwrap()
        .get("n");
        assert_eq!(n, 1, "table {table}");
    }
    db.cleanup().await;
}

#[tokio::test]
async fn concurrent_migrations_do_not_race() {
    let Some(db) = test_db("concurrent_migrations_do_not_race").await else {
        return;
    };
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let pool = db.pool.clone();
        tasks.push(tokio::spawn(async move { migrate(&pool).await }));
    }
    let mut applied: Vec<i32> = Vec::new();
    for t in tasks {
        applied.extend(t.await.unwrap().unwrap());
    }
    applied.sort();
    // Every migration was applied exactly once, by exactly one of the runners.
    let all: Vec<i32> = MIGRATIONS.iter().map(|m| m.version).collect();
    assert_eq!(applied, all);
    db.cleanup().await;
}

#[tokio::test]
async fn a_renamed_migration_is_refused() {
    let Some(db) = test_db("a_renamed_migration_is_refused").await else {
        return;
    };
    migrate(&db.pool).await.unwrap();
    sqlx::query("UPDATE schema_migrations SET name = 'something-else' WHERE version = 1")
        .execute(&db.pool)
        .await
        .unwrap();
    let err = migrate(&db.pool).await.unwrap_err();
    assert!(
        matches!(err, PgError::MigrationMismatch { version: 1, .. }),
        "{err}"
    );
    db.cleanup().await;
}
