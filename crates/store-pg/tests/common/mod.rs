#![allow(clippy::unwrap_used)]
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ko_kernel::{Actor, Cause, CommitMeta, Region, TenantCtx, TenantId};
use ko_store_pg::PgStore;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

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

// A counting TCP relay (as `get_nodes.rs` has: statements are counted at the wire).
/// Relays connections to `target`, counting statements the client runs. Returns the relay's
/// port and the counter.
pub async fn relay(target: (String, u16)) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&count);
    tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                return;
            };
            let Ok(server) = TcpStream::connect((target.0.as_str(), target.1)).await else {
                return;
            };
            let (mut cr, mut cw) = client.into_split();
            let (mut sr, mut sw) = server.into_split();
            let counter = Arc::clone(&counter);
            tokio::spawn(async move {
                // Client to server: the startup message has no tag byte; every later message is
                // a tag byte and a 4-byte length (which counts itself).
                let mut head = [0u8; 4];
                if cr.read_exact(&mut head).await.is_err() {
                    return;
                }
                let len = u32::from_be_bytes(head) as usize;
                let mut rest = vec![0u8; len.saturating_sub(4)];
                if cr.read_exact(&mut rest).await.is_err() {
                    return;
                }
                let _ = sw.write_all(&head).await;
                let _ = sw.write_all(&rest).await;
                loop {
                    let mut tag = [0u8; 1];
                    if cr.read_exact(&mut tag).await.is_err() {
                        return;
                    }
                    let mut lenb = [0u8; 4];
                    if cr.read_exact(&mut lenb).await.is_err() {
                        return;
                    }
                    let n = u32::from_be_bytes(lenb) as usize;
                    let mut body = vec![0u8; n.saturating_sub(4)];
                    if cr.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    if tag[0] == b'E' || tag[0] == b'Q' {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                    if sw.write_all(&tag).await.is_err()
                        || sw.write_all(&lenb).await.is_err()
                        || sw.write_all(&body).await.is_err()
                    {
                        return;
                    }
                }
            });
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut sr, &mut cw).await;
            });
        }
    });
    (port, count)
}

/// A migrated store on `db`'s schema whose connections go through a counting relay.
pub async fn counted_store(db: &TestDb) -> (PgStore, Arc<AtomicUsize>) {
    let opts = PgConnectOptions::from_str(&db.url).unwrap();
    let target = (opts.get_host().to_owned(), opts.get_port());
    let (port, count) = relay(target).await;
    let via = opts
        .host("127.0.0.1")
        .port(port)
        .ssl_mode(PgSslMode::Disable)
        .options([("search_path", db.schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(via)
        .await
        .unwrap();
    (PgStore::from_pool(pool), count)
}
