//! Change requests and where they are kept.
//!
//! Requests are operator data, not tenant knowledge: they never enter a tenant's graph. The
//! store is a small trait; this crate ships a memory implementation.
//!
//! A Postgres implementation needs one table, `dev_change_requests`: `id text primary key`,
//! `tenant_id uuid`, `person_id uuid`, `title text`, `description text`, `route text null`,
//! `screenshot bytea null` (at most 2 MiB), `status text` (`queued`, `dispatched`, `failed`,
//! `cancelled`), `reason text null`, `branch`, `pull_request_url`, `canary_id` (text, null),
//! `created_at` and `updated_at` (timestamptz), and an index on `(person_id, created_at desc)`.
//! `insert` must count and insert in one transaction (serialise per person, for example with
//! `pg_advisory_xact_lock(hashtext(person_id))`) so two processes cannot both pass the limit;
//! `transition` is one `UPDATE ... WHERE id = $1 AND tenant_id = $2 AND person_id = $3 AND
//! status = ANY($4) RETURNING *`. Every read and write names tenant and person, so another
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
}
