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

use std::time::Duration;

use async_trait::async_trait;
use ko_kernel::TenantId;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::PgError;

/// Failures after which a job is dead-lettered (same as `ko_worker::MAX_ATTEMPTS`).
pub const MAX_ATTEMPTS: u32 = 3;

/// How long a leased job stays invisible to other workers unless configured otherwise.
pub const DEFAULT_LEASE: Duration = Duration::from_secs(300);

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
    /// Like [`JsonJobQueue::next`], but only a job of one of `tenants` is leased (spec 0075):
    /// a process that cannot serve a tenant's graph must not take, or count an attempt on,
    /// that tenant's jobs. The default ignores the filter (a queue used by one process only);
    /// `PgQueue` filters.
    async fn next_for(&self, tenants: &[TenantId]) -> Result<Option<QueuedValue>, PgError> {
        let _ = tenants;
        self.next().await
    }
    /// Jobs waiting to be leased (queued, or with an expired lease) whose tenant is not in
    /// `tenants`: the ones the caller leaves to another process. The default lists none.
    async fn waiting_outside(&self, tenants: &[TenantId]) -> Result<Vec<QueuedValue>, PgError> {
        let _ = tenants;
        Ok(Vec::new())
    }
}

/// Postgres-backed queue. Cheap to clone (it shares the pool).
#[derive(Debug, Clone)]
pub struct PgQueue {
    pool: PgPool,
    lease: Duration,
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
        Self { pool, lease }
    }

    /// Leases the oldest available job, of one of `only` when given.
    async fn lease(&self, only: Option<Vec<uuid::Uuid>>) -> Result<Option<QueuedValue>, PgError> {
        loop {
            // One statement: pick the oldest available job (queued, or leased with an expired
            // lease), skipping rows other workers hold locked, and lease it. Taking over an
            // expired lease counts as a failed attempt; at the limit the job is dead-lettered
            // instead and the loop looks at the next one.
            let row = sqlx::query(
                "WITH picked AS (
                     SELECT id FROM jobs
                     WHERE (state = 'queued' OR (state = 'leased' AND lease_expires_at <= now()))
                       AND ($3::uuid[] IS NULL OR tenant_id = ANY($3))
                     ORDER BY position
                     FOR UPDATE SKIP LOCKED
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
            .fetch_optional(&self.pool)
            .await?;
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

    async fn next(&self) -> Result<Option<QueuedValue>, PgError> {
        self.lease(None).await
    }

    async fn next_for(&self, tenants: &[TenantId]) -> Result<Option<QueuedValue>, PgError> {
        if tenants.is_empty() {
            return Ok(None);
        }
        self.lease(Some(tenants.iter().map(|t| t.as_uuid()).collect()))
            .await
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
}
