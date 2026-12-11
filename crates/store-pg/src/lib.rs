//! A `ko_store::Store` on Postgres (spec 0118, from the prototype of spike 0116).
//!
//! **Tenancy.** Every table carries the tenant id first in its key, every statement filters on
//! it, and every method takes the `&TenantCtx` the trait gives it. Nothing here reaches tenant
//! data without one.
//!
//! **Reading at a commit.** Commits have a global increasing `seq` and form *lines* (first-parent
//! chains); a commit stores its *lineage*, the `(line, max seq)` segments of its history. A row
//! is visible at a commit when its line is in the lineage and its seq is at most that line's
//! max; the state of an item is its newest visible version. See `schema.sql`.
//!
//! **Erasure.** Property text lives in `node_text`, a table with one partition per tenant graph.
//! `purge_history` rewrites rows there; [`PgStore::scrub`] replaces that tenant's partition by a
//! copy of its live rows, in bounded steps ([`PgStore::scrub_step`], spec 0193: the tenant's reads and
//! commits wait only for the swap, milliseconds), and drops the old heap, TOAST and indexes so the
//! old tuples leave the data files. What the crate
//! cannot reach (WAL, backups, replicas, the disk below the filesystem) is the operator's: see
//! `AGENTS.md`.
//!
//! **Group commit.** Commits without an expected head queue per (tenant, branch) and are written
//! several to a transaction. A call returns only after COMMIT returned, and each transaction pins
//! `synchronous_commit = on`, so an acknowledged commit survives a crash of this process and of
//! the server.

mod error;
mod group;
mod ident;
mod lineage;
mod migrate;
mod purge;
mod rebuild;
mod rows;
mod scoped;
mod shape;
mod sql;
mod store_impl;
mod write;

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use ko_kernel::{CommitId, Node, NodeId, TenantCtx, TypeName};
use ko_store::{Ref, StoreError, job_reads};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

pub use error::PgStoreError;
pub use lineage::Head;
pub use purge::ScrubReport;
pub use rebuild::{ScrubPhase, ScrubProgress, ScrubStep};
#[doc(hidden)]
pub use rebuild::{last_swap_detail, last_swap_millis};

use error::{be, is_lock_unavailable};
use rows::node_from_row_as;

const SCHEMA: &str = include_str!("schema.sql");

/// Held across `migrate` so two processes starting together do not race on `CREATE TABLE`.
const MIGRATE_LOCK: i64 = 0x6b6f_5f73_746f_7265;

/// Commits that may share one transaction.
const GROUP_MAX: usize = 64;

/// Postgres-backed store. Clones share the pool, the lineage cache and the group-commit queues.
#[derive(Clone)]
pub struct PgStore {
    pub(crate) pool: PgPool,
    /// Commit lineages never change, so they are cached by (tenant, commit id). Only commits
    /// that were durably written are put here.
    cache: Arc<Mutex<HashMap<(Uuid, String), Head>>>,
    pub(crate) group_on: bool,
    pub(crate) groups: Arc<Mutex<group::GroupMap>>,
    /// Whether `purge_history` runs `scrub` itself (default on).
    pub(crate) auto_scrub: bool,
    /// True once `node_text.ty` is known to exist (spec 0157): a store started before `migrate`
    /// has run writes the text rows without it (and reads still find them, see `sql::by_prop`).
    ty_column: Arc<std::sync::atomic::AtomicBool>,
    /// Which by-property statement each (tenant, type, key) uses (spec 0160).
    shapes: Arc<shape::Shapes>,
}

/// The text of a statement the store runs for this tenant, for tests and operators that measure
/// its plan (`"by_prop"`, `"by_prop_narrow"`, `"by_prop_pre0157"` or `"get_nodes"`). `"by_prop"` is
/// the statement of a wide read (typed index), `"by_prop_narrow"` the one a read starts with
/// (spec 0160) and `"by_prop_pre0157"` the statement before spec 0157, for comparison. Not part
/// of the `Store` contract.
#[doc(hidden)]
pub fn statement_text(name: &str, tenant: Uuid) -> Option<String> {
    match name {
        "by_prop" => Some(sql::by_prop(tenant)),
        "by_prop_narrow" => Some(sql::by_prop_narrow(tenant)),
        "by_prop_pre0157" => Some(sql::by_prop_pre0157(tenant)),
        "get_nodes" => Some(sql::GET_NODES.clone()),
        _ => None,
    }
}

/// The two containment probes for a value at `path`: the value itself, and an array holding it.
/// `["a", "b"]` and `v` give `{"a":{"b":v}}` and `{"a":{"b":[v]}}`.
pub(crate) fn nested_probes(
    path: &[&str],
    value: &serde_json::Value,
) -> (serde_json::Value, serde_json::Value) {
    let wrap = |leaf: serde_json::Value| {
        path.iter()
            .rev()
            .fold(leaf, |inner, key| serde_json::json!({ *key: inner }))
    };
    (wrap(value.clone()), wrap(serde_json::json!([value])))
}

impl PgStore {
    /// Connects a pool (16 connections) to `url`. The tables are not created: call `migrate`.
    pub async fn connect(url: &str) -> Result<Self, PgStoreError> {
        let opts =
            PgConnectOptions::from_str(url).map_err(|e| PgStoreError::InvalidUrl(e.to_string()))?;
        let pool = PgPoolOptions::new()
            .max_connections(16)
            .connect_with(opts)
            .await?;
        Ok(Self::from_pool(pool))
    }

    /// A store over a pool the caller made (for example with a `search_path` of its own).
    pub fn from_pool(pool: PgPool) -> Self {
        Self {
            pool,
            cache: Arc::default(),
            group_on: false,
            groups: Arc::default(),
            auto_scrub: true,
            ty_column: Arc::default(),
            shapes: Arc::default(),
        }
    }

    /// How long a (type, key) stays on the wide by-property statement before a call tries the
    /// narrow one again (default five minutes). For tests.
    #[doc(hidden)]
    pub fn with_wide_ttl(mut self, ttl: std::time::Duration) -> Self {
        self.shapes = Arc::new(shape::Shapes::new(ttl));
        self
    }

    /// `"narrow"` or `"wide"`: the by-property statement the next read of `ty` by `path` uses
    /// (spec 0160). For tests and operators.
    #[doc(hidden)]
    pub fn by_prop_statement(&self, ctx: &TenantCtx, ty: &TypeName, path: &[&str]) -> &'static str {
        match self.shapes.pick(
            ctx.tenant().as_uuid(),
            ty.as_str(),
            path,
            std::time::Instant::now(),
        ) {
            shape::Statement::Narrow => "narrow",
            shape::Statement::Wide => "wide",
        }
    }

    /// Whether `node_text` has the `ty` column, asked of the database until it has (then never
    /// again: a column is not removed).
    pub(crate) async fn has_ty_column(&self) -> Result<bool, sqlx::Error> {
        use std::sync::atomic::Ordering::Relaxed;
        if self.ty_column.load(Relaxed) {
            return Ok(true);
        }
        let there: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass('node_text') \
             AND attname = 'ty' AND NOT attisdropped)",
        )
        .fetch_one(&self.pool)
        .await?;
        if there {
            self.ty_column.store(true, Relaxed);
        }
        Ok(there)
    }

    /// Creates the tables (idempotent, safe to run from several processes at once).
    ///
    /// Never deadlocks with a commit, or with another `migrate` (spec 0175, `migrate.rs`):
    ///
    /// - One session, one lock. `migrate` runs on a connection of its own (not from the pool, so a
    ///   cancelled call closes it and the lock goes with it) that holds the migrate advisory lock for the
    ///   whole run. It asks for the lock with `pg_try_advisory_lock` in a loop, never by waiting: a
    ///   session that waits inside a statement holds a snapshot, and the `CREATE INDEX CONCURRENTLY` of
    ///   the process that has the lock waits for every older snapshot of the database, so the two would
    ///   wait for each other.
    /// - A database that is complete costs catalog reads only. One that is not takes the locks it needs
    ///   with `NOWAIT` (a busy table is an error, never a wait) and starts over after a pause until it
    ///   has them all, or after about a minute and a half gives up with an error (running `migrate`
    ///   again is safe).
    pub async fn migrate(&self) -> Result<(), PgStoreError> {
        let mut conn = self.pool.acquire().await?.detach();
        let done = self.migrate_on(&mut conn).await;
        // Closing the connection ends the session, which releases the advisory lock.
        let _ = sqlx::Connection::close(conn).await;
        done?;
        self.ty_column
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    async fn migrate_on(&self, conn: &mut sqlx::PgConnection) -> Result<(), PgStoreError> {
        let mut polls = 0;
        loop {
            let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
                .bind(MIGRATE_LOCK)
                .fetch_one(&mut *conn)
                .await?;
            if got {
                break;
            }
            polls += 1;
            tokio::time::sleep(migrate::pause(polls)).await;
        }
        let mut attempt = 0;
        while !Self::apply_schema_once(conn).await? {
            attempt += 1;
            if attempt >= migrate::LOCK_ATTEMPTS {
                return Err(PgStoreError::Store(StoreError::Backend(
                    "migrate: a table it must change stayed busy; run it again".to_owned(),
                )));
            }
            tokio::time::sleep(migrate::pause(attempt)).await;
        }
        self.ty_column
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Self::index_partitions_locked(conn).await
    }

    /// One try at the schema step. `Ok(false)`: a lock was busy, nothing was changed.
    async fn apply_schema_once(conn: &mut sqlx::PgConnection) -> Result<bool, PgStoreError> {
        use sqlx::Connection;
        let mut tx = conn.begin().await?;
        match Self::apply_schema_in(&mut tx).await {
            Ok(true) => {
                tx.commit().await?;
                Ok(true)
            }
            Ok(false) => {
                tx.rollback().await?;
                Ok(false)
            }
            Err(PgStoreError::Database(e)) if is_lock_unavailable(&e) => {
                tx.rollback().await?;
                Ok(false)
            }
            Err(e) => {
                let _ = tx.rollback().await;
                Err(e)
            }
        }
    }

    async fn apply_schema_in(tx: &mut sqlx::PgConnection) -> Result<bool, PgStoreError> {
        if migrate::schema_is_current(tx).await? {
            return Ok(true);
        }
        if !migrate::lock_for_ddl(tx).await? {
            return Ok(false);
        }
        // A net for the locks the statements below take beyond the ones held now (objects made in
        // this transaction, catalog rows): a refusal is a retry, never a wait for a commit.
        sqlx::query("SET LOCAL lock_timeout = '200ms'")
            .execute(&mut *tx)
            .await?;
        Self::set_aside_typed_index_0157(tx).await?;
        sqlx::raw_sql(SCHEMA).execute(&mut *tx).await?;
        Ok(true)
    }

    /// Builds the `props` index on every text partition that has none (databases made before
    /// spec 0128), one partition at a time with `CREATE INDEX CONCURRENTLY`, which lets reads and
    /// commits go on (a build waits for transactions that are open when it starts, and takes
    /// time proportional to the partition). A failed earlier build leaves an invalid index; it is
    /// dropped and rebuilt. Each finished index is attached to the parent index, which becomes
    /// valid with the last one. Runs outside a transaction, under the migrate lock.
    async fn index_partitions_locked(conn: &mut sqlx::PgConnection) -> Result<(), PgStoreError> {
        // Spec 0157: the typed index needs `node_text.ty` of every old row first, so the index is
        // built once over the right keys (a partition with a valid typed index was filled before).
        // Spec 0160: its statistics are switched off before it is attached.
        Self::build_missing(
            conn,
            "node_text_typed",
            "typed",
            &format!(
                "gin (({}) jsonb_path_ops) WITH (fastupdate = off)",
                sql::TYPED_KEY
            ),
            true,
        )
        .await?;
        Self::drop_typed_index_0157(conn).await;
        Self::build_missing(
            conn,
            "node_text_props",
            "props",
            "gin (props jsonb_path_ops) WITH (fastupdate = off)",
            false,
        )
        .await
    }

    /// Spec 0160: the typed index of spec 0157 (over `node_text_key(ty, props)`) has another key
    /// and statistics that copy text, so it is replaced. This renames it (and its partitions'
    /// indexes) so that `schema.sql` can make the new parent index under the name `node_text_typed`,
    /// and reads keep using the old partition indexes (the old statement is not in this build,
    /// but another process may run it) until the new ones are built. Nothing to do when there is
    /// no such index. Runs in the transaction of `migrate`, which holds the migrate lock.
    async fn set_aside_typed_index_0157(tx: &mut sqlx::PgConnection) -> Result<(), PgStoreError> {
        let old: Option<i64> = sqlx::query_scalar(
            "SELECT c.oid::int8 FROM pg_class c WHERE c.oid = to_regclass('node_text_typed') \
               AND EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_class'::regclass \
                             AND d.refclassid = 'pg_proc'::regclass AND d.objid = c.oid \
                             AND d.refobjid = to_regproc('node_text_key'))",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(parent) = old else {
            return Ok(());
        };
        let children: Vec<(i64, String)> = sqlx::query_as(
            "SELECT c.oid::int8, c.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid \
             WHERE i.inhparent = $1::oid::regclass",
        )
        .bind(parent)
        .fetch_all(&mut *tx)
        .await?;
        for (oid, name) in children {
            sqlx::query(AssertSqlSafe(format!(
                "ALTER INDEX {name} RENAME TO old0157_{oid}"
            )))
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(AssertSqlSafe(format!(
            "ALTER INDEX node_text_typed RENAME TO old0157_{parent}"
        )))
        .execute(&mut *tx)
        .await?;
        Ok(())
    }

    /// Drops the typed index of spec 0157 once the new one is valid on every partition (the new
    /// parent index is valid then). A statement that needs the locks on every partition takes them
    /// with `NOWAIT`, a few seconds of tries; if it cannot get them, or fails for any other reason, the old index stays (it
    /// costs a write per node version and nothing else) and the next `migrate` tries again.
    async fn drop_typed_index_0157(conn: &mut sqlx::PgConnection) {
        let ready: Result<Option<bool>, sqlx::Error> = sqlx::query_scalar(
            "SELECT indisvalid FROM pg_index WHERE indexrelid = to_regclass('node_text_typed')",
        )
        .fetch_optional(&mut *conn)
        .await;
        if !matches!(ready, Ok(Some(true))) {
            return;
        }
        let old: Result<Vec<String>, sqlx::Error> = sqlx::query_scalar(
            "SELECT x.indexrelid::regclass::text FROM pg_index x WHERE x.indrelid = to_regclass('node_text') \
               AND EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_class'::regclass \
                             AND d.refclassid = 'pg_proc'::regclass AND d.objid = x.indexrelid \
                             AND d.refobjid = to_regproc('node_text_key'))",
        )
        .fetch_all(&mut *conn)
        .await;
        for name in old.unwrap_or_default() {
            let mut result = Ok(false);
            for attempt in 0..40 {
                result = Self::drop_index_nowait(conn, &name).await;
                if !matches!(result, Ok(false)) {
                    break;
                }
                tokio::time::sleep(migrate::pause(attempt)).await;
            }
            match result {
                Ok(true) => {}
                Ok(false) => {
                    tracing::warn!(index = %name, "the typed index of spec 0157 was not dropped (the table stayed busy); the next migrate tries again");
                }
                Err(e) => {
                    tracing::warn!(index = %name, error = %e, "the typed index of spec 0157 was not dropped; the next migrate tries again");
                }
            }
        }
    }

    /// `DROP INDEX` of a partitioned index locks the table and every partition exclusively. The
    /// locks are taken with `NOWAIT` first (spec 0175), so the statement never waits behind a commit
    /// while holding a lock a commit needs. `Ok(false)`: busy, nothing changed.
    async fn drop_index_nowait(
        conn: &mut sqlx::PgConnection,
        name: &str,
    ) -> Result<bool, sqlx::Error> {
        use sqlx::Connection;
        let mut tx = conn.begin().await?;
        let locked = sqlx::query("LOCK TABLE node_text IN ACCESS EXCLUSIVE MODE NOWAIT")
            .execute(&mut *tx)
            .await;
        match locked {
            Ok(_) => {}
            Err(e) if is_lock_unavailable(&e) => {
                tx.rollback().await?;
                return Ok(false);
            }
            Err(e) => return Err(e),
        }
        sqlx::query("SET LOCAL lock_timeout = '200ms'")
            .execute(&mut *tx)
            .await?;
        let dropped = sqlx::query(AssertSqlSafe(format!("DROP INDEX {name}")))
            .execute(&mut *tx)
            .await;
        match dropped {
            Ok(_) => {
                tx.commit().await?;
                Ok(true)
            }
            Err(e) if is_lock_unavailable(&e) => {
                tx.rollback().await?;
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    /// For every text partition with no valid index attached to `parent`: (optionally fills in
    /// `ty`, then) builds `{partition}_{suffix}` concurrently and attaches it. For the typed index
    /// (`typed`) the statistics of the index's expression are switched off before it is attached,
    /// and a build that an `ANALYZE` reached first (its most-common-values list would hold text,
    /// out of reach of a purge) is dropped and built again.
    async fn build_missing(
        conn: &mut sqlx::PgConnection,
        parent: &str,
        suffix: &str,
        definition: &str,
        typed: bool,
    ) -> Result<(), PgStoreError> {
        let todo: Vec<String> = sqlx::query_scalar(
            "SELECT c.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid \
             WHERE i.inhparent = $1::regclass \
               AND NOT EXISTS (SELECT 1 FROM pg_index x JOIN pg_inherits ii ON ii.inhrelid = x.indexrelid \
                               WHERE x.indrelid = c.oid AND x.indisvalid AND ii.inhparent = $2::regclass) \
             ORDER BY c.relname",
        )
        .bind("node_text")
        .bind(parent)
        .fetch_all(&mut *conn)
        .await?;
        for part in todo {
            let name = format!("{part}_{suffix}");
            let broken: Option<String> = sqlx::query_scalar(
                "SELECT x.indexrelid::regclass::text FROM pg_index x JOIN pg_class k ON k.oid = x.indexrelid \
                 WHERE x.indrelid = $1::regclass AND k.relname = $2",
            )
            .bind(&part)
            .bind(&name)
            .fetch_optional(&mut *conn)
            .await?;
            if let Some(old) = broken {
                // Only an unattached index of this name can be here (the attached ones are
                // excluded above): a build that failed or was cancelled.
                sqlx::query(AssertSqlSafe(format!("DROP INDEX CONCURRENTLY {old}")))
                    .execute(&mut *conn)
                    .await?;
            }
            if typed && Self::has_untyped_rows(conn, &part).await? {
                Self::backfill_ty(conn, &part).await?;
            }
            for attempt in 0..3 {
                sqlx::query(AssertSqlSafe(format!(
                    "CREATE INDEX CONCURRENTLY {name} ON {part} USING {definition}"
                )))
                .execute(&mut *conn)
                .await?;
                if !typed {
                    break;
                }
                sqlx::query(AssertSqlSafe(format!(
                    "ALTER INDEX {name} ALTER COLUMN 1 SET STATISTICS 0"
                )))
                .execute(&mut *conn)
                .await?;
                if !Self::index_has_statistics(conn, &name).await? {
                    break;
                }
                if attempt == 2 {
                    return Err(PgStoreError::Store(StoreError::Backend(format!(
                        "statistics of {name} keep being made before they can be switched off"
                    ))));
                }
                sqlx::query(AssertSqlSafe(format!("DROP INDEX CONCURRENTLY {name}")))
                    .execute(&mut *conn)
                    .await?;
            }
            sqlx::query(AssertSqlSafe(format!(
                "ALTER INDEX {parent} ATTACH PARTITION {name}"
            )))
            .execute(&mut *conn)
            .await?;
        }
        Ok(())
    }

    /// Whether a partition has a row whose `ty` is not filled in.
    async fn has_untyped_rows(
        conn: &mut sqlx::PgConnection,
        part: &str,
    ) -> Result<bool, PgStoreError> {
        Ok(sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT EXISTS (SELECT 1 FROM {part} WHERE ty IS NULL)"
        )))
        .fetch_one(&mut *conn)
        .await?)
    }

    /// Whether `ANALYZE` has made statistics for the index (the view shows them to its owner).
    async fn index_has_statistics(
        conn: &mut sqlx::PgConnection,
        index: &str,
    ) -> Result<bool, PgStoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stats s JOIN pg_class c ON c.relname = s.tablename \
               JOIN pg_namespace n ON n.oid = c.relnamespace AND n.nspname = s.schemaname \
               WHERE c.oid = $1::regclass)",
        )
        .bind(index)
        .fetch_one(&mut *conn)
        .await?)
    }

    /// Fills `node_text.ty` from `node_versions.ty` for a partition, 10,000 rows to a statement
    /// (each its own short transaction: commits and reads go on between them), walking the
    /// primary key so the cost is linear in the partition. A row already filled is not written.
    async fn backfill_ty(conn: &mut sqlx::PgConnection, part: &str) -> Result<(), PgStoreError> {
        let step = format!(
            "WITH b AS (SELECT t.tenant, t.node_id, t.seq, v.ty FROM {part} t \
               JOIN node_versions v ON v.tenant = t.tenant AND v.node_id = t.node_id AND v.seq = t.seq \
               WHERE (t.tenant, t.node_id, t.seq) > ($1, $2, $3) ORDER BY t.tenant, t.node_id, t.seq LIMIT 10000), \
             u AS (UPDATE {part} p SET ty = b.ty FROM b \
               WHERE p.tenant = b.tenant AND p.node_id = b.node_id AND p.seq = b.seq AND p.ty IS DISTINCT FROM b.ty) \
             SELECT tenant, node_id, seq FROM b ORDER BY tenant DESC, node_id DESC, seq DESC LIMIT 1"
        );
        let mut at = (uuid::Uuid::nil(), uuid::Uuid::nil(), 0_i64);
        loop {
            let last: Option<(uuid::Uuid, uuid::Uuid, i64)> =
                sqlx::query_as(AssertSqlSafe(step.as_str()))
                    .bind(at.0)
                    .bind(at.1)
                    .bind(at.2)
                    .fetch_optional(&mut *conn)
                    .await?;
            match last {
                Some(l) => at = l,
                None => return Ok(()),
            }
        }
    }

    /// Group commit: commits made without an expected head are written several to a
    /// transaction (each is still its own commit, with its own id and parent). Commits with an
    /// expected head are never grouped: the contract gives one winner per head.
    pub fn with_group_commit(mut self, on: bool) -> Self {
        self.group_on = on;
        self
    }

    /// Whether `purge_history` also scrubs (default true). With `false` a purge only rewrites
    /// the rows, and the erased text stays in the data files until the operator calls
    /// [`PgStore::scrub`]; [`PgStore::scrub_pending`] says whether that is still due.
    pub fn with_auto_scrub(mut self, on: bool) -> Self {
        self.auto_scrub = on;
        self
    }

    fn cache_get(&self, tenant: Uuid, id: &str) -> Option<Head> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(tenant, id.to_owned()))
            .cloned()
    }

    pub(crate) fn cache_put(&self, tenant: Uuid, head: &Head) {
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if c.len() > 100_000 {
            c.clear();
        }
        c.insert((tenant, head.id.clone()), head.clone());
    }

    pub(crate) async fn graph_exists_raw(&self, tenant: Uuid) -> Result<bool, StoreError> {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM graphs WHERE tenant = $1")
            .bind(tenant)
            .fetch_one(&self.pool)
            .await
            .map_err(be)?;
        Ok(n > 0)
    }

    /// `GraphNotFound` if the tenant has no graph, else `otherwise`.
    pub(crate) async fn not_found(&self, tenant: Uuid, otherwise: StoreError) -> StoreError {
        match self.graph_exists_raw(tenant).await {
            Ok(true) => otherwise,
            Ok(false) => StoreError::GraphNotFound,
            Err(e) => e,
        }
    }

    pub(crate) async fn require_graph(&self, ctx: &TenantCtx) -> Result<(), StoreError> {
        if self.graph_exists_raw(ctx.tenant().as_uuid()).await? {
            Ok(())
        } else {
            Err(StoreError::GraphNotFound)
        }
    }

    /// The commit a ref names, with its lineage. Inside a job read scope (spec 0155) a branch
    /// head is read once, until a commit attempt made in the scope on that branch returns.
    pub async fn lineage(&self, ctx: &TenantCtx, at: &Ref) -> Result<Head, StoreError> {
        match at {
            Ref::Branch(b) => {
                job_reads::head_memo(ctx.tenant(), b.as_str(), || self.lineage_fresh(ctx, at)).await
            }
            Ref::Commit(_) => self.lineage_fresh(ctx, at).await,
        }
    }

    /// [`PgStore::lineage`] that never answers from a scope: for a write that names a branch.
    pub(crate) async fn lineage_fresh(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
    ) -> Result<Head, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        match at {
            Ref::Branch(b) => {
                let row = sqlx::query(
                    "SELECT head_id AS id, head_seq AS seq, head_line AS line, head_depth AS depth, lin_lines, lin_max FROM branches WHERE tenant = $1 AND name = $2",
                )
                .bind(tenant)
                .bind(b.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(be)?;
                match row {
                    Some(r) => Head::from_row(&r),
                    None => Err(self
                        .not_found(tenant, StoreError::BranchNotFound(b.to_string()))
                        .await),
                }
            }
            Ref::Commit(c) => {
                if let Some(h) = self.cache_get(tenant, c.as_str()) {
                    return Ok(h);
                }
                let row = sqlx::query(
                    "SELECT id, seq, line, depth, lin_lines, lin_max FROM commits WHERE tenant = $1 AND id = $2",
                )
                .bind(tenant)
                .bind(c.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(be)?;
                match row {
                    Some(r) => {
                        let h = Head::from_row(&r)?;
                        self.cache_put(tenant, &h);
                        Ok(h)
                    }
                    None => Err(self
                        .not_found(tenant, StoreError::CommitNotFound(c.to_string()))
                        .await),
                }
            }
        }
    }

    /// One page of `nodes_by_type`, in id order, after `after` (exclusive). Not in the trait:
    /// the trait returns every node of the type.
    pub async fn nodes_by_type_page(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        after: Option<NodeId>,
        limit: i64,
    ) -> Result<Vec<Node>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        self.nodes_by_type_at(ctx, &h, ty, after, limit).await
    }

    pub(crate) async fn nodes_by_type_at(
        &self,
        ctx: &TenantCtx,
        h: &Head,
        ty: &TypeName,
        after: Option<NodeId>,
        limit: i64,
    ) -> Result<Vec<Node>, StoreError> {
        let rows = sqlx::query(AssertSqlSafe(sql::BY_TYPE.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(ty.as_str())
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(after.map(|n| n.as_uuid()).unwrap_or(Uuid::nil()))
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        rows.iter().map(rows::node_from_row).collect()
    }

    /// The plan of the `nodes_by_prop` query, one line per row. With `generic` the plan Postgres
    /// keeps for a prepared statement (parameters unknown); otherwise the plan for these values,
    /// run (`ANALYZE`, with buffer counts). A read-only diagnostic for tests and operators; not
    /// part of the `Store` contract.
    #[doc(hidden)]
    pub async fn explain_nodes_by_prop(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
        generic: bool,
    ) -> Result<Vec<String>, StoreError> {
        self.explain_nodes_by_prop_path(ctx, at, ty, &[key], value, generic)
            .await
    }

    /// [`PgStore::explain_nodes_by_prop`] for a path into the properties (spec 0137).
    #[doc(hidden)]
    pub async fn explain_nodes_by_prop_path(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        path: &[&str],
        value: &serde_json::Value,
        generic: bool,
    ) -> Result<Vec<String>, StoreError> {
        ko_store::check_prop_path(path)?;
        ko_store::check_prop_value(value)?;
        let h = self.lineage(ctx, at).await?;
        let (exact, in_array) = nested_probes(path, value);
        // The statement the next read of this (type, key) would run.
        let by_prop = match self.shapes.pick(
            ctx.tenant().as_uuid(),
            ty.as_str(),
            path,
            std::time::Instant::now(),
        ) {
            shape::Statement::Narrow => sql::by_prop_narrow(ctx.tenant().as_uuid()),
            shape::Statement::Wide => sql::by_prop(ctx.tenant().as_uuid()),
        };
        let rows = if generic {
            let text = format!("EXPLAIN (GENERIC_PLAN, COSTS OFF) {by_prop}");
            // The simple protocol: the statement has parameters that are never bound.
            sqlx::raw_sql(AssertSqlSafe(text))
                .fetch_all(&self.pool)
                .await
                .and_then(|rows| rows.iter().map(|r| r.try_get::<String, _>(0)).collect())
        } else {
            let text = format!("EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF) {by_prop}");
            sqlx::query_scalar::<_, String>(AssertSqlSafe(text))
                .bind(ctx.tenant().as_uuid())
                .bind(ty.as_str())
                .bind(&h.lines)
                .bind(&h.maxs)
                .bind(exact)
                .bind(in_array)
                .fetch_all(&self.pool)
                .await
        };
        rows.map_err(be)
    }

    /// The stored versions of one node visible at `at`, newest first, with the commit that
    /// wrote each (`None` node = a deletion). Not in the trait.
    pub async fn node_history(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
        limit: i64,
    ) -> Result<Vec<(CommitId, Option<Node>)>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let rows = sqlx::query(AssertSqlSafe(sql::HISTORY.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(id.as_uuid())
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let cid: String = r.try_get("id").map_err(be)?;
            let deleted: bool = r.try_get("deleted").map_err(be)?;
            let node = if deleted {
                None
            } else {
                Some(node_from_row_as(r, id)?)
            };
            out.push((CommitId::new(cid), node));
        }
        Ok(out)
    }
}
