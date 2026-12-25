//! `PgDevRequests`: change requests filed in the app, kept in Postgres (specs 0220 to 0223).
//!
//! Requests are operator data, not tenant knowledge. The rows here are plain: statuses, lanes and
//! kinds are text, the shape step and the pointed element are JSON. The rules (who may do what,
//! which state may follow which) live in `ko-api` (`dev/pg.rs` adapts this store to its
//! `ChangeRequests` trait), so the same behaviour suite runs over memory and Postgres.
//!
//! Every limit that two server processes could pass together is taken under a transaction-level
//! advisory lock: filing (per person), choosing what to dispatch (one global key), counting a
//! build against the monthly caps (one global key) and an assistant check (per person).

use chrono::{DateTime, Utc};
use ko_auth::random_token;
use ko_kernel::{PersonId, TenantId};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Postgres, Row, Transaction};

use crate::PgError;

/// Key of the advisory lock that serialises choosing the next request to dispatch.
const CLAIM_LOCK: i64 = 0x6b6f_6465_7663_6c6d;
/// Key of the advisory lock that serialises counting builds against the monthly caps.
const RUNS_LOCK: i64 = 0x6b6f_6465_7672_756e;

/// Every column but the screenshot bytes (a list never needs them).
const COLUMNS: &str = "id, tenant_id, person_id, title, description, route, \
     (screenshot IS NOT NULL) AS has_screenshot, status, reason, branch, pull_request_url, \
     canary_id, created_at, updated_at, lane, iteration, run_url, ci, requester_name, \
     requester_slug, requester_email, dispatched_at, kind, pointed, shape, approved_at, handoff, \
     follow_up";

/// One change request as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct DevRequestRow {
    pub id: String,
    pub tenant_id: TenantId,
    pub person_id: PersonId,
    pub title: String,
    pub description: String,
    pub route: Option<String>,
    /// Written on insert only; reads leave it `None` and set `has_screenshot`.
    pub screenshot: Option<Vec<u8>>,
    pub has_screenshot: bool,
    pub status: String,
    pub reason: Option<String>,
    pub branch: Option<String>,
    pub pull_request_url: Option<String>,
    pub canary_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub lane: String,
    pub iteration: i32,
    pub run_url: Option<String>,
    pub ci: Option<String>,
    pub requester_name: String,
    pub requester_slug: String,
    pub requester_email: String,
    pub dispatched_at: Option<DateTime<Utc>>,
    pub kind: Option<String>,
    pub pointed: Option<Value>,
    pub shape: Option<Value>,
    pub approved_at: Option<DateTime<Utc>>,
    pub handoff: Option<String>,
    pub follow_up: Option<String>,
}

fn row_of(r: &PgRow) -> Result<DevRequestRow, PgError> {
    Ok(DevRequestRow {
        id: r.try_get("id")?,
        tenant_id: TenantId::from_uuid(r.try_get("tenant_id")?),
        person_id: PersonId::from_uuid(r.try_get("person_id")?),
        title: r.try_get("title")?,
        description: r.try_get("description")?,
        route: r.try_get("route")?,
        screenshot: None,
        has_screenshot: r.try_get("has_screenshot")?,
        status: r.try_get("status")?,
        reason: r.try_get("reason")?,
        branch: r.try_get("branch")?,
        pull_request_url: r.try_get("pull_request_url")?,
        canary_id: r.try_get("canary_id")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
        lane: r.try_get("lane")?,
        iteration: r.try_get("iteration")?,
        run_url: r.try_get("run_url")?,
        ci: r.try_get("ci")?,
        requester_name: r.try_get("requester_name")?,
        requester_slug: r.try_get("requester_slug")?,
        requester_email: r.try_get("requester_email")?,
        dispatched_at: r.try_get("dispatched_at")?,
        kind: r.try_get("kind")?,
        pointed: r.try_get("pointed")?,
        shape: r.try_get("shape")?,
        approved_at: r.try_get("approved_at")?,
        handoff: r.try_get("handoff")?,
        follow_up: r.try_get("follow_up")?,
    })
}

/// An event to append (`dev_request_events`), at the row's iteration after the change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvent {
    pub kind: String,
    pub text: Option<String>,
}

/// One stored event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevEventRow {
    pub at: DateTime<Utc>,
    pub kind: String,
    pub iteration: i32,
    pub text: Option<String>,
}

/// A notification to write; its id is made here, its title is the request's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewNotification {
    pub kind: String,
    pub tenant_slug: String,
    pub email: String,
}

/// One stored notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevNotificationRow {
    pub id: String,
    pub kind: String,
    pub request_id: String,
    pub title: String,
    pub at: DateTime<Utc>,
    pub read: bool,
    pub tenant_slug: String,
    pub email: String,
}

/// What a change to a request does beside the row, all in the same transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowEffects {
    /// Write the row (false: nothing changed, nothing else happens either).
    pub write: bool,
    pub events: Vec<NewEvent>,
    pub notify: Vec<NewNotification>,
    /// Count a build (`build` or `revise`) against the caps of [`RunBudget`].
    pub count_run: Option<String>,
    /// Give back the newest build counted for this request.
    pub give_back_run: bool,
    /// Delete the request's screenshots and stored bundle records (merged or closed).
    pub drop_files: bool,
}

/// The caps a counted build must stay under: builds counted since `month_start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunBudget {
    pub person_limit: i64,
    pub everyone_limit: i64,
    pub month_start: DateTime<Utc>,
}

/// Which cap a build would pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetScope {
    Person,
    Everyone,
}

/// What [`PgDevRequests::update`] did.
// Returned once per call and matched at once, never stored: boxing buys nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum Updated<E> {
    NotFound,
    /// The closure refused; nothing was written.
    Rejected(E),
    /// The build would pass a cap; nothing was written.
    BudgetSpent(BudgetScope),
    /// The row as it is now, whether it was written, and the canary ids whose records were
    /// dropped (their files are the caller's to delete).
    Done {
        row: DevRequestRow,
        written: bool,
        dropped_canaries: Vec<String>,
    },
}

/// What [`PgDevRequests::claim`] did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Claimed {
    /// Builds with no word for too long, now `failed`.
    pub lost: Vec<DevRequestRow>,
    /// Requests moved from `queued` to `dispatched`, oldest approval first.
    pub started: Vec<DevRequestRow>,
}

/// One entry of the in-app access list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevAccessRow {
    pub id: String,
    pub tenant_slug: String,
    pub email: String,
    pub role: String,
    pub monthly_runs: Option<i32>,
    pub added_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One audit row of the access list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevAccessChangeRow {
    pub id: String,
    pub at: DateTime<Utc>,
    pub by_email: String,
    pub by_tenant_slug: String,
    pub action: String,
    pub tenant_slug: String,
    pub email: String,
    pub role_before: Option<String>,
    pub role: Option<String>,
    pub monthly_runs_before: Option<i32>,
    pub monthly_runs: Option<i32>,
}

fn access_of(r: &PgRow) -> Result<DevAccessRow, PgError> {
    Ok(DevAccessRow {
        id: r.try_get("id")?,
        tenant_slug: r.try_get("tenant_slug")?,
        email: r.try_get("email")?,
        role: r.try_get("role")?,
        monthly_runs: r.try_get("monthly_runs")?,
        added_at: r.try_get("added_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn change_of(r: &PgRow) -> Result<DevAccessChangeRow, PgError> {
    Ok(DevAccessChangeRow {
        id: r.try_get("id")?,
        at: r.try_get("at")?,
        by_email: r.try_get("by_email")?,
        by_tenant_slug: r.try_get("by_tenant_slug")?,
        action: r.try_get("action")?,
        tenant_slug: r.try_get("tenant_slug")?,
        email: r.try_get("email")?,
        role_before: r.try_get("role_before")?,
        role: r.try_get("role")?,
        monthly_runs_before: r.try_get("monthly_runs_before")?,
        monthly_runs: r.try_get("monthly_runs")?,
    })
}

/// The actor and time of an access change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessActor {
    pub by_email: String,
    pub by_tenant_slug: String,
    pub at: DateTime<Utc>,
}

/// What an access change did.
#[derive(Debug, Clone, PartialEq, Eq)]
// Returned once per call and matched at once, never stored: boxing buys nothing.
#[allow(clippy::large_enum_variant)]
pub enum AccessOutcome {
    /// The pair is already in the table.
    AlreadyListed,
    NotFound,
    /// The values were already these: nothing was written.
    Unchanged(DevAccessRow),
    /// Written, with its audit row.
    Done {
        before: Option<DevAccessRow>,
        after: Option<DevAccessRow>,
        change: DevAccessChangeRow,
    },
}

/// A notification id: `dn_` and 22 url-safe characters.
fn notification_id() -> Result<String, PgError> {
    random_token(16)
        .map(|t| format!("dn_{t}"))
        .ok_or_else(|| PgError::Corrupt("no randomness for an id".to_owned()))
}

/// An access change id: `dc_` and 22 url-safe characters.
fn change_id() -> Result<String, PgError> {
    random_token(16)
        .map(|t| format!("dc_{t}"))
        .ok_or_else(|| PgError::Corrupt("no randomness for an id".to_owned()))
}

/// Postgres-backed change requests. Cheap to clone (it shares the pool).
#[derive(Clone)]
pub struct PgDevRequests {
    pool: PgPool,
}

impl std::fmt::Debug for PgDevRequests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PgDevRequests")
    }
}

async fn write_row(tx: &mut Transaction<'_, Postgres>, r: &DevRequestRow) -> Result<(), PgError> {
    sqlx::query(
        "UPDATE dev_change_requests SET title = $2, description = $3, route = $4, status = $5,
             reason = $6, branch = $7, pull_request_url = $8, canary_id = $9, updated_at = $10,
             lane = $11, iteration = $12, run_url = $13, ci = $14, requester_name = $15,
             requester_slug = $16, requester_email = $17, dispatched_at = $18, kind = $19,
             pointed = $20, shape = $21, approved_at = $22, handoff = $23, follow_up = $24
         WHERE id = $1",
    )
    .bind(&r.id)
    .bind(&r.title)
    .bind(&r.description)
    .bind(&r.route)
    .bind(&r.status)
    .bind(&r.reason)
    .bind(&r.branch)
    .bind(&r.pull_request_url)
    .bind(&r.canary_id)
    .bind(r.updated_at)
    .bind(&r.lane)
    .bind(r.iteration)
    .bind(&r.run_url)
    .bind(&r.ci)
    .bind(&r.requester_name)
    .bind(&r.requester_slug)
    .bind(&r.requester_email)
    .bind(r.dispatched_at)
    .bind(&r.kind)
    .bind(&r.pointed)
    .bind(&r.shape)
    .bind(r.approved_at)
    .bind(&r.handoff)
    .bind(&r.follow_up)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn add_events(
    tx: &mut Transaction<'_, Postgres>,
    request_id: &str,
    iteration: i32,
    events: &[NewEvent],
    at: DateTime<Utc>,
) -> Result<(), PgError> {
    for e in events {
        sqlx::query(
            "INSERT INTO dev_request_events (request_id, at, kind, iteration, text)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(request_id)
        .bind(at)
        .bind(&e.kind)
        .bind(iteration)
        .bind(&e.text)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn add_notifications(
    tx: &mut Transaction<'_, Postgres>,
    request_id: &str,
    title: &str,
    notify: &[NewNotification],
    at: DateTime<Utc>,
) -> Result<(), PgError> {
    for n in notify {
        sqlx::query(
            "INSERT INTO dev_notifications (id, tenant_slug, email, kind, request_id, title, at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(notification_id()?)
        .bind(&n.tenant_slug)
        .bind(&n.email)
        .bind(&n.kind)
        .bind(request_id)
        .bind(title)
        .bind(at)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn count_runs(
    tx: &mut Transaction<'_, Postgres>,
    person: Option<PersonId>,
    since: DateTime<Utc>,
) -> Result<i64, PgError> {
    let n: i64 = match person {
        Some(p) => {
            sqlx::query_scalar(
                "SELECT count(*) FROM dev_runs WHERE person_id = $1 AND counted_at >= $2",
            )
            .bind(p.as_uuid())
            .bind(since)
            .fetch_one(&mut **tx)
            .await?
        }
        None => {
            sqlx::query_scalar("SELECT count(*) FROM dev_runs WHERE counted_at >= $1")
                .bind(since)
                .fetch_one(&mut **tx)
                .await?
        }
    };
    Ok(n)
}

impl PgDevRequests {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Stores a new request unless its person filed `max` since `since` (all of theirs count).
    /// Count and insert are one transaction under a lock on the person, so two processes cannot
    /// both pass. `Ok(Some(t))`: refused; the oldest request in the window ages out at `t`.
    pub async fn insert(
        &self,
        row: &DevRequestRow,
        max: i64,
        since: DateTime<Utc>,
        span: chrono::Duration,
        events: &[NewEvent],
    ) -> Result<Option<DateTime<Utc>>, PgError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('ko_dev_file:' || $1::text))")
            .bind(row.person_id.as_uuid())
            .execute(&mut *tx)
            .await?;
        let recent: Vec<DateTime<Utc>> = sqlx::query_scalar(
            "SELECT created_at FROM dev_change_requests
             WHERE tenant_id = $1 AND person_id = $2 AND created_at > $3
             ORDER BY created_at",
        )
        .bind(row.tenant_id.as_uuid())
        .bind(row.person_id.as_uuid())
        .bind(since)
        .fetch_all(&mut *tx)
        .await?;
        if recent.len() as i64 >= max {
            let index = recent.len() - usize::try_from(max).unwrap_or(0);
            let retry = recent
                .get(index)
                .map_or(row.created_at + span, |at| *at + span);
            return Ok(Some(retry));
        }
        sqlx::query(
            "INSERT INTO dev_change_requests (id, tenant_id, person_id, title, description, route,
                 screenshot, status, reason, branch, pull_request_url, canary_id, created_at,
                 updated_at, lane, iteration, run_url, ci, requester_name, requester_slug,
                 requester_email, dispatched_at, kind, pointed, shape, approved_at, handoff, follow_up)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                 $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28)",
        )
        .bind(&row.id)
        .bind(row.tenant_id.as_uuid())
        .bind(row.person_id.as_uuid())
        .bind(&row.title)
        .bind(&row.description)
        .bind(&row.route)
        .bind(&row.screenshot)
        .bind(&row.status)
        .bind(&row.reason)
        .bind(&row.branch)
        .bind(&row.pull_request_url)
        .bind(&row.canary_id)
        .bind(row.created_at)
        .bind(row.updated_at)
        .bind(&row.lane)
        .bind(row.iteration)
        .bind(&row.run_url)
        .bind(&row.ci)
        .bind(&row.requester_name)
        .bind(&row.requester_slug)
        .bind(&row.requester_email)
        .bind(row.dispatched_at)
        .bind(&row.kind)
        .bind(&row.pointed)
        .bind(&row.shape)
        .bind(row.approved_at)
        .bind(&row.handoff)
        .bind(&row.follow_up)
        .execute(&mut *tx)
        .await?;
        add_events(&mut tx, &row.id, row.iteration, events, row.created_at).await?;
        tx.commit().await?;
        Ok(None)
    }

    /// Any person's request by id.
    pub async fn get(&self, id: &str) -> Result<Option<DevRequestRow>, PgError> {
        let sql = format!("SELECT {COLUMNS} FROM dev_change_requests WHERE id = $1");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_of).transpose()
    }

    /// Requests newest first: one person's (`Some`) or everyone's.
    pub async fn list(
        &self,
        owner: Option<(TenantId, PersonId)>,
        limit: i64,
    ) -> Result<Vec<DevRequestRow>, PgError> {
        let rows = match owner {
            Some((t, p)) => {
                let sql = format!(
                    "SELECT {COLUMNS} FROM dev_change_requests
                     WHERE tenant_id = $1 AND person_id = $2
                     ORDER BY created_at DESC, id DESC LIMIT $3"
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(t.as_uuid())
                    .bind(p.as_uuid())
                    .bind(limit)
                    .fetch_all(&self.pool)
                    .await?
            }
            None => {
                let sql = format!(
                    "SELECT {COLUMNS} FROM dev_change_requests
                     ORDER BY created_at DESC, id DESC LIMIT $1"
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(limit)
                    .fetch_all(&self.pool)
                    .await?
            }
        };
        rows.iter().map(row_of).collect()
    }

    /// The person's own request holding `canary_id`, if any.
    pub async fn with_canary(
        &self,
        tenant: TenantId,
        person: PersonId,
        canary_id: &str,
    ) -> Result<Option<DevRequestRow>, PgError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM dev_change_requests
             WHERE canary_id = $1 AND tenant_id = $2 AND person_id = $3"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(canary_id)
            .bind(tenant.as_uuid())
            .bind(person.as_uuid())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_of).transpose()
    }

    /// Changes request `id` in one transaction: the row is read `FOR UPDATE`, `f` decides, and
    /// the row, its events, its notifications and its build count are written together. A
    /// counted build is checked against `budget` under one global lock first. A canary id held
    /// by another request is a database error (unique index); callers check before.
    pub async fn update<E>(
        &self,
        id: &str,
        budget: Option<RunBudget>,
        now: DateTime<Utc>,
        f: impl FnOnce(&mut DevRequestRow) -> Result<RowEffects, E>,
    ) -> Result<Updated<E>, PgError> {
        let mut tx = self.pool.begin().await?;
        let sql = format!("SELECT {COLUMNS} FROM dev_change_requests WHERE id = $1 FOR UPDATE");
        let Some(found) = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(Updated::NotFound);
        };
        let mut row = row_of(&found)?;
        let effects = match f(&mut row) {
            Ok(e) => e,
            Err(e) => return Ok(Updated::Rejected(e)),
        };
        if !effects.write {
            return Ok(Updated::Done {
                row,
                written: false,
                dropped_canaries: Vec::new(),
            });
        }
        if let Some(kind) = &effects.count_run {
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(RUNS_LOCK)
                .execute(&mut *tx)
                .await?;
            if let Some(b) = budget {
                if count_runs(&mut tx, Some(row.person_id), b.month_start).await? >= b.person_limit
                {
                    return Ok(Updated::BudgetSpent(BudgetScope::Person));
                }
                if count_runs(&mut tx, None, b.month_start).await? >= b.everyone_limit {
                    return Ok(Updated::BudgetSpent(BudgetScope::Everyone));
                }
            }
            sqlx::query(
                "INSERT INTO dev_runs (request_id, tenant_id, person_id, iteration, kind, counted_at)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(&row.id)
            .bind(row.tenant_id.as_uuid())
            .bind(row.person_id.as_uuid())
            .bind(row.iteration)
            .bind(kind)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        if effects.give_back_run {
            sqlx::query(
                "DELETE FROM dev_runs WHERE id = (
                     SELECT id FROM dev_runs WHERE request_id = $1 ORDER BY id DESC LIMIT 1)",
            )
            .bind(&row.id)
            .execute(&mut *tx)
            .await?;
        }
        write_row(&mut tx, &row).await?;
        add_events(&mut tx, &row.id, row.iteration, &effects.events, now).await?;
        add_notifications(&mut tx, &row.id, &row.title, &effects.notify, now).await?;
        let mut dropped = Vec::new();
        if effects.drop_files {
            sqlx::query("DELETE FROM dev_screenshots WHERE request_id = $1")
                .bind(&row.id)
                .execute(&mut *tx)
                .await?;
            dropped = sqlx::query_scalar(
                "DELETE FROM dev_canaries WHERE request_id = $1 RETURNING canary_id",
            )
            .bind(&row.id)
            .fetch_all(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(Updated::Done {
            row,
            written: true,
            dropped_canaries: dropped,
        })
    }

    /// One transaction under one lock: builds `dispatched` before `stale_before` become
    /// `failed` with `lost_reason` (an event and `lost_notify` for each, the build is not given
    /// back); then, while fewer than `max_running` are `dispatched`, the oldest approved
    /// `queued` requests become `dispatched` at `now` (event `build_started`). Two processes
    /// never pass `max_running`.
    pub async fn claim(
        &self,
        max_running: i64,
        stale_before: DateTime<Utc>,
        now: DateTime<Utc>,
        lost_reason: &str,
        lost_notify: &str,
    ) -> Result<Claimed, PgError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(CLAIM_LOCK)
            .execute(&mut *tx)
            .await?;
        let sql = format!(
            "UPDATE dev_change_requests SET status = 'failed', reason = $2, updated_at = $3,
                 dispatched_at = NULL
             WHERE status = 'dispatched' AND dispatched_at < $1
             RETURNING {COLUMNS}"
        );
        let lost: Vec<DevRequestRow> = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(stale_before)
            .bind(lost_reason)
            .bind(now)
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(row_of)
            .collect::<Result<_, _>>()?;
        for r in &lost {
            add_events(
                &mut tx,
                &r.id,
                r.iteration,
                &[NewEvent {
                    kind: "failed".to_owned(),
                    text: None,
                }],
                now,
            )
            .await?;
            if !r.requester_email.is_empty() {
                add_notifications(
                    &mut tx,
                    &r.id,
                    &r.title,
                    &[NewNotification {
                        kind: lost_notify.to_owned(),
                        tenant_slug: r.requester_slug.clone(),
                        email: r.requester_email.clone(),
                    }],
                    now,
                )
                .await?;
            }
        }
        let running: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dev_change_requests WHERE status = 'dispatched'",
        )
        .fetch_one(&mut *tx)
        .await?;
        let free = (max_running - running).max(0);
        let mut started = Vec::new();
        if free > 0 {
            let sql = format!(
                "UPDATE dev_change_requests SET status = 'dispatched', dispatched_at = $1,
                     updated_at = $1
                 WHERE id IN (
                     SELECT id FROM dev_change_requests WHERE status = 'queued'
                     ORDER BY approved_at ASC NULLS LAST, created_at ASC, id ASC LIMIT $2)
                 RETURNING {COLUMNS}"
            );
            started = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(now)
                .bind(free)
                .fetch_all(&mut *tx)
                .await?
                .iter()
                .map(row_of)
                .collect::<Result<Vec<_>, _>>()?;
            started.sort_by(|a, b| {
                (a.approved_at.is_none(), a.approved_at, a.created_at, &a.id).cmp(&(
                    b.approved_at.is_none(),
                    b.approved_at,
                    b.created_at,
                    &b.id,
                ))
            });
            for r in &started {
                add_events(
                    &mut tx,
                    &r.id,
                    r.iteration,
                    &[NewEvent {
                        kind: "build_started".to_owned(),
                        text: None,
                    }],
                    now,
                )
                .await?;
            }
        }
        tx.commit().await?;
        Ok(Claimed { lost, started })
    }

    /// Builds counted since `since`: `person`'s, and everyone's; and how many are running.
    pub async fn counts(
        &self,
        person: PersonId,
        since: DateTime<Utc>,
    ) -> Result<(i64, i64, i64), PgError> {
        let mut tx = self.pool.begin().await?;
        let mine = count_runs(&mut tx, Some(person), since).await?;
        let all = count_runs(&mut tx, None, since).await?;
        let running: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dev_change_requests WHERE status = 'dispatched'",
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok((mine, all, running))
    }

    /// Builds counted since `since` for requests filed by this address in this workspace.
    pub async fn runs_for_address(
        &self,
        tenant_slug: &str,
        email: &str,
        since: DateTime<Utc>,
    ) -> Result<i64, PgError> {
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM dev_runs r JOIN dev_change_requests q ON q.id = r.request_id
             WHERE q.requester_slug = $1 AND q.requester_email = $2 AND r.counted_at >= $3",
        )
        .bind(tenant_slug)
        .bind(email)
        .bind(since)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The request's events, oldest first.
    pub async fn events(&self, id: &str) -> Result<Vec<DevEventRow>, PgError> {
        let rows = sqlx::query(
            "SELECT at, kind, iteration, text FROM dev_request_events
             WHERE request_id = $1 ORDER BY id",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(DevEventRow {
                    at: r.try_get("at")?,
                    kind: r.try_get("kind")?,
                    iteration: r.try_get("iteration")?,
                    text: r.try_get("text")?,
                })
            })
            .collect()
    }

    /// The unread count and the newest `limit` notifications of an address in a workspace.
    pub async fn notifications(
        &self,
        tenant_slug: &str,
        email: &str,
        limit: i64,
    ) -> Result<(i64, Vec<DevNotificationRow>), PgError> {
        let unread: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dev_notifications
             WHERE tenant_slug = $1 AND email = $2 AND read_at IS NULL",
        )
        .bind(tenant_slug)
        .bind(email)
        .fetch_one(&self.pool)
        .await?;
        let rows = sqlx::query(
            "SELECT id, kind, request_id, title, at, read_at, tenant_slug, email
             FROM dev_notifications WHERE tenant_slug = $1 AND email = $2
             ORDER BY at DESC, seq DESC LIMIT $3",
        )
        .bind(tenant_slug)
        .bind(email)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        let items = rows
            .iter()
            .map(|r| {
                let read_at: Option<DateTime<Utc>> = r.try_get("read_at")?;
                Ok(DevNotificationRow {
                    id: r.try_get("id")?,
                    kind: r.try_get("kind")?,
                    request_id: r.try_get("request_id")?,
                    title: r.try_get("title")?,
                    at: r.try_get("at")?,
                    read: read_at.is_some(),
                    tenant_slug: r.try_get("tenant_slug")?,
                    email: r.try_get("email")?,
                })
            })
            .collect::<Result<Vec<_>, PgError>>()?;
        Ok((unread, items))
    }

    /// Marks notifications read (`ids`, or all with `None`); returns the unread count after.
    pub async fn mark_read(
        &self,
        tenant_slug: &str,
        email: &str,
        ids: Option<&[String]>,
        now: DateTime<Utc>,
    ) -> Result<i64, PgError> {
        match ids {
            None => {
                sqlx::query(
                    "UPDATE dev_notifications SET read_at = $3
                     WHERE tenant_slug = $1 AND email = $2 AND read_at IS NULL",
                )
                .bind(tenant_slug)
                .bind(email)
                .bind(now)
                .execute(&self.pool)
                .await?;
            }
            Some(ids) => {
                sqlx::query(
                    "UPDATE dev_notifications SET read_at = $3
                     WHERE tenant_slug = $1 AND email = $2 AND read_at IS NULL AND id = ANY($4)",
                )
                .bind(tenant_slug)
                .bind(email)
                .bind(now)
                .bind(ids)
                .execute(&self.pool)
                .await?;
            }
        }
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM dev_notifications
             WHERE tenant_slug = $1 AND email = $2 AND read_at IS NULL",
        )
        .bind(tenant_slug)
        .bind(email)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Stores a screenshot, replacing the one of an older try.
    pub async fn put_screenshot(
        &self,
        id: &str,
        which: &str,
        iteration: i32,
        png: &[u8],
        now: DateTime<Utc>,
    ) -> Result<(), PgError> {
        sqlx::query(
            "INSERT INTO dev_screenshots (request_id, which, iteration, png, at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (request_id, which) DO UPDATE
                 SET iteration = EXCLUDED.iteration, png = EXCLUDED.png, at = EXCLUDED.at",
        )
        .bind(id)
        .bind(which)
        .bind(iteration)
        .bind(png)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The stored screenshot and its try.
    pub async fn screenshot(
        &self,
        id: &str,
        which: &str,
    ) -> Result<Option<(i32, Vec<u8>)>, PgError> {
        let row = sqlx::query(
            "SELECT iteration, png FROM dev_screenshots WHERE request_id = $1 AND which = $2",
        )
        .bind(id)
        .bind(which)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|r| Ok((r.try_get("iteration")?, r.try_get("png")?)))
            .transpose()
    }

    /// The tries the request has pictures for: (before, after) at each's try.
    pub async fn screenshot_tries(&self, id: &str) -> Result<(Option<i32>, Option<i32>), PgError> {
        let rows =
            sqlx::query("SELECT which, iteration FROM dev_screenshots WHERE request_id = $1")
                .bind(id)
                .fetch_all(&self.pool)
                .await?;
        let (mut before, mut after) = (None, None);
        for r in rows {
            let which: String = r.try_get("which")?;
            let n: i32 = r.try_get("iteration")?;
            if which == "before" {
                before = Some(n);
            } else {
                after = Some(n);
            }
        }
        Ok((before, after))
    }

    /// Records a stored bundle; false when it was already recorded.
    pub async fn add_canary(
        &self,
        canary_id: &str,
        request_id: &str,
        bytes: i64,
        now: DateTime<Utc>,
    ) -> Result<bool, PgError> {
        let done = sqlx::query(
            "INSERT INTO dev_canaries (canary_id, request_id, bytes, stored_at)
             VALUES ($1, $2, $3, $4) ON CONFLICT (canary_id) DO NOTHING",
        )
        .bind(canary_id)
        .bind(request_id)
        .bind(bytes)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Every stored bundle, oldest first: (canary id, request id, its request's status).
    pub async fn canaries(&self) -> Result<Vec<(String, String, Option<String>)>, PgError> {
        let rows = sqlx::query(
            "SELECT c.canary_id, c.request_id, q.status FROM dev_canaries c
             LEFT JOIN dev_change_requests q ON q.id = c.request_id
             ORDER BY c.stored_at, c.canary_id",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get("canary_id")?,
                    r.try_get("request_id")?,
                    r.try_get("status")?,
                ))
            })
            .collect()
    }

    pub async fn delete_canary(&self, canary_id: &str) -> Result<(), PgError> {
        sqlx::query("DELETE FROM dev_canaries WHERE canary_id = $1")
            .bind(canary_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Takes one assistant check for `person` today unless `limit` were taken since
    /// `day_start`; count and insert under a lock on the person.
    pub async fn take_shape_call(
        &self,
        tenant: TenantId,
        person: PersonId,
        limit: i64,
        day_start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool, PgError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('ko_dev_shape:' || $1::text))")
            .bind(person.as_uuid())
            .execute(&mut *tx)
            .await?;
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dev_shape_calls WHERE person_id = $1 AND at >= $2",
        )
        .bind(person.as_uuid())
        .bind(day_start)
        .fetch_one(&mut *tx)
        .await?;
        if n >= limit {
            return Ok(false);
        }
        sqlx::query("INSERT INTO dev_shape_calls (person_id, tenant_id, at) VALUES ($1, $2, $3)")
            .bind(person.as_uuid())
            .bind(tenant.as_uuid())
            .bind(now)
            .execute(&mut *tx)
            .await?;
        // Old days are not needed.
        sqlx::query("DELETE FROM dev_shape_calls WHERE at < $1")
            .bind(day_start - chrono::Duration::days(2))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Assistant checks by `person` since `day_start`.
    pub async fn shape_calls(
        &self,
        person: PersonId,
        day_start: DateTime<Utc>,
    ) -> Result<i64, PgError> {
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM dev_shape_calls WHERE person_id = $1 AND at >= $2",
        )
        .bind(person.as_uuid())
        .bind(day_start)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Erasing a person: the requester's name and address on their requests are blanked and
    /// their notifications deleted. Returns the requests changed.
    pub async fn erase_person(
        &self,
        tenant: TenantId,
        person: PersonId,
        blank_name: &str,
    ) -> Result<u64, PgError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "DELETE FROM dev_notifications n USING dev_change_requests q
             WHERE q.tenant_id = $1 AND q.person_id = $2 AND q.requester_email <> ''
               AND n.tenant_slug = q.requester_slug AND n.email = q.requester_email",
        )
        .bind(tenant.as_uuid())
        .bind(person.as_uuid())
        .execute(&mut *tx)
        .await?;
        let done = sqlx::query(
            "UPDATE dev_change_requests SET requester_name = $3, requester_email = ''
             WHERE tenant_id = $1 AND person_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(person.as_uuid())
        .bind(blank_name)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(done.rows_affected())
    }

    /// A person's address changed (spec 0237): their requests, notifications and entry in the
    /// access list follow them, in one transaction. An entry `to` already has is kept, and the
    /// change log is not touched.
    pub async fn move_address(
        &self,
        tenant_slug: &str,
        from: &str,
        to: &str,
    ) -> Result<(), PgError> {
        let mut tx = self.pool.begin().await?;
        for sql in [
            "UPDATE dev_change_requests SET requester_email = $3
             WHERE requester_slug = $1 AND requester_email = $2",
            "UPDATE dev_notifications SET email = $3 WHERE tenant_slug = $1 AND email = $2",
            "UPDATE dev_access SET email = $3 WHERE tenant_slug = $1 AND email = $2
               AND NOT EXISTS (SELECT 1 FROM dev_access WHERE tenant_slug = $1 AND email = $3)",
        ] {
            sqlx::query(sql)
                .bind(tenant_slug)
                .bind(from)
                .bind(to)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    // ------------------------------------------------------------ access (spec 0223)

    /// The in-app list, by workspace and address.
    pub async fn access_list(&self) -> Result<Vec<DevAccessRow>, PgError> {
        let rows = sqlx::query(
            "SELECT id, tenant_slug, email, role, monthly_runs, added_at, updated_at
             FROM dev_access ORDER BY tenant_slug, email",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(access_of).collect()
    }

    pub async fn access_find(
        &self,
        tenant_slug: &str,
        email: &str,
    ) -> Result<Option<DevAccessRow>, PgError> {
        let row = sqlx::query(
            "SELECT id, tenant_slug, email, role, monthly_runs, added_at, updated_at
             FROM dev_access WHERE tenant_slug = $1 AND email = $2",
        )
        .bind(tenant_slug)
        .bind(email)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(access_of).transpose()
    }

    async fn record_change(
        tx: &mut Transaction<'_, Postgres>,
        who: &AccessActor,
        action: &str,
        before: Option<&DevAccessRow>,
        after: Option<&DevAccessRow>,
    ) -> Result<DevAccessChangeRow, PgError> {
        let subject = after
            .or(before)
            .ok_or_else(|| PgError::Corrupt("an access change names nobody".to_owned()))?;
        let change = DevAccessChangeRow {
            id: change_id()?,
            at: who.at,
            by_email: who.by_email.clone(),
            by_tenant_slug: who.by_tenant_slug.clone(),
            action: action.to_owned(),
            tenant_slug: subject.tenant_slug.clone(),
            email: subject.email.clone(),
            role_before: before.map(|b| b.role.clone()),
            role: after.map(|a| a.role.clone()),
            monthly_runs_before: before.and_then(|b| b.monthly_runs),
            monthly_runs: after.and_then(|a| a.monthly_runs),
        };
        sqlx::query(
            "INSERT INTO dev_access_changes (id, at, by_email, by_tenant_slug, action, tenant_slug,
                 email, role_before, role, monthly_runs_before, monthly_runs)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(&change.id)
        .bind(change.at)
        .bind(&change.by_email)
        .bind(&change.by_tenant_slug)
        .bind(&change.action)
        .bind(&change.tenant_slug)
        .bind(&change.email)
        .bind(&change.role_before)
        .bind(&change.role)
        .bind(change.monthly_runs_before)
        .bind(change.monthly_runs)
        .execute(&mut **tx)
        .await?;
        Ok(change)
    }

    /// Adds an entry and its audit row together; a pair already listed is `AlreadyListed`.
    pub async fn access_add(
        &self,
        entry: &DevAccessRow,
        who: &AccessActor,
    ) -> Result<AccessOutcome, PgError> {
        let mut tx = self.pool.begin().await?;
        let done = sqlx::query(
            "INSERT INTO dev_access (id, tenant_slug, email, role, monthly_runs, added_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (tenant_slug, email) DO NOTHING",
        )
        .bind(&entry.id)
        .bind(&entry.tenant_slug)
        .bind(&entry.email)
        .bind(&entry.role)
        .bind(entry.monthly_runs)
        .bind(entry.added_at)
        .bind(entry.updated_at)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Ok(AccessOutcome::AlreadyListed);
        }
        let change = Self::record_change(&mut tx, who, "added", None, Some(entry)).await?;
        tx.commit().await?;
        Ok(AccessOutcome::Done {
            before: None,
            after: Some(entry.clone()),
            change,
        })
    }

    /// Changes an entry's role and monthly builds (`None` keeps the role; `runs` is the new
    /// value, `None` meaning the default) and writes its audit row, unless nothing changes.
    pub async fn access_update(
        &self,
        id: &str,
        role: Option<&str>,
        runs: Option<Option<i32>>,
        who: &AccessActor,
    ) -> Result<AccessOutcome, PgError> {
        let mut tx = self.pool.begin().await?;
        let Some(found) = sqlx::query(
            "SELECT id, tenant_slug, email, role, monthly_runs, added_at, updated_at
             FROM dev_access WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(AccessOutcome::NotFound);
        };
        let before = access_of(&found)?;
        let mut after = before.clone();
        if let Some(r) = role {
            r.clone_into(&mut after.role);
        }
        if let Some(n) = runs {
            after.monthly_runs = n;
        }
        if after.role == before.role && after.monthly_runs == before.monthly_runs {
            return Ok(AccessOutcome::Unchanged(before));
        }
        after.updated_at = who.at;
        sqlx::query(
            "UPDATE dev_access SET role = $2, monthly_runs = $3, updated_at = $4 WHERE id = $1",
        )
        .bind(id)
        .bind(&after.role)
        .bind(after.monthly_runs)
        .bind(after.updated_at)
        .execute(&mut *tx)
        .await?;
        let change =
            Self::record_change(&mut tx, who, "changed", Some(&before), Some(&after)).await?;
        tx.commit().await?;
        Ok(AccessOutcome::Done {
            before: Some(before),
            after: Some(after),
            change,
        })
    }

    /// Removes an entry and writes its audit row.
    pub async fn access_remove(
        &self,
        id: &str,
        who: &AccessActor,
    ) -> Result<AccessOutcome, PgError> {
        let mut tx = self.pool.begin().await?;
        let Some(found) = sqlx::query(
            "DELETE FROM dev_access WHERE id = $1
             RETURNING id, tenant_slug, email, role, monthly_runs, added_at, updated_at",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(AccessOutcome::NotFound);
        };
        let before = access_of(&found)?;
        let change = Self::record_change(&mut tx, who, "removed", Some(&before), None).await?;
        tx.commit().await?;
        Ok(AccessOutcome::Done {
            before: Some(before),
            after: None,
            change,
        })
    }

    /// The newest `limit` access changes.
    pub async fn access_changes(&self, limit: i64) -> Result<Vec<DevAccessChangeRow>, PgError> {
        let rows = sqlx::query(
            "SELECT id, at, by_email, by_tenant_slug, action, tenant_slug, email, role_before,
                 role, monthly_runs_before, monthly_runs
             FROM dev_access_changes ORDER BY at DESC, seq DESC LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(change_of).collect()
    }
}
