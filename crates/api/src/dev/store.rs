//! Change requests and where they are kept.
//!
//! Requests are operator data, not tenant knowledge: they never enter a tenant's graph. The
//! store is a small trait; this crate ships a memory implementation.
//!
//! A Postgres implementation needs one table, `dev_change_requests`: `id text primary key`,
//! `tenant_id uuid`, `person_id uuid`, `title text`, `description text`, `route text null`,
//! `screenshot bytea null` (at most 2 MiB), `status text` (`queued`, `dispatched`, `failed`,
//! `cancelled`, `opened`, `check_failed`, `refused`), `reason text null`, `branch`,
//! `pull_request_url`, `canary_id` (text, null, unique where not null),
//! `created_at` and `updated_at` (timestamptz), and an index on `(person_id, created_at desc)`.
//! `insert` must count and insert in one transaction (serialise per person, for example with
//! `pg_advisory_xact_lock(hashtext(person_id))`) so two processes cannot both pass the limit;
//! `transition` is one `UPDATE ... WHERE id = $1 AND tenant_id = $2 AND person_id = $3 AND
//! status = ANY($4) RETURNING *`; `report` (what CI says, spec 0100) is the same keyed by `id`
//! alone, in one transaction that reads the row `FOR UPDATE`, compares and writes. Every read and write names tenant and person, so another
//! person's request is `NotFound`. The table is not tenant data: it belongs in the operator
//! control plane (`ko-control-pg`), not in a tenant schema.

use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ko_kernel::{PersonId, TenantId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestStatus {
    Queued,
    Dispatched,
    Failed,
    Cancelled,
    /// CI opened a draft pull request and its check passed or was not run (spec 0100).
    Opened,
    /// CI opened a draft pull request and `scripts/check.sh` failed on it.
    #[serde(rename = "check_failed")]
    CheckFailed,
    /// CI refused the change (nothing to change, or the safety checks stopped the patch).
    Refused,
}

/// The PNG a person attached. `Debug` shows its size only.
#[derive(Clone, PartialEq, Eq)]
pub struct Screenshot(pub Arc<Vec<u8>>);

impl std::fmt::Debug for Screenshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Screenshot({} bytes)", self.0.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRequest {
    /// `cr_` and 128 random bits.
    pub id: String,
    pub tenant: TenantId,
    pub person: PersonId,
    pub title: String,
    pub description: String,
    pub route: Option<String>,
    pub screenshot: Option<Screenshot>,
    pub status: RequestStatus,
    /// Why it failed; fixed text that is safe to show.
    pub reason: Option<String>,
    // Filled in by what CI reports back (a later spec).
    pub branch: Option<String>,
    pub pull_request_url: Option<String>,
    pub canary_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// How many requests one person may file in a span of time.
#[derive(Debug, Clone, Copy)]
pub struct RateWindow {
    pub max: usize,
    pub span: Duration,
    pub now: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RequestsError {
    #[error("too many change requests")]
    RateLimited { retry_at: DateTime<Utc> },
    #[error("no such change request")]
    NotFound,
    #[error("the change request is {0:?}")]
    WrongState(RequestStatus),
    #[error("the change request store is unavailable")]
    Unavailable,
    /// A canary id is already held by another request (spec 0100).
    #[error("that canary id belongs to another change request")]
    CanaryTaken,
}

/// What CI reported for a request (spec 0100), already validated. `status` is one of
/// `Opened`, `CheckFailed`, `Refused` or `Failed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultReport {
    pub status: RequestStatus,
    /// Fixed text that is safe to show.
    pub reason: Option<String>,
    pub branch: Option<String>,
    pub pull_request_url: Option<String>,
    pub canary_id: Option<String>,
}

/// What [`ChangeRequests::report`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reported {
    /// The record changed.
    Applied(ChangeRequest),
    /// The record already said exactly this (a replay): nothing changed.
    Unchanged(ChangeRequest),
}

#[async_trait]
pub trait ChangeRequests: Send + Sync {
    /// Stores a new request unless the person already filed `window.max` within the window
    /// (cancelled and failed ones count). Check and insert are one step.
    async fn insert(&self, request: ChangeRequest, window: RateWindow)
    -> Result<(), RequestsError>;

    /// The person's own request; anyone else's is `NotFound`.
    async fn get(
        &self,
        tenant: TenantId,
        person: PersonId,
        id: &str,
    ) -> Result<ChangeRequest, RequestsError>;

    /// The person's own requests, newest first, at most `limit`.
    async fn list(
        &self,
        tenant: TenantId,
        person: PersonId,
        limit: usize,
    ) -> Result<Vec<ChangeRequest>, RequestsError>;

    /// Moves the person's request to `to` if it is now in one of `from`.
    #[allow(clippy::too_many_arguments)]
    async fn transition(
        &self,
        tenant: TenantId,
        person: PersonId,
        id: &str,
        from: &[RequestStatus],
        to: RequestStatus,
        reason: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<ChangeRequest, RequestsError>;

    /// Records what CI reported for request `id` (any person's: the caller is CI, trusted by its
    /// signature, and the id is 128 random bits). A `queued` or `dispatched` request takes the
    /// report; a request that already holds exactly this report is `Unchanged` (replay); one
    /// that reported `opened` or `check_failed` without a canary id may be given one by an
    /// otherwise identical report; anything else is `WrongState`. A canary id held by another
    /// request is `CanaryTaken`. The default refuses, so a store that has not implemented it
    /// cannot be written to by CI.
    async fn report(
        &self,
        _id: &str,
        _report: ResultReport,
        _at: DateTime<Utc>,
    ) -> Result<Reported, RequestsError> {
        Err(RequestsError::Unavailable)
    }

    /// The person's own request that holds `canary_id`, if any (spec 0100). The default scans
    /// the person's requests.
    async fn with_canary(
        &self,
        tenant: TenantId,
        person: PersonId,
        canary_id: &str,
    ) -> Result<Option<ChangeRequest>, RequestsError> {
        Ok(self
            .list(tenant, person, usize::MAX)
            .await?
            .into_iter()
            .find(|r| r.canary_id.as_deref() == Some(canary_id)))
    }
}

/// In-process store, in insertion order.
#[derive(Debug, Default)]
pub struct MemoryRequests {
    rows: Mutex<Vec<ChangeRequest>>,
}

impl MemoryRequests {
    pub fn new() -> Self {
        Self::default()
    }

    fn rows(&self) -> MutexGuard<'_, Vec<ChangeRequest>> {
        self.rows.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait]
impl ChangeRequests for MemoryRequests {
    async fn insert(
        &self,
        request: ChangeRequest,
        window: RateWindow,
    ) -> Result<(), RequestsError> {
        let mut rows = self.rows();
        let since = window.now - window.span;
        let recent: Vec<DateTime<Utc>> = rows
            .iter()
            .filter(|r| r.tenant == request.tenant && r.person == request.person)
            .map(|r| r.created_at)
            .filter(|at| *at > since)
            .collect();
        if recent.len() >= window.max {
            // The limit lifts when enough of the window's oldest requests have aged out.
            let mut recent = recent;
            recent.sort();
            let index = recent.len() - window.max;
            let retry_at = recent
                .get(index)
                .map_or(window.now + window.span, |at| *at + window.span);
            return Err(RequestsError::RateLimited { retry_at });
        }
        rows.push(request);
        Ok(())
    }

    async fn get(
        &self,
        tenant: TenantId,
        person: PersonId,
        id: &str,
    ) -> Result<ChangeRequest, RequestsError> {
        self.rows()
            .iter()
            .find(|r| r.id == id && r.tenant == tenant && r.person == person)
            .cloned()
            .ok_or(RequestsError::NotFound)
    }

    async fn list(
        &self,
        tenant: TenantId,
        person: PersonId,
        limit: usize,
    ) -> Result<Vec<ChangeRequest>, RequestsError> {
        Ok(self
            .rows()
            .iter()
            .rev()
            .filter(|r| r.tenant == tenant && r.person == person)
            .take(limit)
            .cloned()
            .collect())
    }

    async fn transition(
        &self,
        tenant: TenantId,
        person: PersonId,
        id: &str,
        from: &[RequestStatus],
        to: RequestStatus,
        reason: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<ChangeRequest, RequestsError> {
        let mut rows = self.rows();
        let row = rows
            .iter_mut()
            .find(|r| r.id == id && r.tenant == tenant && r.person == person)
            .ok_or(RequestsError::NotFound)?;
        if !from.contains(&row.status) {
            return Err(RequestsError::WrongState(row.status));
        }
        row.status = to;
        row.reason = reason;
        row.updated_at = at;
        Ok(row.clone())
    }

    async fn report(
        &self,
        id: &str,
        report: ResultReport,
        at: DateTime<Utc>,
    ) -> Result<Reported, RequestsError> {
        let mut rows = self.rows();
        let index = rows
            .iter()
            .position(|r| r.id == id)
            .ok_or(RequestsError::NotFound)?;
        if let Some(canary) = &report.canary_id
            && rows
                .iter()
                .any(|r| r.id != id && r.canary_id.as_ref() == Some(canary))
        {
            return Err(RequestsError::CanaryTaken);
        }
        let Some(row) = rows.get_mut(index) else {
            return Err(RequestsError::NotFound);
        };
        let same = |row: &ChangeRequest| {
            row.status == report.status
                && row.reason == report.reason
                && row.branch == report.branch
                && row.pull_request_url == report.pull_request_url
        };
        let fresh = matches!(
            row.status,
            RequestStatus::Queued | RequestStatus::Dispatched
        );
        let late_canary = matches!(
            row.status,
            RequestStatus::Opened | RequestStatus::CheckFailed
        ) && same(row)
            && row.canary_id.is_none()
            && report.canary_id.is_some();
        if !fresh && !late_canary {
            if same(row) && row.canary_id == report.canary_id {
                return Ok(Reported::Unchanged(row.clone()));
            }
            return Err(RequestsError::WrongState(row.status));
        }
        row.status = report.status;
        row.reason = report.reason;
        row.branch = report.branch;
        row.pull_request_url = report.pull_request_url;
        row.canary_id = report.canary_id;
        row.updated_at = at;
        Ok(Reported::Applied(row.clone()))
    }
}
