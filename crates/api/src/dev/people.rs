//! The in-app access list (spec 0223, C9): operators (`KO_DEV_OPERATORS`) add, change and remove
//! shapers and engineers. Entries of `KO_DEV_ACCESS` are shown first and read only.
//!
//! Each change writes one `dev_access_changes` row in the same transaction as the change, and
//! one ledger event in the operator's own workspace holding the change id, the action and the
//! role, never an address.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use ko_auth::{normalize_email, random_token};
use ko_control_pg::{AccessActor, AccessOutcome, DevAccessChangeRow, DevAccessRow};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::access::{valid_email, valid_slug};
use super::{
    ApiResult, Caller, DevRole, DevSettings, MAX_SMALL_BODY, OperatorAuthed, month_start,
    parse_json, read_body, store_error,
};
use crate::audit;
use crate::auth::Authed;
use crate::error::ApiError;
use crate::{ApiExtras, ApiState};

const SERVER_SETTINGS: &str = "This person is listed in the server settings. Change them there.";

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request", message)
}

fn entry(row: &DevAccessRow, runs: u32) -> Value {
    json!({
        "id": row.id,
        "tenant_slug": row.tenant_slug,
        "email": row.email,
        "role": row.role,
        "monthly_runs": row.monthly_runs,
        "runs_this_month": runs,
        "source": "app",
        "added_at": row.added_at,
        "updated_at": row.updated_at,
    })
}

fn change_view(c: &DevAccessChangeRow) -> Value {
    json!({
        "id": c.id,
        "at": c.at,
        "by": c.by_email,
        "action": c.action,
        "tenant_slug": c.tenant_slug,
        "email": c.email,
        "role_before": c.role_before,
        "role": c.role,
        "monthly_runs_before": c.monthly_runs_before,
        "monthly_runs": c.monthly_runs,
    })
}

async fn runs(dev: &DevSettings, slug: &str, email: &str) -> ApiResult<u32> {
    let now = dev.clock.now();
    dev.requests
        .runs_for_address(slug, email, month_start(now))
        .await
        .map_err(|e| store_error(e, now))
}

fn actor(dev: &DevSettings, c: &Caller) -> AccessActor {
    AccessActor {
        by_email: c.email.clone(),
        by_tenant_slug: c.slug.clone(),
        at: dev.clock.now(),
    }
}

async fn ledger(auth: &Authed, event: &str, change: &DevAccessChangeRow) -> ApiResult<()> {
    audit::record(
        auth,
        event,
        json!({ "change_id": change.id, "action": change.action, "role": change.role }),
    )
    .await
}

/// `GET /v1/dev/access` (R16).
pub(super) async fn list(
    OperatorAuthed(_auth, c): OperatorAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    let now = dev.clock.now();
    let mut people = Vec::new();
    for (i, (slug, email)) in dev.access.entries().enumerate() {
        people.push(json!({
            "id": format!("env:{}", i + 1),
            "tenant_slug": slug,
            "email": email,
            "role": "engineer",
            "monthly_runs": null,
            "runs_this_month": runs(dev, slug, email).await?,
            "source": "server_settings",
            "added_at": null,
            "updated_at": null,
        }));
    }
    let mut rows = dev
        .requests
        .access_list()
        .await
        .map_err(|e| store_error(e, now))?;
    rows.sort_by(|a, b| (&a.tenant_slug, &a.email).cmp(&(&b.tenant_slug, &b.email)));
    for row in &rows {
        let n = runs(dev, &row.tenant_slug, &row.email).await?;
        people.push(entry(row, n));
    }
    let everyone = dev
        .requests
        .counts(c.person, month_start(now))
        .await
        .map_err(|e| store_error(e, now))?
        .everyone;
    Ok(Json(json!({
        "people": people,
        "default_monthly_runs": dev.limits.runs_per_person,
        "everyone_monthly_runs": dev.limits.runs_per_month,
        "everyone_used": everyone,
    })))
}

fn monthly_runs(v: &Value) -> ApiResult<Option<i32>> {
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => n
            .as_u64()
            .filter(|n| *n <= 1_000)
            .and_then(|n| i32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| invalid("monthly_runs must be a whole number from 0 to 1000, or null")),
        _ => Err(invalid(
            "monthly_runs must be a whole number from 0 to 1000, or null",
        )),
    }
}

fn role(v: &Value) -> ApiResult<DevRole> {
    v.as_str()
        .and_then(DevRole::parse)
        .ok_or_else(|| invalid("role must be shaper or engineer"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewEntry {
    tenant_slug: String,
    email: String,
    role: Value,
    #[serde(default)]
    monthly_runs: Option<Value>,
}

fn already_listed() -> ApiError {
    ApiError::conflict("already_listed", "this person is already on the list")
}

/// `POST /v1/dev/access` (R17).
pub(super) async fn add(
    State(state): State<ApiState>,
    OperatorAuthed(auth, c): OperatorAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let dev = &extras.dev;
    let bytes = read_body(&headers, body, MAX_SMALL_BODY).await?;
    let input: NewEntry = parse_json(&bytes)?;
    let slug = input.tenant_slug.trim().to_owned();
    let unknown = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unknown_workspace",
            "that workspace does not exist",
        )
    };
    if !valid_slug(&slug) {
        return Err(unknown());
    }
    let exists = state
        .runtime
        .registry()
        .by_slug(&slug)
        .await
        .map_err(|_| ApiError::internal())?
        .is_some();
    if !exists {
        return Err(unknown());
    }
    let email = normalize_email(&input.email);
    if !valid_email(&email) || email.len() > 320 {
        return Err(invalid("email is not an email address"));
    }
    let role = role(&input.role)?;
    let monthly = match &input.monthly_runs {
        None => None,
        Some(v) => monthly_runs(v)?,
    };
    if dev.access.allows(&slug, &email) {
        return Err(already_listed());
    }
    let now = dev.clock.now();
    let id = format!("da_{}", random_token(16).ok_or_else(ApiError::internal)?);
    let row = DevAccessRow {
        id,
        tenant_slug: slug,
        email,
        role: role.as_str().to_owned(),
        monthly_runs: monthly,
        added_at: now,
        updated_at: now,
    };
    match dev
        .requests
        .access_add(row, actor(dev, &c))
        .await
        .map_err(|e| store_error(e, now))?
    {
        AccessOutcome::Done {
            after: Some(after),
            change,
            ..
        } => {
            ledger(&auth, "dev_access.added", &change).await?;
            let n = runs(dev, &after.tenant_slug, &after.email).await?;
            Ok((StatusCode::CREATED, Json(entry(&after, n))))
        }
        AccessOutcome::AlreadyListed => Err(already_listed()),
        _ => Err(ApiError::internal()),
    }
}

fn from_settings() -> ApiError {
    ApiError::conflict("wrong_state", SERVER_SETTINGS)
}

/// `PATCH /v1/dev/access/{entry_id}` (R18): `{ role?, monthly_runs? }`; `null` runs is the
/// default.
pub(super) async fn change(
    OperatorAuthed(auth, c): OperatorAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(entry_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    if entry_id.starts_with("env:") {
        return Err(from_settings());
    }
    let bytes = read_body(&headers, body, MAX_SMALL_BODY).await?;
    let fields: Map<String, Value> = parse_json(&bytes)?;
    if fields
        .keys()
        .any(|k| !matches!(k.as_str(), "role" | "monthly_runs"))
    {
        return Err(ApiError::bad_request(
            "the body is not of the expected shape",
        ));
    }
    let new_role = fields
        .get("role")
        .map(role)
        .transpose()?
        .map(|r| r.as_str().to_owned());
    let runs_to = fields.get("monthly_runs").map(monthly_runs).transpose()?;
    let now = dev.clock.now();
    match dev
        .requests
        .access_update(&entry_id, new_role, runs_to, actor(dev, &c))
        .await
        .map_err(|e| store_error(e, now))?
    {
        AccessOutcome::Done {
            after: Some(after),
            change,
            ..
        } => {
            ledger(&auth, "dev_access.changed", &change).await?;
            let n = runs(dev, &after.tenant_slug, &after.email).await?;
            Ok(Json(entry(&after, n)))
        }
        AccessOutcome::Unchanged(row) => {
            let n = runs(dev, &row.tenant_slug, &row.email).await?;
            Ok(Json(entry(&row, n)))
        }
        _ => Err(ApiError::not_found()),
    }
}

/// `DELETE /v1/dev/access/{entry_id}` (R19).
pub(super) async fn remove(
    OperatorAuthed(auth, c): OperatorAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(entry_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    if entry_id.starts_with("env:") {
        return Err(from_settings());
    }
    let now = dev.clock.now();
    match dev
        .requests
        .access_remove(&entry_id, actor(dev, &c))
        .await
        .map_err(|e| store_error(e, now))?
    {
        AccessOutcome::Done { change, .. } => {
            ledger(&auth, "dev_access.removed", &change).await?;
            Ok(Json(json!({ "removed": true })))
        }
        _ => Err(ApiError::not_found()),
    }
}

#[derive(Deserialize)]
pub(super) struct AuditQuery {
    #[serde(default)]
    limit: Option<String>,
}

/// `GET /v1/dev/access/audit?limit=n` (R20): newest first, 1 to 200, default 50.
pub(super) async fn audit(
    OperatorAuthed(_auth, _c): OperatorAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    let limit = match q.limit.as_deref() {
        None => 50,
        Some(raw) => raw
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=200).contains(n))
            .ok_or_else(|| invalid("limit must be a whole number from 1 to 200"))?,
    };
    let now = dev.clock.now();
    let changes = dev
        .requests
        .access_changes(limit)
        .await
        .map_err(|e| store_error(e, now))?;
    Ok(Json(json!({
        "changes": changes.iter().map(change_view).collect::<Vec<_>>(),
    })))
}
