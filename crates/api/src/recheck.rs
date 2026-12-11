//! Looking again at saved statements for contradictions (spec 0199), admin only.
//!
//! `POST /v1/conflicts/recheck` starts a pass and `GET /v1/conflicts/recheck` says where it
//! stands. Thin: the runtime owns the pass (`ko_worker::TenantRuntime::start_recheck`, the batch
//! job in `ko-worker`), each handler authorizes and delegates; starting a pass leaves an audit entry, reading it does not. Numbers,
//! ids and times only; never a statement.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Extension, Json, Router};
use chrono::Utc;
use ko_conflict::recheck::{RecheckPass, RecheckStatus};
use ko_control::Metric;
use ko_worker::{DEFAULT_RECHECK_MODEL_CALLS, RecheckStart};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::audit;
use crate::auth::{ApiJson, Authed};
use crate::error::ApiError;
use crate::quota::{self, Use};
use crate::routes::spawn_worker;
use crate::skills::require_admin;
use crate::{ApiExtras, ApiState};

type ApiResult<T> = Result<T, ApiError>;

/// The largest ceiling a caller may ask for.
pub const MAX_MODEL_CALLS: u64 = 100_000;

/// Model tokens one conflict check is assumed to use (a request with twelve candidates and its
/// answer), to turn what is left of a daily token quota into a number of calls.
pub const TOKENS_PER_CHECK: u64 = 1_500;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new().route("/v1/conflicts/recheck", post(start).get(status))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct StartBody {
    max_model_calls: Option<u64>,
    /// Examine every statement again, not only what is new since the last pass.
    #[serde(default)]
    full: bool,
}

/// The ceiling when the caller names none: [`DEFAULT_RECHECK_MODEL_CALLS`] (500), or less when
/// the tenant has a daily token quota (`KO_QUOTA_TOKENS_PER_DAY`): what is left of today's tokens
/// at [`TOKENS_PER_CHECK`] a call. The pass is metered like any model use, so it can never go
/// past the quota anyway; this makes it stop, and say so, before the quota refuses it midway.
async fn default_ceiling(state: &ApiState, extras: &ApiExtras, auth: &Authed) -> u64 {
    let Some(limit) = extras.quotas.tokens_per_day else {
        return DEFAULT_RECHECK_MODEL_CALLS;
    };
    let now = Utc::now();
    let from = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map_or(now, |t| t.and_utc());
    let totals = state
        .runtime
        .meter()
        .totals(auth.rt.tenant.id, from, from + chrono::Duration::days(1))
        .await;
    let get = |m: Metric| totals.get(&m).copied().unwrap_or(0);
    let used = get(Metric::InputTokens).saturating_add(get(Metric::OutputTokens));
    (limit.saturating_sub(used) / TOKENS_PER_CHECK).clamp(1, DEFAULT_RECHECK_MODEL_CALLS)
}

fn pass_json(pass: Option<&RecheckPass>) -> Value {
    let Some(p) = pass else {
        return json!({
            "status": RecheckStatus::Idle.as_str(),
            "pass": null,
            "statements_checked": 0,
            "statements_total": 0,
            "model_calls": 0,
            "max_model_calls": null,
            "conflicts_found": 0,
            "contradictions_found": 0,
            "full": false,
            "statements_unchecked": 0,
            "started_at": null,
            "finished_at": null,
        });
    };
    json!({
        "status": p.status.as_str(),
        "pass": p.id,
        "statements_checked": p.checked,
        "statements_total": p.total,
        "model_calls": p.model_calls,
        "max_model_calls": p.max_model_calls,
        // Conflicts the pass opened; a contradiction that joined a conflict already open is in
        // `contradictions_found` only.
        "conflicts_found": p.conflicts_opened,
        "contradictions_found": p.contradictions,
        "full": p.full,
        // Statements the model gave no usable answer for; the next pass looks at them again.
        "statements_unchecked": p.unchecked,
        "started_at": p.started_at.to_rfc3339(),
        "finished_at": p.finished_at.map(|t| t.to_rfc3339()),
    })
}

/// `POST /v1/conflicts/recheck` `{ "max_model_calls"?: n, "full"?: bool }`: starts a pass over what is
/// new since the last one and what it did not reach (`full`: every statement). 202 with the pass id and its ceiling; 409 `recheck_running` while one is
/// running; 400 for a ceiling of 0 or over [`MAX_MODEL_CALLS`]; 429 when the daily token quota
/// is spent. Admin. A pass that stopped with its process is carried on (`resumed: true`).
async fn start(
    State(state): State<ApiState>,
    Extension(extras): Extension<Arc<ApiExtras>>,
    auth: Authed,
    ApiJson(body): ApiJson<StartBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_admin(&auth).await?;
    if let Some(n) = body.max_model_calls
        && !(1..=MAX_MODEL_CALLS).contains(&n)
    {
        return Err(ApiError::bad_request(format!(
            "max_model_calls must be between 1 and {MAX_MODEL_CALLS}"
        )));
    }
    quota::enforce(&state, &extras, &auth, Use::ModelCall).await?;
    let ceiling = match body.max_model_calls {
        Some(n) => n,
        None => default_ceiling(&state, &extras, &auth).await,
    };
    let started = auth
        .rt
        .start_recheck(&auth.ctx(), Some(ceiling), body.full, Utc::now())
        .await?;
    let (pass, resumed) = match started {
        RecheckStart::AlreadyRunning(pass) => {
            return Err(ApiError::conflict(
                "recheck_running",
                "a re-check pass is already running",
            )
            .with_details(json!({ "pass": pass.id })));
        }
        RecheckStart::Started(pass) => (pass, false),
        RecheckStart::Resumed(pass) => (pass, true),
    };
    audit::record(
        &auth,
        "conflict_recheck_start",
        json!({
            "pass": pass.id,
            "max_model_calls": pass.max_model_calls,
            "statements_total": pass.total,
            "full": pass.full,
            "resumed": resumed,
        }),
    )
    .await?;
    // The pass is long: answer 202 now and let the queue work it (an inline worker would
    // otherwise run the whole pass inside this request).
    spawn_worker(&state);
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "pass": pass.id,
            "status": RecheckStatus::Running.as_str(),
            "statements_total": pass.total,
            "max_model_calls": pass.max_model_calls,
            "full": pass.full,
            "resumed": resumed,
        })),
    ))
}

/// `GET /v1/conflicts/recheck`: the latest pass. `status` is `idle` (none was ever started),
/// `running`, `done`, `stopped_at_cap` or `failed`; with the statements checked and the total,
/// the model calls used and their ceiling, the conflicts found and the start and finish times.
/// Admin. A read: it writes nothing (no audit entry, no commit), so a page may poll it.
async fn status(auth: Authed) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let pass = auth.rt.recheck_status(&auth.ctx()).await?;
    Ok(Json(pass_json(pass.as_ref())))
}
