#![allow(clippy::unwrap_used)]
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, EdgeId, Node, NodeId, Region, TenantCtx,
    TenantId, TypeName,
};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MergeOutcome, MergeResolution, Purge, PurgeBlock, Purged,
    Ref, SearchHit, Store, StoreError,
};
use ko_store_pg::{PgStore, ScrubReport};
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
/// `crates/control-pg`. With `KO_TEST_REQUIRE_DATABASE=1` (CI sets it, spec 0215) a missing URL
/// fails the test instead, so a CI job that lost its database cannot pass by skipping.
pub async fn test_db(test: &str) -> Option<TestDb> {
    let Ok(url) = std::env::var("KO_TEST_DATABASE_URL") else {
        assert!(
            std::env::var("KO_TEST_REQUIRE_DATABASE").as_deref() != Ok("1"),
            "{test}: KO_TEST_DATABASE_URL is not set and KO_TEST_REQUIRE_DATABASE=1"
        );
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

    /// `ANALYZE` of this test's own tables only (spec 0215). A bare `ANALYZE` analyses every
    /// table of the database, including the private schemas of tests running at the same time,
    /// which breaks the tests that check a table has no statistics yet (`reltuples` is -1).
    pub async fn analyze_own(&self) {
        let tables: Option<String> = sqlx::query_scalar(
            "SELECT string_agg(format('%I.%I', n.nspname, c.relname), ', ' ORDER BY c.relname) \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relkind IN ('r', 'p')",
        )
        .bind(&self.schema)
        .fetch_one(&self.pool)
        .await
        .unwrap();
        let tables = tables.expect("the test schema has tables to analyse");
        sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {tables}")))
            .execute(&self.pool)
            .await
            .unwrap();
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
    let (port, count, _) = relay_bytes(target).await;
    (port, count)
}

/// [`relay`] that also counts the bytes the server sent back (what the statements read).
pub async fn relay_bytes(target: (String, u16)) -> (u16, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let sent = Arc::new(AtomicUsize::new(0));
    let sent_out = Arc::clone(&sent);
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
            let sent = Arc::clone(&sent);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    let Ok(n) = sr.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 || cw.write_all(&buf[..n]).await.is_err() {
                        return;
                    }
                    sent.fetch_add(n, Ordering::SeqCst);
                }
            });
        }
    });
    (port, count, sent_out)
}

/// A migrated store on `db`'s schema whose connections go through a counting relay.
pub async fn counted_store(db: &TestDb) -> (PgStore, Arc<AtomicUsize>) {
    let (store, count, _) = counted_store_bytes(db).await;
    (store, count)
}

/// [`counted_store`] with the bytes the server sent as a third counter.
pub async fn counted_store_bytes(db: &TestDb) -> (PgStore, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let opts = PgConnectOptions::from_str(&db.url).unwrap();
    let target = (opts.get_host().to_owned(), opts.get_port());
    let (port, count, bytes) = relay_bytes(target).await;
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
    (PgStore::from_pool(pool), count, bytes)
}

/// How often, and how long between tries, a purge waits for other sessions' older snapshots to go.
const SETTLE_TRIES: usize = 400;
const SETTLE_PAUSE: std::time::Duration = std::time::Duration::from_millis(25);

/// `scrub`, run again while it reports `complete = false`.
///
/// The check counts every session of the *database* whose snapshot is older than the purge's
/// transaction, whatever schema it works in: the test cluster is shared by every test of every
/// binary (and by other workers), and any statement another test has running at that moment (a
/// `migrate` waiting on its advisory lock, a read, a commit) holds such a snapshot for a few
/// milliseconds. That is exactly what the product's message says to do: run again when they are
/// gone. A short bounded poll (at most about 10 s), then a panic naming the last report, so a
/// snapshot that never ends still fails the test.
pub async fn scrub_complete(store: &PgStore, ctx: &TenantCtx) -> ScrubReport {
    let mut last = None;
    for _ in 0..SETTLE_TRIES {
        let report = store.scrub(ctx).await.unwrap();
        if report.complete {
            return report;
        }
        last = Some(report);
        tokio::time::sleep(SETTLE_PAUSE).await;
    }
    panic!("scrub never completed, an old snapshot stayed: {last:?}");
}

/// `purge_history` that ends complete: the rows are rewritten once (the `Purged` it returns is
/// that call's), then the scrub is repeated until no older snapshot holds the old tuples. Errors
/// of the purge itself (unknown boundary, no graph) are returned unchanged.
pub async fn purge_history(
    store: &PgStore,
    ctx: &TenantCtx,
    purge: &Purge,
) -> Result<Purged, StoreError> {
    let rows = store.clone().with_auto_scrub(false);
    let done = rows.purge_history(ctx, purge).await?;
    scrub_complete(store, ctx).await;
    Ok(done)
}

/// A `PgStore` whose `purge_history` goes through [`purge_history`] above, for the conformance
/// kit (which takes an `Arc<dyn Store>` and calls the trait method). Every other method is the
/// store's own.
pub struct Settled(pub PgStore);

#[async_trait::async_trait]
impl Store for Settled {
    async fn create_graph(&self, ctx: &TenantCtx, meta: CommitMeta) -> Result<Commit, StoreError> {
        self.0.create_graph(ctx, meta).await
    }
    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError> {
        self.0.graph_exists(ctx).await
    }
    async fn branches(&self, ctx: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        self.0.branches(ctx).await
    }
    async fn create_branch(
        &self,
        ctx: &TenantCtx,
        name: &BranchName,
        from: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        self.0.create_branch(ctx, name, from).await
    }
    async fn delete_branch(&self, ctx: &TenantCtx, name: &BranchName) -> Result<(), StoreError> {
        self.0.delete_branch(ctx, name).await
    }
    async fn resolve(&self, ctx: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        self.0.resolve(ctx, at).await
    }
    async fn commit(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        expected_head: Option<&CommitId>,
        changes: ChangeSet,
        meta: CommitMeta,
    ) -> Result<Commit, StoreError> {
        self.0
            .commit(ctx, branch, expected_head, changes, meta)
            .await
    }
    async fn merge(
        &self,
        ctx: &TenantCtx,
        source: &BranchName,
        target: &BranchName,
        resolutions: &[MergeResolution],
        meta: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        self.0.merge(ctx, source, target, resolutions, meta).await
    }
    async fn get_commit(&self, ctx: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        self.0.get_commit(ctx, id).await
    }
    async fn log(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        limit: usize,
    ) -> Result<Vec<Commit>, StoreError> {
        self.0.log(ctx, at, limit).await
    }
    async fn commit_at(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        self.0.commit_at(ctx, branch, at).await
    }
    async fn diff(&self, ctx: &TenantCtx, from: &Ref, to: &Ref) -> Result<Diff, StoreError> {
        self.0.diff(ctx, from, to).await
    }
    async fn get_node(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        self.0.get_node(ctx, at, id).await
    }
    async fn get_nodes(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ids: &[NodeId],
    ) -> Result<Vec<Option<Node>>, StoreError> {
        self.0.get_nodes(ctx, at, ids).await
    }
    async fn get_edge(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        self.0.get_edge(ctx, at, id).await
    }
    async fn nodes_by_type(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        self.0.nodes_by_type(ctx, at, ty).await
    }
    async fn nodes_by_prop(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.0.nodes_by_prop(ctx, at, ty, key, value).await
    }
    async fn nodes_by_prop_path(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        path: &[&str],
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.0.nodes_by_prop_path(ctx, at, ty, path, value).await
    }
    async fn edges_from(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.0.edges_from(ctx, at, node, ty).await
    }
    async fn edges_to(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.0.edges_to(ctx, at, node, ty).await
    }
    async fn search_text(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        self.0.search_text(ctx, at, query, types, limit).await
    }
    async fn purge_history(&self, ctx: &TenantCtx, purge: &Purge) -> Result<Purged, StoreError> {
        purge_history(&self.0, ctx, purge).await
    }
    async fn node_versions(
        &self,
        ctx: &TenantCtx,
        ids: &[ko_kernel::NodeId],
    ) -> Result<Vec<ko_store::NodeVersion>, StoreError> {
        self.0.node_versions(ctx, ids).await
    }
    async fn node_versions_mentioning(
        &self,
        ctx: &TenantCtx,
        ids: &[ko_kernel::NodeId],
    ) -> Result<Vec<ko_store::NodeVersion>, StoreError> {
        self.0.node_versions_mentioning(ctx, ids).await
    }
    async fn edges_to_ever(
        &self,
        ctx: &TenantCtx,
        to: &[ko_kernel::NodeId],
        ty: &str,
    ) -> Result<Vec<ko_kernel::Edge>, StoreError> {
        self.0.edges_to_ever(ctx, to, ty).await
    }
    async fn redacted_commits(&self, ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.0.redacted_commits(ctx).await
    }
    async fn purge_blocked(&self, ctx: &TenantCtx) -> Result<Option<PurgeBlock>, StoreError> {
        self.0.purge_blocked(ctx).await
    }
}
