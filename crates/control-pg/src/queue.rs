//! `PgQueue`: a durable job queue in one Postgres table (ADR 0011).
//!
//! Delivery is **at least once**: a job is leased for a visibility timeout; if the worker
//! neither reports `done` nor `failed` in time (it crashed, or is just slow), the job becomes
//! available again and may run twice. Handlers must be idempotent. An expired lease counts
//! as a failed attempt, so a job that keeps killing its workers is dead-lettered after
//! [`MAX_ATTEMPTS`] like any other.
//!
//! Order is FIFO by position: a new job goes to the back, and so does a failed job that is
//! retried; a job whose lease expired keeps its place. Leasing uses
//! `FOR UPDATE SKIP LOCKED`, so concurrent workers never receive the same job. Time is the
//! database's clock, so servers with skewed clocks agree on when a lease ends.
//!
//! Leases are short ([`DEFAULT_LEASE`], 30 s) and kept alive by the holder: a runner that is
//! still working on a job calls [`JsonJobQueue::heartbeat`] every [`JsonJobQueue::heartbeat_every`]
//! (a third of the lease), so a job whose process died is offered again within one lease,
//! and a long job is never offered while its runner is alive (spec 0111). A runner that is
//! dropped gives the job back at once with [`JsonJobQueue::abandon`].
//!
//! **A pack refresh runs beside the tenant's lane** (spec 0180, ADR 0019), so two more leases
//! exist beside the first-in-first-out ones: [`JsonJobQueue::next_refresh_for_at`] leases a due
//! refresh whatever the lane is doing, and [`JsonJobQueue::next_lane_for_at`] leases the lane's
//! jobs and never a refresh. Between them, across every process that shares the table:
//!
//! - at most one refresh (`pack_refresh` or `pack_refresh_retry`) of a tenant is leased and
//!   alive (its lease has not expired) at a time;
//! - a refresh and an erasure job (`Settle`, `PurgeErased`) of a tenant are never leased and
//!   alive together, either way round, and a refresh is not leased while an erasure job of its
//!   tenant waits ahead of it;
//! - an erasure job waiting for a refresh holds back the tenant's later jobs (the lane keeps its
//!   order), not other tenants'.
//!
//! These checks read the table, so two leases must not run side by side: each takes one
//! transaction-scoped advisory lock ([`LEASE_LOCK`]) first, held until its statement commits.
//! The older `next`, `next_for` and `next_for_at` keep their order and apply none of the rules
//! (they are what a process that does not know the rules uses; two such processes are not
//! protected from each other).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_kernel::TenantId;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use tokio::task::JoinHandle;

use crate::PgError;

/// Failures after which a job is dead-lettered (same as `ko_worker::MAX_ATTEMPTS`).
pub const MAX_ATTEMPTS: u32 = 3;

/// How long a leased job stays invisible to other workers unless configured otherwise.
///
/// 30 s (spec 0111; it was 300 s): a runner refreshes the lease every third of it (10 s) while
/// the job runs, so the lease is only ever reached when the process died or stalled, and then
/// the job is back within 30 s instead of 5 minutes. Three missed beats in a row are needed to
/// lose a live runner's job.
pub const DEFAULT_LEASE: Duration = Duration::from_secs(30);

/// How many of a tenant's oldest queued jobs [`JsonJobQueue::take_waiting`] looks at.
pub const TAKE_SCAN: i64 = 1000;

/// The `kind` words of the jobs the lease takes ahead of older jobs of their tenant once their
/// `not_before` has come (spec 0168): the pack refresh and its back-off successor. Must agree
/// with `ko_worker::Job::kind`; a test in `ko-api` pins it.
pub const PROMOTED_KINDS: &[&str] = &["pack_refresh", "pack_refresh_retry"];

/// The payload keys (the variant names of the externally tagged job JSON) of the erasure jobs a
/// promoted job never passes (spec 0168): `Settle` and `PurgeErased`. These jobs are queued
/// without a `kind`, so they are found by payload. Must agree with `ko_worker::Job`; a test in
/// `ko-api` pins it.
pub const ERASURE_PAYLOAD_KEYS: &[&str] = &["Settle", "PurgeErased"];

/// The key of the advisory lock that [`JsonJobQueue::next_lane_for_at`] and
/// [`JsonJobQueue::next_refresh_for_at`] take (in their own transaction) before they read the
/// table, so that the refresh rules hold when processes lease at the same moment. A lease is one
/// short statement, so the lock is held for about a millisecond.
pub const LEASE_LOCK: i64 = 0x6b6f_6a6f_6273_0180;

/// A job with its queue id, owning tenant and the number of failed attempts so far.
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedValue {
    pub id: u64,
    pub tenant: TenantId,
    pub job: Value,
    pub attempts: u32,
}

/// The queue contract, mirroring `ko_worker::JobQueue` with jobs as JSON and errors surfaced.
/// (`ko-worker` is a higher layer, so the trait cannot be named here; the adapter that
/// implements `JobQueue` over this one lives in `ko-worker`.)
#[async_trait]
pub trait JsonJobQueue: Send + Sync {
    async fn enqueue(&self, tenant: TenantId, job: Value) -> Result<u64, PgError>;
    /// Queues a job that no process may lease before `not_before` (spec 0164). `kind` is the
    /// job's kind word, recorded so that [`JsonJobQueue::enqueue_once`] can find it. The default
    /// ignores both and queues the job as `enqueue` does (a queue that cannot hold a job back
    /// runs it early, which is correct, only early); `PgQueue` stores them.
    async fn enqueue_at(
        &self,
        tenant: TenantId,
        kind: &str,
        job: Value,
        not_before: Option<DateTime<Utc>>,
    ) -> Result<u64, PgError> {
        let _ = (kind, not_before);
        self.enqueue(tenant, job).await
    }
    /// [`JsonJobQueue::enqueue_at`] unless a job of this `tenant` and `kind` is already waiting
    /// (queued, not leased): then nothing is added or changed, and that job's id is returned
    /// with `false`. The look and the insert are one step across processes. A leased job does
    /// not count. The default always queues (`true`), costing a repeated job, never a lost one.
    async fn enqueue_once(
        &self,
        tenant: TenantId,
        kind: &str,
        job: Value,
        not_before: Option<DateTime<Utc>>,
    ) -> Result<(u64, bool), PgError> {
        Ok((self.enqueue_at(tenant, kind, job, not_before).await?, true))
    }
    /// Leases the oldest available job, if any.
    async fn next(&self) -> Result<Option<QueuedValue>, PgError>;
    async fn done(&self, id: u64) -> Result<(), PgError>;
    /// Requeues at the back, or dead-letters after the third failure.
    async fn failed(&self, id: u64, error: String) -> Result<(), PgError>;
    async fn dead(&self) -> Result<Vec<(QueuedValue, String)>, PgError>;
    /// Jobs waiting to be leased (a job under a live lease is not counted).
    async fn pending(&self) -> Result<usize, PgError>;
    /// Jobs waiting or leased, live lease or not (not dead), oldest first. The default lists
    /// none, for a queue that cannot; `PgQueue` lists them (spec 0070).
    async fn unfinished(&self) -> Result<Vec<QueuedValue>, PgError> {
        Ok(Vec::new())
    }
    /// Whether `tenant` has a job waiting or leased, live lease or not (spec 0136). The
    /// default looks through [`JsonJobQueue::unfinished`]; `PgQueue` asks the database.
    async fn has_unfinished(&self, tenant: TenantId) -> Result<bool, PgError> {
        Ok(self.unfinished().await?.iter().any(|j| j.tenant == tenant))
    }
    /// Like [`JsonJobQueue::next`], but only a job of one of `tenants` is leased (spec 0075):
    /// a process that cannot serve a tenant's graph must not take, or count an attempt on,
    /// that tenant's jobs. The default ignores the filter (a queue used by one process only);
    /// `PgQueue` filters.
    async fn next_for(&self, tenants: &[TenantId]) -> Result<Option<QueuedValue>, PgError> {
        let _ = tenants;
        self.next().await
    }
    /// [`JsonJobQueue::next_for`] at the caller's clock (spec 0164): a queued job whose
    /// `not_before` is after `now` is not leased and does not hold up the jobs behind it.
    /// `next` and `next_for` judge by the database's clock. The default is `next_for`.
    async fn next_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Result<Option<QueuedValue>, PgError> {
        let _ = now;
        self.next_for(tenants).await
    }
    /// Leases the oldest queued job of one of `tenants` for the tenant's lane (spec 0180): the
    /// order of [`JsonJobQueue::next_for_at`] without its promotion of refreshes, never a pack
    /// refresh, and an erasure job only while no refresh of its tenant is leased and alive (the
    /// tenant's jobs queued behind a waiting erasure job wait with it). The default is
    /// `next_for_at`, for a queue that has no such rules.
    async fn next_lane_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Result<Option<QueuedValue>, PgError> {
        self.next_for_at(tenants, now).await
    }
    /// Leases the oldest due pack refresh of one of `tenants`, if its tenant has no refresh and
    /// no erasure job leased and alive and no erasure job waiting ahead of it (spec 0180). The
    /// tenant's lane may be busy. The default leases nothing.
    async fn next_refresh_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Result<Option<QueuedValue>, PgError> {
        let _ = (tenants, now);
        Ok(None)
    }
    /// [`JsonJobQueue::has_unfinished`] without the queued jobs held back until after `now`
    /// (spec 0164). The default is `has_unfinished`.
    async fn has_unfinished_due(
        &self,
        tenant: TenantId,
        now: DateTime<Utc>,
    ) -> Result<bool, PgError> {
        let _ = now;
        self.has_unfinished(tenant).await
    }
    /// Jobs waiting to be leased (queued, or with an expired lease) whose tenant is not in
    /// `tenants`: the ones the caller leaves to another process. The default lists none.
    async fn waiting_outside(&self, tenants: &[TenantId]) -> Result<Vec<QueuedValue>, PgError> {
        let _ = tenants;
        Ok(Vec::new())
    }
    /// Leases up to `max` further queued jobs of `tenant` for which `pick` is true, oldest
    /// first (spec 0111). `pick` is called at most once per candidate, in queue order, and
    /// does not await. A job another process holds is never returned; a job with an expired
    /// lease is not a candidate (taking it would count a failed attempt, and a job that has
    /// failed is never run in a group). Default: none.
    async fn take_waiting(
        &self,
        tenant: TenantId,
        max: usize,
        pick: &(dyn for<'v> Fn(&'v Value) -> bool + Send + Sync),
    ) -> Result<Vec<QueuedValue>, PgError> {
        let _ = (tenant, max, pick);
        Ok(Vec::new())
    }
    /// The holder of job `id` went away without `done` or `failed`: make the job leasable at
    /// once, attempts unchanged, in the place it had. Synchronous, so a `Drop` can call it;
    /// the update may therefore run a moment later (see `PgQueue`'s implementation). A job that is
    /// not leased is left alone. Default: nothing (leases expire on their own).
    fn abandon(&self, id: u64) {
        let _ = id;
    }
    /// The holder of job `id` is still working on it: lease it for a full lease again.
    /// Default: nothing.
    async fn heartbeat(&self, id: u64) -> Result<(), PgError> {
        let _ = id;
        Ok(())
    }
    /// How often a holder should call [`JsonJobQueue::heartbeat`], when leases expire.
    /// Default: never (the queue's leases do not expire).
    fn heartbeat_every(&self) -> Option<Duration> {
        None
    }
}

/// Postgres-backed queue. Cheap to clone (it shares the pool).
#[derive(Debug, Clone)]
pub struct PgQueue {
    pool: PgPool,
    lease: Duration,
    /// Updates `abandon` has started and not finished (see [`PgQueue::flush`]).
    abandons: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

fn row_job(row: &PgRow) -> Result<QueuedValue, PgError> {
    let id: i64 = row.try_get("id")?;
    let attempts: i32 = row.try_get("attempts")?;
    Ok(QueuedValue {
        id: u64::try_from(id).map_err(|_| PgError::Corrupt(format!("negative job id {id}")))?,
        tenant: TenantId::from_uuid(row.try_get("tenant_id")?),
        job: row.try_get("payload")?,
        attempts: u32::try_from(attempts).unwrap_or(0),
    })
}

fn db_id(id: u64) -> i64 {
    // An id beyond i64 cannot exist; i64::MAX matches nothing.
    i64::try_from(id).unwrap_or(i64::MAX)
}

impl PgQueue {
    /// A queue with the [`DEFAULT_LEASE`] visibility timeout.
    pub fn new(pool: PgPool) -> Self {
        Self::with_lease(pool, DEFAULT_LEASE)
    }

    /// A queue whose leases last `lease` before the job is offered to another worker. Must
    /// exceed the longest time a handler runs, or slow jobs run twice.
    pub fn with_lease(pool: PgPool, lease: Duration) -> Self {
        Self {
            pool,
            lease,
            abandons: Arc::default(),
        }
    }

    /// Waits for the updates of every `abandon` called so far. A server calls it when it
    /// shuts down (so given-back jobs are released, not left to expire); tests call it
    /// instead of waiting for the clock.
    pub async fn flush(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut pending = self.abandons.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *pending)
        };
        for handle in handles {
            let _ = handle.await;
        }
    }

    /// Leases the oldest available job, of one of `only` when given.
    ///
    /// A queued job with a `not_before` after `at` (the database's clock when `None`) is passed
    /// over, not waited for (spec 0164).
    async fn lease(
        &self,
        only: Option<Vec<uuid::Uuid>>,
        at: Option<DateTime<Utc>>,
    ) -> Result<Option<QueuedValue>, PgError> {
        loop {
            // One statement: pick the oldest available job (queued, or leased with an expired
            // lease), skipping rows other workers hold locked, and lease it. Taking over an
            // expired lease counts as a failed attempt; at the limit the job is dead-lettered
            // instead and the loop looks at the next one.
            let row = sqlx::query(
                "WITH first AS (
                     SELECT id, tenant_id, position FROM jobs
                     WHERE (state = 'queued' OR (state = 'leased' AND lease_expires_at <= now()))
                       AND ($3::uuid[] IS NULL OR tenant_id = ANY($3))
                       AND (not_before IS NULL OR not_before <= COALESCE($4::timestamptz, now()))
                     ORDER BY position
                     FOR UPDATE SKIP LOCKED
                     LIMIT 1
                 ),
                 due AS (
                     -- Spec 0168: a pack refresh of the same tenant whose time has come goes
                     -- first, unless an erasure job was queued before it (from `first` on).
                     SELECT r.id FROM jobs r JOIN first f ON r.tenant_id = f.tenant_id
                     WHERE r.state = 'queued'
                       AND r.kind = ANY($5::text[])
                       AND r.not_before <= COALESCE($4::timestamptz, now())
                       AND r.position > f.position
                       AND NOT EXISTS (
                           SELECT 1 FROM jobs e
                           WHERE e.tenant_id = f.tenant_id
                             AND (e.state = 'queued' OR (e.state = 'leased' AND e.lease_expires_at <= now()))
                             AND e.position >= f.position AND e.position < r.position
                             AND e.payload ?| $6::text[])
                     ORDER BY r.position
                     FOR UPDATE OF r SKIP LOCKED
                     LIMIT 1
                 ),
                 picked AS (
                     SELECT id FROM due
                     UNION ALL
                     SELECT id FROM first WHERE NOT EXISTS (SELECT 1 FROM due)
                     LIMIT 1
                 )
                 UPDATE jobs j SET
                     attempts = CASE WHEN j.state = 'leased' THEN j.attempts + 1 ELSE j.attempts END,
                     last_error = CASE WHEN j.state = 'leased' THEN 'lease expired' ELSE j.last_error END,
                     state = CASE WHEN j.state = 'leased' AND j.attempts + 1 >= $2 THEN 'dead' ELSE 'leased' END,
                     lease_expires_at = CASE
                         WHEN j.state = 'leased' AND j.attempts + 1 >= $2 THEN NULL
                         ELSE now() + ($1::float8 * interval '1 second') END
                 FROM picked
                 WHERE j.id = picked.id
                 RETURNING j.id, j.tenant_id, j.payload, j.attempts, j.state",
            )
            .bind(self.lease.as_secs_f64())
            .bind(MAX_ATTEMPTS as i32)
            .bind(&only)
            .bind(at)
            .bind(PROMOTED_KINDS)
            .bind(ERASURE_PAYLOAD_KEYS)
            .fetch_optional(&self.pool)
            .await?;
            let Some(row) = row else { return Ok(None) };
            if row.try_get::<String, _>("state")? == "dead" {
                continue;
            }
            return Ok(Some(row_job(&row)?));
        }
    }

    /// Leases one job picked by `picked` (a CTE body that yields `id`), under [`LEASE_LOCK`].
    /// The binds are those of [`PgQueue::lease`]: `$1` the lease in seconds, `$2` the attempt
    /// limit, `$3` the tenants, `$4` the caller's clock (the database's when null), `$5` the
    /// kind words of refreshes and `$6` the payload keys of erasure jobs.
    async fn lease_ruled(
        &self,
        picked: &str,
        tenants: &[TenantId],
        at: DateTime<Utc>,
    ) -> Result<Option<QueuedValue>, PgError> {
        if tenants.is_empty() {
            return Ok(None);
        }
        let only: Vec<uuid::Uuid> = tenants.iter().map(|t| t.as_uuid()).collect();
        // Built from constants only (the two callers' literals); nothing a caller sends is in it.
        let sql = format!(
            "WITH picked AS ({picked})
             UPDATE jobs j SET
                 attempts = CASE WHEN j.state = 'leased' THEN j.attempts + 1 ELSE j.attempts END,
                 last_error = CASE WHEN j.state = 'leased' THEN 'lease expired' ELSE j.last_error END,
                 state = CASE WHEN j.state = 'leased' AND j.attempts + 1 >= $2 THEN 'dead' ELSE 'leased' END,
                 lease_expires_at = CASE
                     WHEN j.state = 'leased' AND j.attempts + 1 >= $2 THEN NULL
                     ELSE now() + ($1::float8 * interval '1 second') END
             FROM picked
             WHERE j.id = picked.id
             RETURNING j.id, j.tenant_id, j.payload, j.attempts, j.state"
        );
        loop {
            let mut tx = self.pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(LEASE_LOCK)
                .execute(&mut *tx)
                .await?;
            let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(self.lease.as_secs_f64())
                .bind(MAX_ATTEMPTS as i32)
                .bind(&only)
                .bind(at)
                .bind(PROMOTED_KINDS)
                .bind(ERASURE_PAYLOAD_KEYS)
                .fetch_optional(&mut *tx)
                .await?;
            tx.commit().await?;
            let Some(row) = row else { return Ok(None) };
            if row.try_get::<String, _>("state")? == "dead" {
                continue;
            }
            return Ok(Some(row_job(&row)?));
        }
    }

    /// Jobs of one tenant waiting to be leased.
    pub async fn pending_for(&self, tenant: TenantId) -> Result<usize, PgError> {
        let row = sqlx::query(
            "SELECT count(*) AS n FROM jobs
             WHERE tenant_id = $1
               AND (state = 'queued' OR (state = 'leased' AND lease_expires_at <= now()))",
        )
        .bind(tenant.as_uuid())
        .fetch_one(&self.pool)
        .await?;
        Ok(usize::try_from(row.try_get::<i64, _>("n")?).unwrap_or(0))
    }

    /// Dead-lettered jobs of one tenant, oldest first, with the last error.
    pub async fn dead_for(&self, tenant: TenantId) -> Result<Vec<(QueuedValue, String)>, PgError> {
        let rows = sqlx::query(
            "SELECT id, tenant_id, payload, attempts, last_error FROM jobs
             WHERE state = 'dead' AND tenant_id = $1 ORDER BY id",
        )
        .bind(tenant.as_uuid())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(dead_row).collect()
    }
}

fn dead_row(row: &PgRow) -> Result<(QueuedValue, String), PgError> {
    let error: Option<String> = row.try_get("last_error")?;
    Ok((row_job(row)?, error.unwrap_or_default()))
}

#[async_trait]
impl JsonJobQueue for PgQueue {
    async fn enqueue(&self, tenant: TenantId, job: Value) -> Result<u64, PgError> {
        let row = sqlx::query("INSERT INTO jobs (tenant_id, payload) VALUES ($1, $2) RETURNING id")
            .bind(tenant.as_uuid())
            .bind(job)
            .fetch_one(&self.pool)
            .await?;
        let id: i64 = row.try_get("id")?;
        u64::try_from(id).map_err(|_| PgError::Corrupt(format!("negative job id {id}")))
    }

    async fn enqueue_at(
        &self,
        tenant: TenantId,
        kind: &str,
        job: Value,
        not_before: Option<DateTime<Utc>>,
    ) -> Result<u64, PgError> {
        let row = sqlx::query(
            "INSERT INTO jobs (tenant_id, payload, kind, not_before)
             VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(tenant.as_uuid())
        .bind(job)
        .bind(kind)
        .bind(not_before)
        .fetch_one(&self.pool)
        .await?;
        let id: i64 = row.try_get("id")?;
        u64::try_from(id).map_err(|_| PgError::Corrupt(format!("negative job id {id}")))
    }

    /// One transaction under an advisory lock on (tenant, kind): two processes that save for the
    /// same tenant at once cannot both find nothing waiting and both insert. Only `queued` rows
    /// are looked at: a job being worked is not waiting, so what arrives meanwhile gets its own.
    async fn enqueue_once(
        &self,
        tenant: TenantId,
        kind: &str,
        job: Value,
        not_before: Option<DateTime<Utc>>,
    ) -> Result<(u64, bool), PgError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text || ':' || $2, 0))")
            .bind(tenant.as_uuid().to_string())
            .bind(kind)
            .execute(&mut *tx)
            .await?;
        let waiting = sqlx::query(
            "SELECT id FROM jobs WHERE tenant_id = $1 AND kind = $2 AND state = 'queued'
             ORDER BY id LIMIT 1",
        )
        .bind(tenant.as_uuid())
        .bind(kind)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(row) = waiting {
            let id: i64 = row.try_get("id")?;
            tx.commit().await?;
            let id =
                u64::try_from(id).map_err(|_| PgError::Corrupt(format!("negative job id {id}")))?;
            return Ok((id, false));
        }
        let row = sqlx::query(
            "INSERT INTO jobs (tenant_id, payload, kind, not_before)
             VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(tenant.as_uuid())
        .bind(job)
        .bind(kind)
        .bind(not_before)
        .fetch_one(&mut *tx)
        .await?;
        let id: i64 = row.try_get("id")?;
        tx.commit().await?;
        let id =
            u64::try_from(id).map_err(|_| PgError::Corrupt(format!("negative job id {id}")))?;
        Ok((id, true))
    }

    async fn next(&self) -> Result<Option<QueuedValue>, PgError> {
        self.lease(None, None).await
    }

    async fn next_for(&self, tenants: &[TenantId]) -> Result<Option<QueuedValue>, PgError> {
        if tenants.is_empty() {
            return Ok(None);
        }
        self.lease(Some(tenants.iter().map(|t| t.as_uuid()).collect()), None)
            .await
    }

    async fn next_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Result<Option<QueuedValue>, PgError> {
        if tenants.is_empty() {
            return Ok(None);
        }
        self.lease(
            Some(tenants.iter().map(|t| t.as_uuid()).collect()),
            Some(now),
        )
        .await
    }

    /// The oldest job that is not a refresh, of the tenants given, passing over an erasure job
    /// while a refresh of its tenant is leased and alive, and over the tenant's jobs behind it.
    async fn next_lane_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Result<Option<QueuedValue>, PgError> {
        // A refresh of the tenant that is leased and alive (`$5`: the refresh kind words).
        const REFRESH_RUNNING: &str = "EXISTS (SELECT 1 FROM jobs l
             WHERE l.tenant_id = c.tenant_id AND l.state = 'leased' AND l.lease_expires_at > now()
               AND l.kind = ANY($5::text[]))";
        let picked = format!(
            "SELECT c.id FROM jobs c
             WHERE (c.state = 'queued' OR (c.state = 'leased' AND c.lease_expires_at <= now()))
               AND c.tenant_id = ANY($3)
               AND (c.not_before IS NULL OR c.not_before <= COALESCE($4::timestamptz, now()))
               AND NOT COALESCE(c.kind = ANY($5::text[]), false)
               AND NOT (c.payload ?| $6::text[] AND {REFRESH_RUNNING})
               AND NOT ({REFRESH_RUNNING} AND EXISTS (
                   SELECT 1 FROM jobs e
                   WHERE e.tenant_id = c.tenant_id AND e.position < c.position
                     AND (e.state = 'queued' OR (e.state = 'leased' AND e.lease_expires_at <= now()))
                     AND e.payload ?| $6::text[]))
             ORDER BY c.position
             FOR UPDATE OF c SKIP LOCKED
             LIMIT 1"
        );
        self.lease_ruled(&picked, tenants, now).await
    }

    /// The oldest due refresh of the tenants given whose tenant has no refresh and no erasure
    /// job leased and alive, and no erasure job waiting ahead of it.
    async fn next_refresh_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Result<Option<QueuedValue>, PgError> {
        let picked = "SELECT r.id FROM jobs r
             WHERE (r.state = 'queued' OR (r.state = 'leased' AND r.lease_expires_at <= now()))
               AND r.kind = ANY($5::text[])
               AND r.tenant_id = ANY($3)
               AND r.not_before <= COALESCE($4::timestamptz, now())
               AND NOT EXISTS (
                   SELECT 1 FROM jobs l
                   WHERE l.tenant_id = r.tenant_id AND l.state = 'leased'
                     AND l.lease_expires_at > now()
                     AND (l.kind = ANY($5::text[]) OR l.payload ?| $6::text[]))
               AND NOT EXISTS (
                   SELECT 1 FROM jobs e
                   WHERE e.tenant_id = r.tenant_id AND e.position < r.position
                     AND (e.state = 'queued' OR (e.state = 'leased' AND e.lease_expires_at <= now()))
                     AND e.payload ?| $6::text[])
             ORDER BY r.position
             FOR UPDATE OF r SKIP LOCKED
             LIMIT 1";
        self.lease_ruled(picked, tenants, now).await
    }

    async fn has_unfinished_due(
        &self,
        tenant: TenantId,
        now: DateTime<Utc>,
    ) -> Result<bool, PgError> {
        let row = sqlx::query(
            "SELECT EXISTS (SELECT 1 FROM jobs
                            WHERE tenant_id = $1
                              AND (state = 'leased'
                                   OR (state = 'queued'
                                       AND (not_before IS NULL OR not_before <= $2)))) AS found",
        )
        .bind(tenant.as_uuid())
        .bind(now)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get::<bool, _>("found")?)
    }

    async fn waiting_outside(&self, tenants: &[TenantId]) -> Result<Vec<QueuedValue>, PgError> {
        let ids: Vec<uuid::Uuid> = tenants.iter().map(|t| t.as_uuid()).collect();
        let rows = sqlx::query(
            "SELECT id, tenant_id, payload, attempts FROM jobs
             WHERE (state = 'queued' OR (state = 'leased' AND lease_expires_at <= now()))
               AND NOT (tenant_id = ANY($1))
             ORDER BY position",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_job).collect()
    }

    async fn take_waiting(
        &self,
        tenant: TenantId,
        max: usize,
        pick: &(dyn for<'v> Fn(&'v Value) -> bool + Send + Sync),
    ) -> Result<Vec<QueuedValue>, PgError> {
        if max == 0 {
            return Ok(Vec::new());
        }
        // Look at the oldest queued jobs of the tenant (no lock: a rejected job is never
        // touched), choose in Rust, then lease the chosen ones that are still there.
        let rows = sqlx::query(
            "SELECT id, tenant_id, payload, attempts FROM jobs
             WHERE tenant_id = $1 AND state = 'queued' AND not_before IS NULL
               AND NOT (payload ?| $3::text[] AND EXISTS (
                   SELECT 1 FROM jobs l
                   WHERE l.tenant_id = $1 AND l.state = 'leased' AND l.lease_expires_at > now()
                     AND l.kind = ANY($4::text[])))
             ORDER BY position
             LIMIT $2",
        )
        .bind(tenant.as_uuid())
        .bind(TAKE_SCAN)
        .bind(ERASURE_PAYLOAD_KEYS)
        .bind(PROMOTED_KINDS)
        .fetch_all(&self.pool)
        .await?;
        let mut chosen: Vec<i64> = Vec::new();
        for row in &rows {
            if chosen.len() >= max {
                break;
            }
            let job = row_job(row)?;
            if pick(&job.job) {
                chosen.push(db_id(job.id));
            }
        }
        if chosen.is_empty() {
            return Ok(Vec::new());
        }
        // `SKIP LOCKED` and the state check again: a job another process leased or locked in
        // the meantime is simply not returned.
        let leased = sqlx::query(
            "WITH picked AS (
                 SELECT id FROM jobs
                 WHERE id = ANY($1) AND tenant_id = $3 AND state = 'queued'
                 FOR UPDATE SKIP LOCKED
             )
             UPDATE jobs j SET
                 state = 'leased',
                 lease_expires_at = now() + ($2::float8 * interval '1 second')
             FROM picked
             WHERE j.id = picked.id
             RETURNING j.id, j.tenant_id, j.payload, j.attempts",
        )
        .bind(&chosen)
        .bind(self.lease.as_secs_f64())
        .bind(tenant.as_uuid())
        .fetch_all(&self.pool)
        .await?;
        let mut out = leased.iter().map(row_job).collect::<Result<Vec<_>, _>>()?;
        // Queue order, as chosen.
        out.sort_by_key(|j| chosen.iter().position(|c| *c == db_id(j.id)));
        Ok(out)
    }

    /// Releases the lease with one `UPDATE`, issued from a task spawned on the current Tokio
    /// runtime (a `Drop` cannot await); [`PgQueue::flush`] waits for those tasks. When there
    /// is no runtime to spawn on, or it is shutting down and drops the task, nothing is
    /// written: the lease then ends on its own after at most one lease (30 s by default),
    /// and the job is taken again with one failed attempt counted, as for a crashed process.
    fn abandon(&self, id: u64) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(
                job = id,
                "no runtime to give a job back on: its lease will expire"
            );
            return;
        };
        let pool = self.pool.clone();
        let task = runtime.spawn(async move {
            let released = sqlx::query(
                "UPDATE jobs SET state = 'queued', lease_expires_at = NULL
                 WHERE id = $1 AND state = 'leased'",
            )
            .bind(db_id(id))
            .execute(&pool)
            .await;
            if let Err(e) = released {
                tracing::warn!(job = id, error = %e, "could not give a job back: its lease will expire");
            }
        });
        let mut pending = self.abandons.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|h| !h.is_finished());
        pending.push(task);
    }

    async fn heartbeat(&self, id: u64) -> Result<(), PgError> {
        sqlx::query(
            "UPDATE jobs SET lease_expires_at = now() + ($2::float8 * interval '1 second')
             WHERE id = $1 AND state = 'leased'",
        )
        .bind(db_id(id))
        .bind(self.lease.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    fn heartbeat_every(&self) -> Option<Duration> {
        Some((self.lease / 3).max(Duration::from_millis(1)))
    }

    async fn done(&self, id: u64) -> Result<(), PgError> {
        sqlx::query("DELETE FROM jobs WHERE id = $1 AND state <> 'dead'")
            .bind(db_id(id))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn failed(&self, id: u64, error: String) -> Result<(), PgError> {
        sqlx::query(
            "UPDATE jobs SET
                 attempts = attempts + 1,
                 last_error = $2,
                 state = CASE WHEN attempts + 1 >= $3 THEN 'dead' ELSE 'queued' END,
                 lease_expires_at = NULL,
                 position = CASE WHEN attempts + 1 >= $3 THEN position
                                 ELSE nextval('jobs_position_seq') END
             WHERE id = $1 AND state = 'leased'",
        )
        .bind(db_id(id))
        .bind(error)
        .bind(MAX_ATTEMPTS as i32)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn dead(&self) -> Result<Vec<(QueuedValue, String)>, PgError> {
        let rows = sqlx::query(
            "SELECT id, tenant_id, payload, attempts, last_error FROM jobs
             WHERE state = 'dead' ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(dead_row).collect()
    }

    async fn pending(&self) -> Result<usize, PgError> {
        let row = sqlx::query(
            "SELECT count(*) AS n FROM jobs
             WHERE state = 'queued' OR (state = 'leased' AND lease_expires_at <= now())",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(usize::try_from(row.try_get::<i64, _>("n")?).unwrap_or(0))
    }

    async fn unfinished(&self) -> Result<Vec<QueuedValue>, PgError> {
        let rows = sqlx::query(
            "SELECT id, tenant_id, payload, attempts FROM jobs
             WHERE state IN ('queued', 'leased') ORDER BY position",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_job).collect()
    }

    /// One `EXISTS` on the `(tenant_id, state)` index (`jobs_tenant_state`, migration 3): it
    /// reads at most one row of this tenant, so its cost does not follow the queue length.
    async fn has_unfinished(&self, tenant: TenantId) -> Result<bool, PgError> {
        let row = sqlx::query(
            "SELECT EXISTS (SELECT 1 FROM jobs
                            WHERE tenant_id = $1 AND state IN ('queued', 'leased')) AS found",
        )
        .bind(tenant.as_uuid())
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get::<bool, _>("found")?)
    }
}
