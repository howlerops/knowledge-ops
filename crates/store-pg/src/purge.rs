//! Erasure: the logical purge (rows rewritten in one transaction) and `scrub` (the tenant's
//! text partition rewritten so the old tuples leave the data files).
//!
//! **The rule** (the one the persistent store applies, `backends/omnigraph/src/purge.rs`; the
//! trait documents it on `Purge`): a version is rewritten when the commit that *wrote* it is
//! neither `before` nor a descendant of `before`, on any branch. A version written by `before`
//! or a descendant is never touched, even if it holds the text. The rewrite is of the stored
//! version, so a read at `before` or at a later commit of a node whose newest version was
//! written earlier sees the erased form: the old text is not kept anywhere for kept commits to
//! read (`MemoryStore` keeps old snapshots for them; that is an in-memory artefact the persistent
//! store does not share, and ADR 0014 asks for the text to be gone from storage).

use std::collections::{BTreeSet, HashSet};

use ko_kernel::{CommitId, Node, TenantCtx};
use ko_store::{Purge, Purged, Replacement, StoreError};
use sqlx::{AssertSqlSafe, PgConnection, Row};
use uuid::Uuid;

use crate::error::{PgStoreError, be};
use crate::ident::node_token_text;
use crate::lineage::{commits_from, descendants};
use crate::rows::{json_text, node_from_row};
use crate::store_impl::begin_durable;
use crate::{PgStore, sql};

/// How long `scrub` waits for the exclusive lock on the tenant's text partition.
const LOCK_TIMEOUT_MS: u32 = 30_000;

/// The name of the tenant's partition of `node_text`.
pub(crate) fn partition_name(tenant: Uuid) -> String {
    format!("node_text_{}", tenant.simple())
}

/// Creates the tenant's partition of `node_text` inside the transaction that creates the graph.
/// The table is made apart and attached, which takes a lock on `node_text` that does not block
/// reads of the other tenants. Statistics on the text columns (and on the typed index's key) are
/// switched off: the planner's most-common-values lists would copy text into `pg_statistic`,
/// where a purge cannot reach it.
pub(crate) async fn create_partition(
    tx: &mut PgConnection,
    tenant: Uuid,
) -> Result<(), StoreError> {
    let name = partition_name(tenant);
    let steps = [
        format!("CREATE TABLE {name} (LIKE node_text INCLUDING DEFAULTS)"),
        format!(
            "ALTER TABLE {name} ALTER COLUMN props SET STATISTICS 0, ALTER COLUMN tokens SET STATISTICS 0"
        ),
        format!(
            "ALTER TABLE node_text ATTACH PARTITION {name} FOR VALUES IN ('{}')",
            tenant.hyphenated()
        ),
    ];
    for s in steps {
        sqlx::query(AssertSqlSafe(s))
            .execute(&mut *tx)
            .await
            .map_err(be)?;
    }
    // Attaching made this partition's index of every index of the parent. The typed one is over
    // an expression, which gets statistics of its own: switch them off here, before any `ANALYZE`
    // can see the partition (spec 0160).
    let typed: Vec<String> = sqlx::query_scalar(
        "SELECT i.indexrelid::regclass::text FROM pg_index i JOIN pg_inherits h ON h.inhrelid = i.indexrelid \
         WHERE i.indrelid = $1::regclass AND h.inhparent = to_regclass('node_text_typed')",
    )
    .bind(&name)
    .fetch_all(&mut *tx)
    .await
    .map_err(be)?;
    for index in typed {
        sqlx::query(AssertSqlSafe(format!(
            "ALTER INDEX {index} ALTER COLUMN 1 SET STATISTICS 0"
        )))
        .execute(&mut *tx)
        .await
        .map_err(be)?;
    }
    Ok(())
}

/// The node as a purge leaves it, or `None` if the purge changes nothing in it.
fn redact(node: &Node, purge: &Purge) -> Option<Node> {
    let mut new = node.clone();
    if let Some(replacement) = purge.nodes.get(&node.id) {
        match replacement {
            Replacement::Props(set) => {
                for (k, v) in set {
                    if let Some(slot) = new.props.get_mut(k) {
                        *slot = v.clone();
                    }
                }
            }
            Replacement::Remove => new.props.clear(),
        }
    } else if let Some(v) = purge
        .versions
        .iter()
        .find(|v| v.node == node.id && v.old == node.props)
    {
        new.props = v.new.clone();
    }
    (new != *node).then_some(new)
}

/// What `scrub` did and whether the old tuples can be gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubReport {
    /// True when nothing visible to the crate could have kept an old tuple alive through the
    /// rewrite: no other session, prepared transaction, replication slot or replica held a
    /// snapshot older than the purge. When false the text may still be in the data files; run
    /// `scrub` again once they are gone (`scrub_pending` stays true meanwhile).
    pub complete: bool,
    /// Size of the tenant's text partition (heap, TOAST, indexes) before and after, in bytes.
    pub bytes_before: i64,
    pub bytes_after: i64,
    /// Other sessions of this database with a snapshot older than the purge. Only sessions the
    /// role may see in `pg_stat_activity` are counted.
    pub sessions_holding_old_snapshots: i64,
    pub prepared_transactions: i64,
    pub replication_slots: i64,
    /// Replicas whose `hot_standby_feedback` holds an older snapshot.
    pub replicas: i64,
}

impl PgStore {
    /// The logical purge: rewrites the rows, marks the commits, records that a scrub is due.
    pub(crate) async fn purge_rows(
        &self,
        ctx: &TenantCtx,
        purge: &Purge,
    ) -> Result<Purged, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        self.require_graph(ctx).await?;
        let mut tx = begin_durable(&self.pool).await?;
        // No commit on an existing branch can run while the purge decides what is older.
        sqlx::query("SELECT name FROM branches WHERE tenant = $1 ORDER BY name FOR UPDATE")
            .bind(tenant)
            .fetch_all(&mut *tx)
            .await
            .map_err(be)?;
        // The boundary's own row, then only the commits at or after it: a version is kept when
        // the commit that wrote it is the boundary or one of its descendants, and a descendant
        // always has a larger `seq` than its ancestors (spec 0190: the purge does not read the
        // tenant's whole commit table).
        let boundary: Option<i64> =
            sqlx::query_scalar("SELECT seq FROM commits WHERE tenant = $1 AND id = $2")
                .bind(tenant)
                .bind(purge.before.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(be)?;
        let Some(boundary) = boundary else {
            return Err(StoreError::CommitNotFound(purge.before.to_string()));
        };
        let commits = commits_from(&mut tx, tenant, boundary).await?;
        let keep = descendants(&commits, purge.before.as_str());
        let kept_seqs: HashSet<i64> = commits
            .iter()
            .filter(|(id, _)| keep.contains(*id))
            .map(|(_, r)| r.head.seq)
            .collect();
        let ids: BTreeSet<Uuid> = purge
            .nodes
            .keys()
            .copied()
            .chain(purge.versions.iter().map(|v| v.node))
            .map(|n| n.as_uuid())
            .collect();
        if ids.is_empty() {
            return Ok(Purged::default());
        }
        let rows = sqlx::query(sql::PURGE_ROWS)
            .bind(tenant)
            .bind(ids.iter().copied().collect::<Vec<_>>())
            .fetch_all(&mut *tx)
            .await
            .map_err(be)?;
        let mut up_ids = Vec::new();
        let mut up_seqs = Vec::new();
        let mut up_props = Vec::new();
        let mut up_tok = Vec::new();
        let mut redacted_seqs: Vec<i64> = Vec::new();
        for r in &rows {
            let seq: i64 = r.try_get("seq").map_err(be)?;
            if kept_seqs.contains(&seq) {
                continue;
            }
            let node = node_from_row(r)?;
            let Some(new) = redact(&node, purge) else {
                continue;
            };
            up_ids.push(node.id.as_uuid());
            up_seqs.push(seq);
            up_props.push(json_text(&new.props)?);
            up_tok.push(node_token_text(&new.props));
            redacted_seqs.push(seq);
        }
        if up_ids.is_empty() {
            return Ok(Purged::default());
        }
        // A scrub that is copying the partition holds a copy of the text this purge rewrites:
        // end it and drop its copy (spec 0193). The branches are locked, as the scrub's own swap
        // locks them before the run row, so the two cannot wait for each other.
        crate::rebuild::abort_copy(&mut tx, tenant).await?;
        sqlx::query(sql::PURGE_UPDATE)
            .bind(tenant)
            .bind(&up_ids)
            .bind(&up_seqs)
            .bind(&up_props)
            .bind(&up_tok)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        let redacted: BTreeSet<CommitId> = sqlx::query_scalar::<_, String>(
            "UPDATE commits SET redacted = true WHERE tenant = $1 AND seq = ANY($2::bigint[]) RETURNING id",
        )
        .bind(tenant)
        .bind(&redacted_seqs)
        .fetch_all(&mut *tx)
        .await
        .map_err(be)?
        .into_iter()
        .map(CommitId::new)
        .collect();
        // A scrub is due, and no session whose snapshot is older than this transaction may be
        // left holding the old tuples when it runs.
        sqlx::query(
            "UPDATE graphs SET scrub_xid = greatest(coalesce(scrub_xid, 0), pg_current_xact_id()::text::bigint) WHERE tenant = $1",
        )
        .bind(tenant)
        .execute(&mut *tx)
        .await
        .map_err(be)?;
        tx.commit().await.map_err(be)?;
        Ok(Purged {
            versions: up_ids.len(),
            commits: redacted.into_iter().collect(),
        })
    }

    /// Whether a purge rewrote text that a `scrub` has not yet removed from the data files.
    pub async fn scrub_pending(&self, ctx: &TenantCtx) -> Result<bool, PgStoreError> {
        let row: Option<Option<i64>> =
            sqlx::query_scalar("SELECT scrub_xid FROM graphs WHERE tenant = $1")
                .bind(ctx.tenant().as_uuid())
                .fetch_optional(&self.pool)
                .await?;
        match row {
            None => Err(PgStoreError::GraphNotFound),
            Some(x) => Ok(x.is_some()),
        }
    }

    /// The scrub before spec 0193, kept for comparison and for an operator who prefers it:
    /// removes erased text from the tenant's data files with `VACUUM FULL` of this tenant's text
    /// partition, which rewrites its heap, its TOAST table and its indexes into new files and
    /// drops the old ones. Other tenants' partitions and tables are not touched. The partition is
    /// locked exclusively while it runs (reads and commits of this tenant wait), and the work
    /// is proportional to the tenant's text, not to the purge.
    ///
    /// This does not reach what Postgres keeps outside the relation files: see `AGENTS.md`
    /// (WAL, backups, replicas, the storage below the filesystem). It returns a report; when
    /// `complete` is false an older snapshot kept some old tuples, and `scrub` must be run
    /// again later.
    pub async fn scrub_blocking(&self, ctx: &TenantCtx) -> Result<ScrubReport, PgStoreError> {
        let tenant = ctx.tenant().as_uuid();
        let pending: Option<Option<i64>> =
            sqlx::query_scalar("SELECT scrub_xid FROM graphs WHERE tenant = $1")
                .bind(tenant)
                .fetch_optional(&self.pool)
                .await?;
        let pending = pending.ok_or(PgStoreError::GraphNotFound)?;
        let (rel, bytes_before): (String, i64) = sqlx::query_as(
            "SELECT c.oid::regclass::text, pg_total_relation_size(c.oid) FROM pg_class c \
             JOIN pg_inherits i ON i.inhrelid = c.oid \
             WHERE i.inhparent = 'node_text'::regclass AND c.relname = $1",
        )
        .bind(partition_name(tenant))
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| {
            PgStoreError::Store(StoreError::Backend(
                "the tenant's text partition is missing".to_owned(),
            ))
        })?;

        // One connection for the whole step, so the checks and the rewrite see one session.
        let mut conn = self.pool.acquire().await?;
        let xid32 = pending.map(|p| (p as u64 % 4_294_967_296).to_string());
        let before = match &xid32 {
            Some(x) => holders(&mut conn, x).await?,
            None => Holders::default(),
        };
        // The exclusive lock queues behind every reader of this tenant's text, and new readers
        // queue behind it: do not wait for ever. `rel` came from `regclass::text`, so it is
        // already quoted where it needs to be.
        sqlx::raw_sql(AssertSqlSafe(format!(
            "SET lock_timeout = '{LOCK_TIMEOUT_MS}ms'"
        )))
        .execute(&mut *conn)
        .await?;
        let vacuumed = sqlx::raw_sql(AssertSqlSafe(format!("VACUUM (FULL) {rel}")))
            .execute(&mut *conn)
            .await;
        sqlx::raw_sql("RESET lock_timeout")
            .execute(&mut *conn)
            .await?;
        vacuumed?;
        let after = match &xid32 {
            Some(x) => holders(&mut conn, x).await?,
            None => Holders::default(),
        };
        let held = before.max(after);
        let bytes_after: i64 = sqlx::query_scalar("SELECT pg_total_relation_size($1::regclass)")
            .bind(&rel)
            .fetch_one(&mut *conn)
            .await?;
        let complete = held == Holders::default();
        if complete && let Some(p) = pending {
            // Only the mark this scrub saw: a purge that committed meanwhile keeps its own.
            sqlx::query("UPDATE graphs SET scrub_xid = NULL WHERE tenant = $1 AND scrub_xid = $2")
                .bind(tenant)
                .bind(p)
                .execute(&mut *conn)
                .await?;
        }
        Ok(ScrubReport {
            complete,
            bytes_before,
            bytes_after,
            sessions_holding_old_snapshots: held.sessions,
            prepared_transactions: held.prepared,
            replication_slots: held.slots,
            replicas: held.replicas,
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Holders {
    pub(crate) sessions: i64,
    pub(crate) prepared: i64,
    pub(crate) slots: i64,
    pub(crate) replicas: i64,
}

impl Holders {
    fn max(self, o: Holders) -> Holders {
        Holders {
            sessions: self.sessions.max(o.sessions),
            prepared: self.prepared.max(o.prepared),
            slots: self.slots.max(o.slots),
            replicas: self.replicas.max(o.replicas),
        }
    }
}

/// What holds a snapshot at or before transaction `xid32` (the purge's): VACUUM FULL keeps a
/// dead tuple while any such snapshot could still see it.
pub(crate) async fn holders(conn: &mut PgConnection, xid32: &str) -> Result<Holders, sqlx::Error> {
    let row = sqlx::query(
        "SELECT \
         (SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid() \
            AND backend_xmin IS NOT NULL AND age(backend_xmin) >= age($1::text::xid)) AS sessions, \
         (SELECT count(*) FROM pg_prepared_xacts WHERE age(transaction) >= age($1::text::xid)) AS prepared, \
         (SELECT count(*) FROM pg_replication_slots WHERE (xmin IS NOT NULL AND age(xmin) >= age($1::text::xid)) \
            OR (catalog_xmin IS NOT NULL AND age(catalog_xmin) >= age($1::text::xid))) AS slots, \
         (SELECT count(*) FROM pg_stat_replication WHERE backend_xmin IS NOT NULL \
            AND age(backend_xmin) >= age($1::text::xid)) AS replicas",
    )
    .bind(xid32)
    .fetch_one(conn)
    .await?;
    Ok(Holders {
        sessions: row.try_get("sessions")?,
        prepared: row.try_get("prepared")?,
        slots: row.try_get("slots")?,
        replicas: row.try_get("replicas")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_partition_name_is_a_safe_identifier() {
        let n = partition_name(Uuid::from_u128(0xabc));
        assert_eq!(n, "node_text_00000000000000000000000000000abc");
        assert!(n.len() < 63);
        assert!(n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    }
}
