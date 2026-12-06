#![allow(clippy::unwrap_used)]
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::str::FromStr;

use ko_kernel::{Actor, CommitMeta, Cause, Region, TenantCtx, TenantId};
use ko_store_pg::PgStore;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// A private schema in the test database, so tests run side by side without seeing each other.
pub struct TestDb {
    pub pool: PgPool,
    pub schema: String,
    pub url: String,
    admin: PgPool,
}

/// `None` (with a message) when `KO_TEST_DATABASE_URL` is unset: the test is skipped, as in
/// `crates/control-pg`.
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
    let pool = pool_in(&url, &schema, 12).await;
    Some(TestDb {
        pool,
        schema,
        url,
        admin,
    })
}

pub async fn pool_in(url: &str, schema: &str, max: u32) -> PgPool {
    let opts = PgConnectOptions::from_str(url)
        .unwrap()
        .options([("search_path", schema)]);
    PgPoolOptions::new()
        .max_connections(max)
        .connect_with(opts)
        .await
        .unwrap()
}

impl TestDb {
    /// A migrated store on this schema.
    pub async fn store(&self) -> PgStore {
        let store = PgStore::from_pool(self.pool.clone());
        store.migrate().await.unwrap();
        store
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
        self.admin.close().await;
    }
}

pub fn ctx(tenant: TenantId) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), Actor::System)
}

pub fn meta(i: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{i}"),
        derived_from: vec![],
        at: chrono::DateTime::from_timestamp(1_700_000_000 + i, 0).unwrap(),
    }
}

/// Files of the server's data directory, if this process can read them (the test database runs
/// on this machine). `None` says why not.
pub struct Files {
    pub data: PathBuf,
}

impl Files {
    pub async fn open(pool: &PgPool) -> Result<Files, String> {
        let dir: Option<String> =
            sqlx::query_scalar("SELECT setting FROM pg_settings WHERE name = 'data_directory'")
                .fetch_optional(pool)
                .await
                .map_err(|e| e.to_string())?
                .flatten();
        let dir = dir.ok_or("data_directory is not visible to this role")?;
        let data = PathBuf::from(dir);
        std::fs::read_dir(data.join("base")).map_err(|e| format!("{}: {e}", data.display()))?;
        Ok(Files { data })
    }

    /// Every file of one relation: its segments.
    fn segments(&self, rel_path: &str) -> Vec<PathBuf> {
        let base = self.data.join(rel_path);
        let mut out = Vec::new();
        if base.exists() {
            out.push(base.clone());
        }
        for n in 1.. {
            let p = PathBuf::from(format!("{}.{n}", base.display()));
            if p.exists() {
                out.push(p);
            } else {
                break;
            }
        }
        out
    }

    /// The data files of a table, its indexes, its TOAST table and the TOAST index.
    pub async fn of_table(&self, pool: &PgPool, rel: &str) -> Vec<PathBuf> {
        let paths: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT pg_relation_filepath(o) FROM ( \
                SELECT $1::regclass::oid AS o \
                UNION SELECT indexrelid FROM pg_index WHERE indrelid = $1::regclass \
                UNION SELECT reltoastrelid FROM pg_class WHERE oid = $1::regclass AND reltoastrelid <> 0 \
                UNION SELECT indexrelid FROM pg_index WHERE indrelid = \
                    (SELECT reltoastrelid FROM pg_class WHERE oid = $1::regclass AND reltoastrelid <> 0) \
             ) r(o)",
        )
        .bind(rel)
        .fetch_all(pool)
        .await
        .unwrap();
        paths
            .into_iter()
            .flatten()
            .flat_map(|p| self.segments(&p))
            .collect()
    }
}

/// The files among `files` whose bytes contain `needle`.
pub fn scan(files: &[PathBuf], needle: &str) -> Vec<String> {
    let n = needle.as_bytes();
    files
        .iter()
        .filter(|p| {
            let bytes = std::fs::read(p).unwrap_or_default();
            bytes.windows(n.len()).any(|w| w == n)
        })
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

/// Every file under `dir` (not following links) whose bytes contain `needle`.
pub fn scan_dir(dir: &Path, needle: &str) -> usize {
    let mut found = 0;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            found += scan_dir(&p, needle);
        } else if !scan(&[p], needle).is_empty() {
            found += 1;
        }
    }
    found
}
