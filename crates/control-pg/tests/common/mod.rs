#![allow(clippy::unwrap_used)]
#![allow(dead_code)]

use std::str::FromStr;

use chrono::{TimeZone, Utc};
use ko_control::{Tenant, TenantStatus};
use ko_kernel::{Region, TenantId};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// A private schema in the test database, so tests run in parallel without seeing each other.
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

    /// A migrated database.
    pub async fn migrated(test: &str) -> Option<TestDb> {
        let db = test_db(test).await?;
        ko_control_pg::migrate(&db.pool).await.unwrap();
        Some(db)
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

pub fn tenant(slug: &str, domains: &[&str], regulated: bool, status: TenantStatus) -> Tenant {
    Tenant {
        id: TenantId::new(),
        slug: slug.to_string(),
        name: format!("Tenant {slug}"),
        region: Region::new("us-east"),
        domains: domains.iter().map(|d| d.to_string()).collect(),
        regulated,
        status,
        created_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
    }
}
