//! [`ChangeRequests`] over Postgres (`ko_control_pg::PgDevRequests`, migrations 8 to 11), like
//! `PgTicketStore` over `PgTickets`: the SQL is in `ko-control-pg`, the rules stay in `ko-api`.
//! A database error is logged by kind only and is `Unavailable` to the caller.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_control_pg::{
    AccessActor, AccessOutcome, DevAccessChangeRow, DevAccessRow, DevRequestRow, NewEvent,
    NewNotification, PgDevRequests, PgError, RowEffects, RunBudget, Updated as PgUpdated,
};
use ko_kernel::{PersonId, TenantId};

use super::store::{
    Budget, Change, ChangeRequest, ChangeRequests, CiStart, Claimed, Counts, Event, EventKind,
    Kind, LOST_REASON, Lane, Notification, NotificationKind, RateWindow, RequestStatus,
    RequestsError, StoredCanary, Updated,
};

/// Change requests kept in Postgres.
#[derive(Clone, Debug)]
pub struct PgChangeRequests {
    pg: PgDevRequests,
}

impl PgChangeRequests {
    pub fn new(pg: PgDevRequests) -> Self {
        Self { pg }
    }
}

fn unavailable(e: PgError) -> RequestsError {
    // The error can quote a value; only its kind is logged.
    let kind = match &e {
        PgError::Db(_) => "database",
        PgError::Json(_) => "json",
        PgError::Corrupt(_) => "corrupt",
        _ => "other",
    };
    tracing::error!(kind, "change request store failed");
    RequestsError::Unavailable
}

fn corrupt() -> RequestsError {
    tracing::error!("a stored change request does not read back");
    RequestsError::Unavailable
}

fn to_row(r: &ChangeRequest) -> Result<DevRequestRow, RequestsError> {
    Ok(DevRequestRow {
        id: r.id.clone(),
        tenant_id: r.tenant,
        person_id: r.person,
        title: r.title.clone(),
        description: r.description.clone(),
        route: r.route.clone(),
        screenshot: r.screenshot.as_ref().map(|s| s.0.as_ref().clone()),
        has_screenshot: r.has_screenshot || r.screenshot.is_some(),
        status: r.status.as_str().to_owned(),
        reason: r.reason.clone(),
        branch: r.branch.clone(),
        pull_request_url: r.pull_request_url.clone(),
        canary_id: r.canary_id.clone(),
        created_at: r.created_at,
        updated_at: r.updated_at,
        lane: r.lane.as_str().to_owned(),
        iteration: i32::try_from(r.iteration).map_err(|_| corrupt())?,
        run_url: r.run_url.clone(),
        ci: r.ci.map(|c| c.as_str().to_owned()),
        requester_name: r.requester_name.clone(),
        requester_slug: r.requester_slug.clone(),
        requester_email: r.requester_email.clone(),
        dispatched_at: r.dispatched_at,
        kind: r.kind.map(|k| k.as_str().to_owned()),
        pointed: r
            .pointed
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .map_err(|_| corrupt())?,
        shape: r
            .shape
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .map_err(|_| corrupt())?,
        approved_at: r.approved_at,
        handoff: r.handoff.then(|| "asked".to_owned()),
        follow_up: r.follow_up.clone(),
    })
}

fn from_row(r: DevRequestRow) -> Result<ChangeRequest, RequestsError> {
    Ok(ChangeRequest {
        id: r.id,
        tenant: r.tenant_id,
        person: r.person_id,
        title: r.title,
        description: r.description,
        route: r.route,
        screenshot: None,
        has_screenshot: r.has_screenshot,
        status: RequestStatus::parse(&r.status).ok_or_else(corrupt)?,
        reason: r.reason,
        branch: r.branch,
        pull_request_url: r.pull_request_url,
        canary_id: r.canary_id,
        created_at: r.created_at,
        updated_at: r.updated_at,
        lane: Lane::parse(&r.lane).ok_or_else(corrupt)?,
        iteration: u32::try_from(r.iteration).map_err(|_| corrupt())?,
        run_url: r.run_url,
        ci: r
            .ci
            .as_deref()
            .map(|c| CiStart::parse(c).ok_or_else(corrupt))
            .transpose()?,
        requester_name: r.requester_name,
        requester_slug: r.requester_slug,
        requester_email: r.requester_email,
        dispatched_at: r.dispatched_at,
        kind: r
            .kind
            .as_deref()
            .map(|k| Kind::parse(k).ok_or_else(corrupt))
            .transpose()?,
        pointed: r
            .pointed
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| corrupt())?,
        shape: r
            .shape
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| corrupt())?,
        approved_at: r.approved_at,
        handoff: r.handoff.is_some(),
        follow_up: r.follow_up,
    })
}

fn events_of(events: &[(EventKind, Option<String>)]) -> Vec<NewEvent> {
    events
        .iter()
        .map(|(k, t)| NewEvent {
            kind: k.as_str().to_owned(),
            text: t.clone(),
        })
        .collect()
}

#[async_trait]
impl ChangeRequests for PgChangeRequests {
    fn persistent(&self) -> bool {
        true
    }

    async fn insert(
        &self,
        request: ChangeRequest,
        window: RateWindow,
        events: Vec<EventKind>,
    ) -> Result<(), RequestsError> {
        let row = to_row(&request)?;
        let events: Vec<_> = events.into_iter().map(|k| (k, None)).collect();
        let refused = self
            .pg
            .insert(
                &row,
                i64::try_from(window.max).unwrap_or(i64::MAX),
                window.now - window.span,
                window.span,
                &events_of(&events),
            )
            .await
            .map_err(unavailable)?;
        match refused {
            Some(retry_at) => Err(RequestsError::RateLimited { retry_at }),
            None => Ok(()),
        }
    }

    async fn get(&self, id: &str) -> Result<ChangeRequest, RequestsError> {
        from_row(
            self.pg
                .get(id)
                .await
                .map_err(unavailable)?
                .ok_or(RequestsError::NotFound)?,
        )
    }

    async fn list(
        &self,
        owner: Option<(TenantId, PersonId)>,
        limit: usize,
    ) -> Result<Vec<ChangeRequest>, RequestsError> {
        self.pg
            .list(owner, i64::try_from(limit).unwrap_or(i64::MAX))
            .await
            .map_err(unavailable)?
            .into_iter()
            .map(from_row)
            .collect()
    }

    async fn with_canary(
        &self,
        tenant: TenantId,
        person: PersonId,
        canary_id: &str,
    ) -> Result<Option<ChangeRequest>, RequestsError> {
        self.pg
            .with_canary(tenant, person, canary_id)
            .await
            .map_err(unavailable)?
            .map(from_row)
            .transpose()
    }

    async fn update(
        &self,
        id: &str,
        budget: Option<Budget>,
        now: DateTime<Utc>,
        change: Change<'_>,
    ) -> Result<Updated, RequestsError> {
        let mut notified = Vec::new();
        let mut canary: Option<String> = None;
        let pg_budget = budget.map(|b| RunBudget {
            person_limit: i64::from(b.person_limit),
            everyone_limit: i64::from(b.everyone_limit),
            month_start: b.month_start,
        });
        let result = self
            .pg
            .update(id, pg_budget, now, |row| {
                let mut req = from_row(row.clone())?;
                let Some(effects) = change(&mut req)? else {
                    return Ok(RowEffects::default());
                };
                canary.clone_from(&req.canary_id);
                let mut new_row = to_row(&req)?;
                new_row.screenshot = None;
                notified.clone_from(&effects.notify);
                *row = new_row;
                Ok(RowEffects {
                    write: true,
                    events: events_of(&effects.events),
                    notify: effects
                        .notify
                        .iter()
                        .map(|n| NewNotification {
                            kind: n.kind.as_str().to_owned(),
                            tenant_slug: n.tenant_slug.clone(),
                            email: n.email.clone(),
                        })
                        .collect(),
                    count_run: effects.count_run.map(str::to_owned),
                    give_back_run: effects.give_back_run,
                    drop_files: effects.drop_files,
                })
            })
            .await;
        let result = match result {
            Ok(r) => r,
            // The unique index on canary_id is the only constraint a valid change can break.
            Err(PgError::Db(e))
                if canary.is_some()
                    && e.as_database_error()
                        .is_some_and(|d| d.is_unique_violation()) =>
            {
                return Err(RequestsError::CanaryTaken);
            }
            Err(e) => return Err(unavailable(e)),
        };
        match result {
            PgUpdated::NotFound => Err(RequestsError::NotFound),
            PgUpdated::Rejected(e) => Err(e),
            PgUpdated::BudgetSpent(scope) => Err(RequestsError::BudgetSpent(scope)),
            PgUpdated::Done {
                row,
                written,
                dropped_canaries,
            } => Ok(Updated {
                row: from_row(row)?,
                written,
                dropped_canaries,
                notified: if written { notified } else { Vec::new() },
            }),
        }
    }

    async fn claim(
        &self,
        max_running: u32,
        stale_before: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Claimed, RequestsError> {
        let c = self
            .pg
            .claim(
                i64::from(max_running),
                stale_before,
                now,
                LOST_REASON,
                NotificationKind::NeedsYou.as_str(),
            )
            .await
            .map_err(unavailable)?;
        Ok(Claimed {
            lost: c.lost.into_iter().map(from_row).collect::<Result<_, _>>()?,
            started: c
                .started
                .into_iter()
                .map(from_row)
                .collect::<Result<_, _>>()?,
        })
    }

    async fn counts(
        &self,
        person: PersonId,
        month_start: DateTime<Utc>,
    ) -> Result<Counts, RequestsError> {
        let (p, e, r) = self
            .pg
            .counts(person, month_start)
            .await
            .map_err(unavailable)?;
        let n = |v: i64| u32::try_from(v).unwrap_or(u32::MAX);
        Ok(Counts {
            person: n(p),
            everyone: n(e),
            running: n(r),
        })
    }

    async fn runs_for_address(
        &self,
        tenant_slug: &str,
        email: &str,
        since: DateTime<Utc>,
    ) -> Result<u32, RequestsError> {
        let n = self
            .pg
            .runs_for_address(tenant_slug, email, since)
            .await
            .map_err(unavailable)?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    async fn events(&self, id: &str) -> Result<Vec<Event>, RequestsError> {
        self.pg
            .events(id)
            .await
            .map_err(unavailable)?
            .into_iter()
            .map(|e| {
                Ok(Event {
                    at: e.at,
                    kind: e.kind,
                    iteration: u32::try_from(e.iteration).map_err(|_| corrupt())?,
                    text: e.text,
                })
            })
            .collect()
    }

    async fn notifications(
        &self,
        tenant_slug: &str,
        email: &str,
        limit: usize,
    ) -> Result<(u32, Vec<Notification>), RequestsError> {
        let (unread, rows) = self
            .pg
            .notifications(tenant_slug, email, i64::try_from(limit).unwrap_or(50))
            .await
            .map_err(unavailable)?;
        Ok((
            u32::try_from(unread).unwrap_or(u32::MAX),
            rows.into_iter()
                .map(|n| Notification {
                    id: n.id,
                    kind: n.kind,
                    request_id: n.request_id,
                    title: n.title,
                    at: n.at,
                    read: n.read,
                })
                .collect(),
        ))
    }

    async fn mark_read(
        &self,
        tenant_slug: &str,
        email: &str,
        ids: Option<Vec<String>>,
        now: DateTime<Utc>,
    ) -> Result<u32, RequestsError> {
        let n = self
            .pg
            .mark_read(tenant_slug, email, ids.as_deref(), now)
            .await
            .map_err(unavailable)?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    async fn put_screenshot(
        &self,
        id: &str,
        which: &str,
        iteration: u32,
        png: Vec<u8>,
        now: DateTime<Utc>,
    ) -> Result<(), RequestsError> {
        self.pg
            .put_screenshot(
                id,
                which,
                i32::try_from(iteration).map_err(|_| corrupt())?,
                &png,
                now,
            )
            .await
            .map_err(unavailable)
    }

    async fn screenshot(
        &self,
        id: &str,
        which: &str,
    ) -> Result<Option<(u32, Vec<u8>)>, RequestsError> {
        Ok(self
            .pg
            .screenshot(id, which)
            .await
            .map_err(unavailable)?
            .and_then(|(n, png)| u32::try_from(n).ok().map(|n| (n, png))))
    }

    async fn screenshot_tries(
        &self,
        id: &str,
    ) -> Result<(Option<u32>, Option<u32>), RequestsError> {
        let (b, a) = self.pg.screenshot_tries(id).await.map_err(unavailable)?;
        Ok((
            b.and_then(|n| u32::try_from(n).ok()),
            a.and_then(|n| u32::try_from(n).ok()),
        ))
    }

    async fn add_canary(
        &self,
        canary_id: &str,
        request_id: &str,
        bytes: u64,
        now: DateTime<Utc>,
    ) -> Result<bool, RequestsError> {
        self.pg
            .add_canary(
                canary_id,
                request_id,
                i64::try_from(bytes).unwrap_or(i64::MAX),
                now,
            )
            .await
            .map_err(unavailable)
    }

    async fn canaries(&self) -> Result<Vec<StoredCanary>, RequestsError> {
        Ok(self
            .pg
            .canaries()
            .await
            .map_err(unavailable)?
            .into_iter()
            .map(|(canary_id, request_id, status)| StoredCanary {
                canary_id,
                request_id,
                status: status.as_deref().and_then(RequestStatus::parse),
            })
            .collect())
    }

    async fn delete_canary(&self, canary_id: &str) -> Result<(), RequestsError> {
        self.pg.delete_canary(canary_id).await.map_err(unavailable)
    }

    async fn take_shape_call(
        &self,
        tenant: TenantId,
        person: PersonId,
        limit: u32,
        day_start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool, RequestsError> {
        self.pg
            .take_shape_call(tenant, person, i64::from(limit), day_start, now)
            .await
            .map_err(unavailable)
    }

    async fn shape_calls(
        &self,
        person: PersonId,
        day_start: DateTime<Utc>,
    ) -> Result<u32, RequestsError> {
        let n = self
            .pg
            .shape_calls(person, day_start)
            .await
            .map_err(unavailable)?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    async fn erase_person(&self, tenant: TenantId, person: PersonId) -> Result<u64, RequestsError> {
        self.pg
            .erase_person(tenant, person, super::store::ERASED_NAME)
            .await
            .map_err(unavailable)
    }

    async fn move_address(
        &self,
        tenant_slug: &str,
        from: &str,
        to: &str,
    ) -> Result<(), RequestsError> {
        self.pg
            .move_address(tenant_slug, from, to)
            .await
            .map_err(unavailable)
    }

    async fn access_list(&self) -> Result<Vec<DevAccessRow>, RequestsError> {
        self.pg.access_list().await.map_err(unavailable)
    }

    async fn access_find(
        &self,
        tenant_slug: &str,
        email: &str,
    ) -> Result<Option<DevAccessRow>, RequestsError> {
        self.pg
            .access_find(tenant_slug, email)
            .await
            .map_err(unavailable)
    }

    async fn access_add(
        &self,
        entry: DevAccessRow,
        who: AccessActor,
    ) -> Result<AccessOutcome, RequestsError> {
        self.pg.access_add(&entry, &who).await.map_err(unavailable)
    }

    async fn access_update(
        &self,
        id: &str,
        role: Option<String>,
        runs: Option<Option<i32>>,
        who: AccessActor,
    ) -> Result<AccessOutcome, RequestsError> {
        self.pg
            .access_update(id, role.as_deref(), runs, &who)
            .await
            .map_err(unavailable)
    }

    async fn access_remove(
        &self,
        id: &str,
        who: AccessActor,
    ) -> Result<AccessOutcome, RequestsError> {
        self.pg.access_remove(id, &who).await.map_err(unavailable)
    }

    async fn access_changes(&self, limit: usize) -> Result<Vec<DevAccessChangeRow>, RequestsError> {
        self.pg
            .access_changes(i64::try_from(limit).unwrap_or(50))
            .await
            .map_err(unavailable)
    }
}
