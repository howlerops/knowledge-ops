//! The scrub in bounded steps (spec 0193).
//!
//! `VACUUM FULL` of the tenant's text partition (`PgStore::scrub_blocking`) removes erased text from
//! the data files but holds `ACCESS EXCLUSIVE` on the partition while it copies every live row: about
//! 26 ms a MB, so the tenant's reads and commits wait for seconds at 3,000 records and minutes at
//! 500,000. This module gets the same result with a lock that is held for the same few milliseconds
//! whatever the size of the tenant:
//!
//! 1. **begin**: a new table (`node_text_<uuid>_next`, the *shadow*) with the same columns, primary
//!    key, three GIN indexes, storage settings and statistics switches as the partition, a CHECK
//!    constraint equal to the partition bound (so attaching it later scans nothing), not attached.
//!    The run (`scrub_runs`) records a watermark: every row with `seq` at or below it is committed.
//! 2. **copy**: the live rows at or below the watermark go to the shadow in key order, a few
//!    thousand to a transaction, no lock but row locks on the run. Reads and commits go on in the
//!    old partition.
//! 3. **catch up**: rows written since (found through `commits.changed_nodes`, never by scanning the
//!    partition) are copied in chunks, each chunk up to a fresh safe watermark.
//! 4. **swap**: when fewer than `SWAP_TAIL_MAX` commits are left, one transaction takes the branch
//!    locks (no commit of the tenant runs), checks that no older snapshot exists, detaches the
//!    partition (`ACCESS EXCLUSIVE` on it and on `node_text`, `lock_timeout` 400 ms, tried again
//!    when busy), copies the last few commits, renames the shadow into place, attaches it, and
//!    records that the old table is to be dropped. Nothing in it depends on the size of the tenant.
//! 5. **drop**: the detached old table (heap, TOAST, indexes: every file that held the erased text)
//!    is dropped and `graphs.scrub_xid` is cleared in one transaction. Only now is the scrub done.
//!
//! **Why the shadow holds no erased text.** A run starts after a purge's transaction committed (the
//! scrub is due only then), so every row it copies is already rewritten; it only inserts into the
//! shadow, so the shadow has no dead tuple of any earlier version either. A purge that rewrites rows
//! while a run is copying ends the run and drops the shadow in the purge's own transaction
//! (`abort_copy`), because what was copied is stale; the next step starts again.
//!
//! **Crash between steps.** All state is in `scrub_runs` and in the shadow table, both written in
//! the same transactions. A step is atomic; a process that dies loses at most the batch it was
//! copying, and the next `scrub_step` (any process) goes on from the stored cursor. A crash after
//! the swap and before the drop leaves the run in phase `drop`: `scrub_pending` stays true and the
//! next step drops the old table. A crash during begin leaves nothing (one transaction).
//!
//! **What it guarantees compared with `VACUUM FULL`.** The same: after `Done` no file of the
//! tenant's partition (heap, TOAST, indexes) holds an erased tuple, because those relations were
//! dropped, and the same snapshot rule (`scrub` refuses while a session, prepared transaction,
//! slot or replica holds a snapshot older than the purge). Different: `VACUUM FULL` keeps each
//! row's transaction id, the copy does not, so a REPEATABLE READ transaction that had not touched
//! `node_text` before the swap and reads it after sees only rows older than its snapshot that the
//! copy inserted before it, that is none of the copied ones. Transactions that already read
//! `node_text` hold a lock that makes the swap wait, `pg_dump` among them. The old files are freed,
//! not zeroed, as after `VACUUM FULL`.

use std::time::{Duration, Instant};

use ko_kernel::TenantCtx;
use ko_store::StoreError;
use sqlx::{AssertSqlSafe, Connection, PgConnection, Row};
use uuid::Uuid;

use crate::error::{PgStoreError, is_lock_unavailable};
use crate::purge::{Holders, ScrubReport, holders, partition_name};
use crate::{PgStore, sql};

/// Rows copied by one transaction of the copy phase.
const BATCH_ROWS: i64 = 1_000;
/// Commits copied by one transaction of the catch-up phase.
const TAIL_COMMITS: i64 = 200;
/// The swap runs when at most this many commits are left to copy; it copies them under its locks.
const SWAP_TAIL_MAX: i64 = 300;
/// How long the swap waits for any one lock, in milliseconds.
const SWAP_LOCK_TIMEOUT_MS: u32 = 400;
/// How long the drop waits for a session that still holds the old table.
const DROP_LOCK_TIMEOUT_MS: u32 = 30_000;
/// Pause after the swap found a lock busy.
const SWAP_RETRY_PAUSE: Duration = Duration::from_millis(25);
/// Longest pause after one unit of copying (the copy works about half the time).
const COPY_PAUSE_MAX: Duration = Duration::from_millis(500);
/// `scrub` gives up after this many steps of a second each.
const SCRUB_MAX_STEPS: u32 = 7_200;

static SWAP_DETAIL: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Where the most recent swap spent its time (detach, tail copy, renames and attach), for measurements.
#[doc(hidden)]
pub fn last_swap_detail() -> String {
    SWAP_DETAIL.lock().map(|d| d.clone()).unwrap_or_default()
}

static LAST_SWAP_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How long the most recent swap of this process held its locks, from `BEGIN` to `COMMIT`, in
/// milliseconds (0 before any). For tests and measurements.
#[doc(hidden)]
pub fn last_swap_millis() -> u64 {
    LAST_SWAP_MS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Where a scrub run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrubPhase {
    /// Copying the live rows of the old partition into the shadow.
    Copy,
    /// Copying what was written since.
    CatchUp,
    /// The swap could not take its locks yet, or too much was written meanwhile.
    Swap,
}

/// What a step that did not finish tells the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrubProgress {
    pub phase: ScrubPhase,
    /// Rows copied into the shadow so far in this run.
    pub rows_copied: i64,
}

/// The outcome of [`PgStore::scrub_step`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrubStep {
    /// The time given ran out: call again (from any process).
    More(ScrubProgress),
    /// Done: the tenant's old files are gone and nothing is due. (`complete` is true.)
    Done(ScrubReport),
    /// An older snapshot may hold erased tuples: nothing was swapped (`complete` is false). The
    /// report says what holds it; call again when it is gone.
    Held(ScrubReport),
}

struct Run {
    phase: String,
    shadow: String,
    old_table: Option<String>,
    wm: i64,
    base_wm: i64,
    base_done: bool,
    cur_node: Uuid,
    cur_seq: i64,
    due_xid: Option<i64>,
    rows_copied: i64,
    bytes_before: i64,
}

impl Run {
    fn from_row(r: &sqlx::postgres::PgRow) -> Result<Run, sqlx::Error> {
        Ok(Run {
            phase: r.try_get("phase")?,
            shadow: r.try_get("shadow")?,
            old_table: r.try_get("old_table")?,
            wm: r.try_get("wm")?,
            base_wm: r.try_get("base_wm")?,
            base_done: r.try_get("base_done")?,
            cur_node: r.try_get("cur_node")?,
            cur_seq: r.try_get("cur_seq")?,
            due_xid: r.try_get("due_xid")?,
            rows_copied: r.try_get("rows_copied")?,
            bytes_before: r.try_get("bytes_before")?,
        })
    }
}

const RUN_COLUMNS: &str = "phase, shadow, old_table, wm, base_wm, base_done, cur_node, cur_seq, due_xid, rows_copied, bytes_before";

async fn load_run(
    conn: &mut PgConnection,
    tenant: Uuid,
    lock: bool,
) -> Result<Option<Run>, sqlx::Error> {
    let q = format!(
        "SELECT {RUN_COLUMNS} FROM scrub_runs WHERE tenant = $1{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    let row = sqlx::query(AssertSqlSafe(q))
        .bind(tenant)
        .fetch_optional(&mut *conn)
        .await?;
    row.as_ref().map(Run::from_row).transpose()
}

/// What one unit of work did.
enum Unit {
    /// Work was done (or the run changed): go round again.
    Progress,
    /// The run is gone or changed under us (a purge ended it): load it again.
    Gone,
    /// The swap found a lock busy: pause, then go round again.
    Busy,
    /// A snapshot older than the purge exists.
    Held(Holders),
    /// The swap happened.
    Swapped,
}

/// The shadow's name.
fn shadow_name(tenant: Uuid) -> String {
    format!("{}_next", partition_name(tenant))
}

/// `pg_try_advisory_xact_lock` key that serialises the begin of two runs of one tenant.
fn begin_key(tenant: Uuid) -> i64 {
    let n = tenant.as_u128();
    ((n >> 64) as i64) ^ (n as i64) ^ 0x6b6f_5f73_6372_7562
}

/// Called by `purge_rows` in its transaction, after it locked the tenant's branches and before it
/// rewrites rows: a run in phase `copy` holds a copy of text that is about to change, so the run is
/// deleted and its shadow dropped. A run in phase `drop` has finished its swap and only has the old
/// table to drop: it stays.
pub(crate) async fn abort_copy(tx: &mut PgConnection, tenant: Uuid) -> Result<(), StoreError> {
    let gone: Vec<String> = sqlx::query_scalar(
        "DELETE FROM scrub_runs WHERE tenant = $1 AND phase = 'copy' RETURNING shadow",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await
    .map_err(crate::error::be)?;
    for shadow in gone {
        sqlx::query(AssertSqlSafe(format!("DROP TABLE IF EXISTS {shadow}")))
            .execute(&mut *tx)
            .await
            .map_err(crate::error::be)?;
    }
    Ok(())
}

/// Locks the tenant's branch rows twice with the sequence value read between, and returns that
/// value: every commit of the tenant with a `seq` at or below it has finished (a branch made
/// between the two lockings is locked by the second), and every later commit draws a larger one.
async fn safe_watermark(tx: &mut PgConnection, tenant: Uuid) -> Result<i64, sqlx::Error> {
    const LOCK: &str = "SELECT name FROM branches WHERE tenant = $1 ORDER BY name FOR UPDATE";
    sqlx::query(LOCK).bind(tenant).fetch_all(&mut *tx).await?;
    let wm: i64 = sqlx::query_scalar("SELECT last_value FROM ko_seq")
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query(LOCK).bind(tenant).fetch_all(&mut *tx).await?;
    Ok(wm)
}

fn report(held: Holders, complete: bool, before: i64, after: i64) -> ScrubReport {
    ScrubReport {
        complete,
        bytes_before: before,
        bytes_after: after,
        sessions_holding_old_snapshots: held.sessions,
        prepared_transactions: held.prepared,
        replication_slots: held.slots,
        replicas: held.replicas,
    }
}

fn xid32(due: i64) -> String {
    (due as u64 % 4_294_967_296).to_string()
}

impl PgStore {
    /// Whether a scrub run (any phase) is stored for the tenant: a step has begun and not finished.
    pub async fn scrub_in_progress(&self, ctx: &TenantCtx) -> Result<bool, PgStoreError> {
        Ok(
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM scrub_runs WHERE tenant = $1)")
                .bind(ctx.tenant().as_uuid())
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// The scrub, to completion: [`PgStore::scrub_step`] in a loop. Returns `complete = false` when
    /// an older snapshot holds the old tuples (nothing is swapped then; run it again when they are
    /// gone), and an error when a step fails or the swap never gets its locks (the run is kept:
    /// call again). When no scrub is due (`scrub_pending` is false) it returns at once.
    pub async fn scrub(&self, ctx: &TenantCtx) -> Result<ScrubReport, PgStoreError> {
        for _ in 0..SCRUB_MAX_STEPS {
            match self.scrub_step(ctx, Duration::from_secs(1)).await? {
                ScrubStep::Done(r) | ScrubStep::Held(r) => return Ok(r),
                ScrubStep::More(_) => {}
            }
        }
        Err(PgStoreError::Store(StoreError::Backend(
            "the scrub did not finish; call it again".to_owned(),
        )))
    }

    /// Works on the scrub for about `budget` (at least one unit of work: one batch of rows, one
    /// chunk of commits, the swap or the drop; a zero budget does exactly one) and says where it
    /// stands. State is stored, so any process may call it again. Blocks readers and committers of
    /// the tenant only inside the swap, for milliseconds whatever the size of the tenant.
    pub async fn scrub_step(
        &self,
        ctx: &TenantCtx,
        budget: Duration,
    ) -> Result<ScrubStep, PgStoreError> {
        let tenant = ctx.tenant().as_uuid();
        let started = Instant::now();
        let t = partition_name(tenant);
        let mut busy_swaps = 0u32;
        loop {
            let due: Option<Option<i64>> =
                sqlx::query_scalar("SELECT scrub_xid FROM graphs WHERE tenant = $1")
                    .bind(tenant)
                    .fetch_optional(&self.pool)
                    .await?;
            let due = due.ok_or(PgStoreError::GraphNotFound)?;
            let mut conn = self.pool.acquire().await?;
            let run = load_run(&mut conn, tenant, false).await?;
            if let Some(run) = &run
                && run.phase == "drop"
            {
                let r = self.drop_old(&mut conn, tenant, &t, run).await?;
                return Ok(ScrubStep::Done(r));
            }
            let Some(due) = due else {
                // Nothing is due. (A run left by a purge that was undone is dropped with it.)
                let size = relation_size(&mut conn, &t).await?;
                return Ok(ScrubStep::Done(report(
                    Holders::default(),
                    true,
                    size,
                    size,
                )));
            };
            // A snapshot at or before the purge may keep the old tuples through any copy.
            let held = holders(&mut conn, &xid32(due)).await?;
            if held != Holders::default() {
                let size = relation_size(&mut conn, &t).await?;
                return Ok(ScrubStep::Held(report(held, false, size, size)));
            }
            let Some(run) = run else {
                drop(conn);
                self.begin(tenant, &t, due).await?;
                if started.elapsed() >= budget {
                    return Ok(ScrubStep::More(ScrubProgress {
                        phase: ScrubPhase::Copy,
                        rows_copied: 0,
                    }));
                }
                continue;
            };
            drop(conn);
            let phase = if !run.base_done {
                ScrubPhase::Copy
            } else {
                ScrubPhase::CatchUp
            };
            let unit_started = Instant::now();
            let unit = if !run.base_done {
                self.copy_batch(tenant, &t, &run).await?
            } else {
                self.catch_up_or_swap(tenant, &t, &run, &mut busy_swaps)
                    .await?
            };
            match unit {
                Unit::Swapped => {
                    if started.elapsed() >= budget {
                        return Ok(ScrubStep::More(ScrubProgress {
                            phase: ScrubPhase::Swap,
                            rows_copied: run.rows_copied,
                        }));
                    }
                    continue;
                }
                Unit::Gone => {}
                Unit::Progress => {
                    // The copy writes as fast as the disk lets it, and the write-ahead log of
                    // that (the indexes of the shadow are maintained row by row) makes
                    // checkpoints come every few seconds, which stalls the tenant's commits for
                    // a moment each: work about half the time (found in the 30,000-record run).
                    if !budget.is_zero() {
                        tokio::time::sleep(unit_started.elapsed().min(COPY_PAUSE_MAX)).await;
                    }
                }
                Unit::Busy => {
                    busy_swaps += 1;
                    if started.elapsed() >= budget {
                        return Ok(ScrubStep::More(ScrubProgress {
                            phase: ScrubPhase::Swap,
                            rows_copied: run.rows_copied,
                        }));
                    }
                    tokio::time::sleep(SWAP_RETRY_PAUSE).await;
                    continue;
                }
                Unit::Held(held) => {
                    let mut conn = self.pool.acquire().await?;
                    let size = relation_size(&mut conn, &t).await?;
                    return Ok(ScrubStep::Held(report(held, false, size, size)));
                }
            }
            if started.elapsed() >= budget {
                let rows_copied =
                    sqlx::query_scalar("SELECT rows_copied FROM scrub_runs WHERE tenant = $1")
                        .bind(tenant)
                        .fetch_optional(&self.pool)
                        .await?
                        .unwrap_or(run.rows_copied);
                return Ok(ScrubStep::More(ScrubProgress { phase, rows_copied }));
            }
        }
    }

    /// Creates the shadow and the run, in one transaction.
    async fn begin(&self, tenant: Uuid, t: &str, due: i64) -> Result<(), PgStoreError> {
        let shadow = shadow_name(tenant);
        let mut tx = self.pool.begin().await?;
        let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
            .bind(begin_key(tenant))
            .fetch_one(&mut *tx)
            .await?;
        if !got || load_run(&mut tx, tenant, false).await?.is_some() {
            // Another process is beginning, or began: its run is the one to work on.
            tx.rollback().await?;
            return Ok(());
        }
        // Left over from a run that no row describes (nothing creates one, but an operator may):
        // it could hold text, and its names are the ones this run takes.
        sqlx::query(AssertSqlSafe(format!("DROP TABLE IF EXISTS {shadow}")))
            .execute(&mut *tx)
            .await?;
        sqlx::query(AssertSqlSafe(format!("DROP TABLE IF EXISTS {t}_old")))
            .execute(&mut *tx)
            .await?;
        let storage: Vec<(String, String)> = sqlx::query_as(
            "SELECT attname::text, attstorage::text FROM pg_attribute \
             WHERE attrelid = $1::regclass AND attname IN ('props', 'tokens')",
        )
        .bind(t)
        .fetch_all(&mut *tx)
        .await?;
        let bytes_before: i64 = sqlx::query_scalar("SELECT pg_total_relation_size($1::regclass)")
            .bind(t)
            .fetch_one(&mut *tx)
            .await?;
        let mut steps = vec![
            format!("CREATE TABLE {shadow} (LIKE node_text INCLUDING DEFAULTS)"),
            format!(
                "ALTER TABLE {shadow} ALTER COLUMN props SET STATISTICS 0, ALTER COLUMN tokens SET STATISTICS 0"
            ),
        ];
        for (col, st) in storage {
            let word = match st.as_str() {
                "p" => "PLAIN",
                "e" => "EXTERNAL",
                "m" => "MAIN",
                _ => "EXTENDED",
            };
            // `col` is `props` or `tokens`, from the query above.
            steps.push(format!(
                "ALTER TABLE {shadow} ALTER COLUMN {col} SET STORAGE {word}"
            ));
        }
        steps.extend([
            format!(
                "ALTER TABLE {shadow} ADD CONSTRAINT {shadow}_tenant CHECK (tenant = '{}')",
                tenant.hyphenated()
            ),
            format!(
                "ALTER TABLE {shadow} ADD CONSTRAINT {shadow}_pkey PRIMARY KEY (tenant, node_id, seq)"
            ),
            format!("CREATE INDEX {shadow}_tokens ON {shadow} USING gin (tokens)"),
            format!(
                "CREATE INDEX {shadow}_props ON {shadow} USING gin (props jsonb_path_ops) WITH (fastupdate = off)"
            ),
            format!(
                "CREATE INDEX {shadow}_typed ON {shadow} USING gin (({}) jsonb_path_ops) WITH (fastupdate = off)",
                sql::TYPED_KEY
            ),
            // Before any `ANALYZE` can see it (spec 0160): statistics of this expression would copy text.
            format!("ALTER INDEX {shadow}_typed ALTER COLUMN 1 SET STATISTICS 0"),
        ]);
        for s in steps {
            sqlx::query(AssertSqlSafe(s)).execute(&mut *tx).await?;
        }
        // The brief lock on the tenant's commits comes last, after the slow statements.
        let wm = safe_watermark(&mut tx, tenant).await?;
        sqlx::query(
            "INSERT INTO scrub_runs (tenant, phase, shadow, base_wm, wm, cur_node, cur_seq, due_xid, bytes_before) \
             VALUES ($1, 'copy', $2, $3, $3, '00000000-0000-0000-0000-000000000000', -1, $4, $5)",
        )
        .bind(tenant)
        .bind(&shadow)
        .bind(wm)
        .bind(due)
        .bind(bytes_before)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Copies the next batch of the old partition, in key order, up to the run's base watermark.
    async fn copy_batch(&self, tenant: Uuid, t: &str, run: &Run) -> Result<Unit, PgStoreError> {
        let mut tx = self.pool.begin().await?;
        let Some(cur) = load_run(&mut tx, tenant, true).await? else {
            tx.rollback().await?;
            return Ok(Unit::Gone);
        };
        if cur.phase != "copy" || cur.shadow != run.shadow || cur.base_done {
            tx.rollback().await?;
            return Ok(Unit::Gone);
        }
        let shadow = &cur.shadow;
        let row = sqlx::query(AssertSqlSafe(format!(
            "WITH b AS (SELECT tenant, node_id, seq, props, tokens, ty FROM {t} \
               WHERE tenant = $1 AND (tenant, node_id, seq) > ($1, $2, $3) AND seq <= $4 \
               ORDER BY node_id, seq LIMIT $5), \
             ins AS (INSERT INTO {shadow} (tenant, node_id, seq, props, tokens, ty) \
               SELECT tenant, node_id, seq, props, tokens, ty FROM b RETURNING node_id, seq) \
             SELECT (SELECT count(*) FROM ins) AS n, \
                    (SELECT node_id FROM ins ORDER BY node_id DESC, seq DESC LIMIT 1) AS last_node, \
                    (SELECT seq FROM ins ORDER BY node_id DESC, seq DESC LIMIT 1) AS last_seq"
        )))
        .bind(tenant)
        .bind(cur.cur_node)
        .bind(cur.cur_seq)
        .bind(cur.base_wm)
        .bind(BATCH_ROWS)
        .fetch_one(&mut *tx)
        .await?;
        let n: i64 = row.try_get("n")?;
        let last_node: Option<Uuid> = row.try_get("last_node")?;
        let last_seq: Option<i64> = row.try_get("last_seq")?;
        match (last_node, last_seq) {
            (Some(node), Some(seq)) if n > 0 => {
                sqlx::query(
                    "UPDATE scrub_runs SET cur_node = $2, cur_seq = $3, rows_copied = rows_copied + $4 WHERE tenant = $1",
                )
                .bind(tenant)
                .bind(node)
                .bind(seq)
                .bind(n)
                .execute(&mut *tx)
                .await?;
            }
            _ => {
                sqlx::query("UPDATE scrub_runs SET base_done = true WHERE tenant = $1")
                    .bind(tenant)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        tx.commit().await?;
        Ok(Unit::Progress)
    }

    /// With few commits left, swaps; otherwise copies one chunk of what was written since.
    async fn catch_up_or_swap(
        &self,
        tenant: Uuid,
        t: &str,
        run: &Run,
        busy: &mut u32,
    ) -> Result<Unit, PgStoreError> {
        let left: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM (SELECT 1 FROM commits WHERE tenant = $1 AND seq > $2 LIMIT $3) s",
        )
        .bind(tenant)
        .bind(run.wm)
        .bind(SWAP_TAIL_MAX + 1)
        .fetch_one(&self.pool)
        .await?;
        if left <= SWAP_TAIL_MAX {
            return self.swap(tenant, t, run).await;
        }
        *busy = 0;
        // A fresh safe watermark: the lock on the tenant's commits lasts for its two queries.
        let mut tx = self.pool.begin().await?;
        let target = safe_watermark(&mut tx, tenant).await?;
        tx.commit().await?;
        let mut tx = self.pool.begin().await?;
        let Some(cur) = load_run(&mut tx, tenant, true).await? else {
            tx.rollback().await?;
            return Ok(Unit::Gone);
        };
        if cur.phase != "copy" || cur.shadow != run.shadow {
            tx.rollback().await?;
            return Ok(Unit::Gone);
        }
        let (copied, commits, last) = copy_tail(
            &mut tx,
            tenant,
            t,
            &cur.shadow,
            cur.wm,
            target,
            TAIL_COMMITS,
        )
        .await?;
        let new_wm = if commits < TAIL_COMMITS {
            target.max(cur.wm)
        } else {
            last.unwrap_or(cur.wm)
        };
        sqlx::query(
            "UPDATE scrub_runs SET wm = $2, rows_copied = rows_copied + $3 WHERE tenant = $1",
        )
        .bind(tenant)
        .bind(new_wm)
        .bind(copied)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Unit::Progress)
    }

    /// The swap. Everything between `BEGIN` and `COMMIT` is the time the tenant's reads and
    /// commits can wait; it is logged at info as `scrub swap` with the milliseconds.
    async fn swap(&self, tenant: Uuid, t: &str, run: &Run) -> Result<Unit, PgStoreError> {
        let at = Instant::now();
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT set_config('synchronous_commit', 'on', true)")
            .execute(&mut *tx)
            .await?;
        sqlx::query(AssertSqlSafe(format!(
            "SET LOCAL lock_timeout = '{SWAP_LOCK_TIMEOUT_MS}ms'"
        )))
        .execute(&mut *tx)
        .await?;
        match self.swap_in(&mut tx, tenant, t, run).await {
            Ok(Some(unit)) => {
                tx.rollback().await?;
                Ok(unit)
            }
            Ok(None) => {
                tx.commit().await?;
                let swap_ms = at.elapsed().as_millis() as u64;
                LAST_SWAP_MS.store(swap_ms, std::sync::atomic::Ordering::Relaxed);
                tracing::info!(
                    tenant = %tenant,
                    swap_ms,
                    rows_copied = run.rows_copied,
                    "scrub swap"
                );
                Ok(Unit::Swapped)
            }
            Err(PgStoreError::Database(e)) if is_lock_unavailable(&e) => {
                let _ = tx.rollback().await;
                Ok(Unit::Busy)
            }
            Err(e) => {
                let _ = tx.rollback().await;
                Err(e)
            }
        }
    }

    /// `Ok(None)`: swapped, commit. `Ok(Some(unit))`: nothing done, roll back and report `unit`.
    async fn swap_in(
        &self,
        tx: &mut PgConnection,
        tenant: Uuid,
        t: &str,
        run: &Run,
    ) -> Result<Option<Unit>, PgStoreError> {
        let t0 = Instant::now();
        // Branches first, then the run row: the order a purge takes them in.
        sqlx::query("SELECT name FROM branches WHERE tenant = $1 ORDER BY name FOR UPDATE")
            .bind(tenant)
            .fetch_all(&mut *tx)
            .await?;
        let Some(cur) = load_run(&mut *tx, tenant, true).await? else {
            return Ok(Some(Unit::Gone));
        };
        if cur.phase != "copy" || cur.shadow != run.shadow || !cur.base_done {
            return Ok(Some(Unit::Gone));
        }
        let due: Option<i64> = sqlx::query_scalar("SELECT scrub_xid FROM graphs WHERE tenant = $1")
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await?;
        if let Some(due) = due {
            let held = holders(&mut *tx, &xid32(due)).await?;
            if held != Holders::default() {
                return Ok(Some(Unit::Held(held)));
            }
        }
        // The partition and its parent, exclusively: no read or write of the tenant's text runs,
        // and every writer that was in flight has finished.
        sqlx::query(AssertSqlSafe(format!(
            "ALTER TABLE node_text DETACH PARTITION {t}"
        )))
        .execute(&mut *tx)
        .await?;
        let t1 = Instant::now();
        let left: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM (SELECT 1 FROM commits WHERE tenant = $1 AND seq > $2 LIMIT $3) s",
        )
        .bind(tenant)
        .bind(cur.wm)
        .bind(SWAP_TAIL_MAX + 1)
        .fetch_one(&mut *tx)
        .await?;
        if left > SWAP_TAIL_MAX {
            // Writers outran the copy: back to catching up (the rollback attaches it again).
            return Ok(Some(Unit::Progress));
        }
        let (copied, _, _) = copy_tail(
            &mut *tx,
            tenant,
            t,
            &cur.shadow,
            cur.wm,
            i64::MAX,
            SWAP_TAIL_MAX + 1,
        )
        .await?;
        let t2 = Instant::now();
        let old = format!("{t}_old");
        let indexes: Vec<String> = sqlx::query_scalar(
            "SELECT k.relname::text FROM pg_index i JOIN pg_class k ON k.oid = i.indexrelid \
             WHERE i.indrelid = $1::regclass",
        )
        .bind(t)
        .fetch_all(&mut *tx)
        .await?;
        let mut steps = vec![format!("ALTER TABLE {t} RENAME TO {old}")];
        for ix in &indexes {
            steps.push(format!("ALTER INDEX {ix} RENAME TO {ix}_old"));
        }
        steps.push(format!("ALTER TABLE {} RENAME TO {t}", cur.shadow));
        for suffix in ["pkey", "tokens", "props", "typed"] {
            steps.push(format!(
                "ALTER INDEX {}_{suffix} RENAME TO {t}_{suffix}",
                cur.shadow
            ));
        }
        steps.push(format!(
            "ALTER TABLE node_text ATTACH PARTITION {t} FOR VALUES IN ('{}')",
            tenant.hyphenated()
        ));
        for s in steps {
            sqlx::query(AssertSqlSafe(s)).execute(&mut *tx).await?;
        }
        sqlx::query(
            "UPDATE scrub_runs SET phase = 'drop', old_table = $2, rows_copied = rows_copied + $3 WHERE tenant = $1",
        )
        .bind(tenant)
        .bind(&old)
        .bind(copied)
        .execute(&mut *tx)
        .await?;
        if let Ok(mut d) = SWAP_DETAIL.lock() {
            *d = format!(
                "branch_locks_and_detach_ms={} tail_rows={copied} tail_ms={} renames_attach_ms={}",
                (t1 - t0).as_millis(),
                (t2 - t1).as_millis(),
                t2.elapsed().as_millis()
            );
        }
        Ok(None)
    }

    /// Drops the detached old table and clears the due mark, in one transaction.
    async fn drop_old(
        &self,
        conn: &mut PgConnection,
        tenant: Uuid,
        t: &str,
        run: &Run,
    ) -> Result<ScrubReport, PgStoreError> {
        let old = run.old_table.clone().unwrap_or_else(|| format!("{t}_old"));
        let mut tx = conn.begin().await?;
        sqlx::query("SELECT set_config('synchronous_commit', 'on', true)")
            .execute(&mut *tx)
            .await?;
        sqlx::query(AssertSqlSafe(format!(
            "SET LOCAL lock_timeout = '{DROP_LOCK_TIMEOUT_MS}ms'"
        )))
        .execute(&mut *tx)
        .await?;
        if load_run(&mut tx, tenant, true).await?.is_none() {
            // Another process finished it.
            tx.rollback().await?;
        } else {
            sqlx::query(AssertSqlSafe(format!("DROP TABLE IF EXISTS {old}")))
                .execute(&mut *tx)
                .await?;
            if let Some(due) = run.due_xid {
                // Only the mark this scrub served: a purge that committed meanwhile keeps its own.
                sqlx::query(
                    "UPDATE graphs SET scrub_xid = NULL WHERE tenant = $1 AND scrub_xid = $2",
                )
                .bind(tenant)
                .bind(due)
                .execute(&mut *tx)
                .await?;
            }
            sqlx::query("DELETE FROM scrub_runs WHERE tenant = $1")
                .bind(tenant)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
        let after = relation_size(conn, t).await?;
        Ok(report(Holders::default(), true, run.bytes_before, after))
    }
}

async fn relation_size(conn: &mut PgConnection, rel: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_total_relation_size($1::regclass)")
        .bind(rel)
        .fetch_one(&mut *conn)
        .await
}

/// Copies the text rows of the commits with `from < seq <= to` (at most `limit` commits, by seq)
/// from `t` into `shadow`: the ids come from `commits.changed_nodes`, so the cost follows the
/// commits, not the partition. Returns (rows copied, commits looked at, last commit seq).
async fn copy_tail(
    tx: &mut PgConnection,
    tenant: Uuid,
    t: &str,
    shadow: &str,
    from: i64,
    to: i64,
    limit: i64,
) -> Result<(i64, i64, Option<i64>), sqlx::Error> {
    // One primary-key probe per (node, commit) pair: the `LIMIT 1` keeps the planner from turning
    // the join into a scan of the whole partition, which is what it does once its statistics say the
    // lists are long (found by the 30,000-record measurement: the swap took 70 s).
    let row = sqlx::query(AssertSqlSafe(format!(
        "WITH cs AS (SELECT seq, changed_nodes FROM commits \
                      WHERE tenant = $1 AND seq > $2 AND seq <= $3 ORDER BY seq LIMIT $4), \
         pairs AS (SELECT DISTINCT unnest(changed_nodes) AS id, seq FROM cs), \
         ins AS (INSERT INTO {shadow} (tenant, node_id, seq, props, tokens, ty) \
                 SELECT x.tenant, x.node_id, x.seq, x.props, x.tokens, x.ty FROM pairs p \
                 CROSS JOIN LATERAL (SELECT tenant, node_id, seq, props, tokens, ty FROM {t} \
                                     WHERE tenant = $1 AND node_id = p.id AND seq = p.seq LIMIT 1) x \
                 ON CONFLICT DO NOTHING RETURNING 1) \
         SELECT (SELECT count(*) FROM ins) AS n, (SELECT count(*) FROM cs) AS commits, \
                (SELECT max(seq) FROM cs) AS last"
    )))
    .bind(tenant)
    .bind(from)
    .bind(to)
    .bind(limit)
    .fetch_one(&mut *tx)
    .await?;
    Ok((
        row.try_get("n")?,
        row.try_get("commits")?,
        row.try_get("last")?,
    ))
}
