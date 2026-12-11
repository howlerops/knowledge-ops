#![allow(clippy::unwrap_used, dead_code)]

//! A private schema in the test database, so tests run in parallel without seeing each other.

use std::str::FromStr;

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub struct TestDb {
    pub pool: PgPool,
    pub schema: String,
    url: String,
    admin: PgPool,
}

/// `None` (with a message) when `KO_TEST_DATABASE_URL` is unset: the test is skipped.
pub async fn test_db(test: &str) -> Option<TestDb> {
    let Ok(url) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!("SKIPPED {test}: KO_TEST_DATABASE_URL is not set");
        return None;
    };
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let schema = format!("ko_t_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let pool = pool_in(&url, &schema).await;
    Some(TestDb {
        pool,
        schema,
        url,
        admin,
    })
}

async fn pool_in(url: &str, schema: &str) -> PgPool {
    let opts = PgConnectOptions::from_str(url)
        .unwrap()
        .options([("search_path", schema)]);
    PgPoolOptions::new()
        .max_connections(16)
        .connect_with(opts)
        .await
        .unwrap()
}

impl TestDb {
    /// A fresh pool (new connections) on the same schema, as after a server restart.
    pub async fn reconnect(&self) -> PgPool {
        pool_in(&self.url, &self.schema).await
    }

    pub async fn cleanup(self) {
        self.pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {} CASCADE",
            self.schema
        )))
        .execute(&self.admin)
        .await
        .unwrap();
    }
}
