//! The person routes (C6 R1 to R15): filing, the shape step, approving, cancelling, the lane,
//! asking for a change, handing on, pictures and notifications.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use chrono::{DateTime, Duration, Utc};
use ko_auth::random_token;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::dispatch::DispatchAction;
use super::flow;
use super::shape::{self, PlanInput};
use super::store::{
    Budget, ChangeRequest, Effects, EventKind, Kind, Lane, RateWindow, RequestStatus,
    RequestsError, ShapeState,
};
use super::{
    ApiResult, Caller, DevAuthed, DevSettings, LIST_LIMIT, MAX_BODY, MAX_DESCRIPTION_CHARS,
    MAX_FOLLOW_UP_CHARS, MAX_ITERATION, MAX_REQUESTS_PER_HOUR, MAX_ROUTE_CHARS, MAX_SMALL_BODY,
    MAX_TITLE_CHARS, NOT_CONFIGURED_MESSAGE, READY_FAILED, check_text, day_start, invalid, ledger,
    month_start, next_month, parse_json, read_body, screenshot, store_error, wrong_state,
};
use crate::error::ApiError;
use crate::{ApiExtras, ApiState};

/// Builds counted this month and running now, for views and budgets.
async fn counts(dev: &DevSettings, c: &Caller) -> ApiResult<super::store::Counts> {
    let now = dev.clock.now();
    dev.requests
        .counts(c.person, month_start(now))
        .await
        .map_err(|e| store_error(e, now))
}

/// The caller's budget (C5).
async fn budget(dev: &DevSettings, c: &Caller) -> ApiResult<Value> {
    let now = dev.clock.now();
    let n = counts(dev, c).await?;
    let shapes = dev
        .requests
        .shape_calls(c.person, day_start(now))
        .await
        .map_err(|e| store_error(e, now))?;
    Ok(json!({
        "runs_used": n.person,
        "runs_limit": c.runs_limit(dev),
        "everyone_used": n.everyone,
        "everyone_limit": dev.limits.runs_per_month,
        "running": n.running,
        "max_running": dev.limits.max_running,
        "resets_at": next_month(now),
        "shapes_today": shapes,
        "shapes_limit": dev.limits.shapes_per_day,
    }))
}

/// The caps a build the caller asks for must stay under.
fn caps(dev: &DevSettings, c: &Caller) -> Budget {
    Budget {
        person_limit: c.runs_limit(dev),
        everyone_limit: dev.limits.runs_per_month,
        month_start: month_start(dev.clock.now()),
    }
}

/// What the person sees of a request (C4). The screenshot itself and the requester's address
/// are not returned.
async fn view(dev: &DevSettings, c: &Caller, r: &ChangeRequest, running: u32) -> ApiResult<Value> {
    let now = dev.clock.now();
    let waiting = match r.status {
        RequestStatus::Queued if !dev.dispatcher.configured() => json!("not_configured"),
        RequestStatus::Queued if running >= dev.limits.max_running => json!("slot"),
        _ => Value::Null,
    };
    let screenshots = match r.status {
        RequestStatus::Shaping
        | RequestStatus::Planned
        | RequestStatus::Merged
        | RequestStatus::Closed => Value::Null,
        _ => {
            let (before, after) = dev
                .requests
                .screenshot_tries(&r.id)
                .await
                .map_err(|e| store_error(e, now))?;
            match before.max(after) {
                None => Value::Null,
                Some(n) => json!({
                    "iteration": n,
                    "before": before == Some(n),
                    "after": after == Some(n),
                }),
            }
        }
    };
    let shape = r.shape.as_ref().map(|s| {
        let s = shape::effective(s, now);
        json!({
            "state": s.state,
            "questions": s.questions,
            "plan": s.plan,
            "rounds": s.rounds,
            "error": s.error,
        })
    });
    Ok(json!({
        "id": r.id,
        "status": r.status,
        "title": r.title,
        "description": r.description,
        "route": r.route,
        "has_screenshot": r.has_screenshot || r.screenshot.is_some(),
        "reason": r.reason,
        "branch": r.branch,
        "pull_request_url": r.pull_request_url,
        "canary_id": r.canary_id,
        "created_at": r.created_at,
        "updated_at": r.updated_at,
        "lane": r.lane,
        "iteration": r.iteration,
        "waiting": waiting,
        "run_url": r.run_url,
        "ci": r.ci,
        "mine": c.owns(r),
        "requested_by": { "tenant_slug": r.requester_slug, "name": r.requester_name },
        "kind": r.kind,
        "pointed": r.pointed,
        "shape": shape,
        "handoff": if r.handoff { json!("asked") } else { Value::Null },
        "screenshots": screenshots,
    }))
}

async fn view_now(dev: &DevSettings, c: &Caller, r: &ChangeRequest) -> ApiResult<Value> {
    let running = counts(dev, c).await?.running;
    view(dev, c, r, running).await
}

/// The caller's own request (anyone else's is a 404, as an unknown id).
async fn own(dev: &DevSettings, c: &Caller, id: &str) -> ApiResult<ChangeRequest> {
    let now = dev.clock.now();
    let r = dev
        .requests
        .get(id)
        .await
        .map_err(|e| store_error(e, now))?;
    if !c.owns(&r) {
        return Err(ApiError::not_found());
    }
    Ok(r)
}

/// The caller's own request, or any request for an engineer.
async fn readable(dev: &DevSettings, c: &Caller, id: &str) -> ApiResult<ChangeRequest> {
    let now = dev.clock.now();
    let r = dev
        .requests
        .get(id)
        .await
        .map_err(|e| store_error(e, now))?;
    if !c.owns(&r) && !c.engineer() {
        return Err(ApiError::not_found());
    }
    Ok(r)
}

/// Runs `change` on the caller's request and maps the store's refusals.
async fn change(
    dev: &DevSettings,
    id: &str,
    budget: Option<Budget>,
    f: &mut (dyn FnMut(&mut ChangeRequest) -> Result<Option<Effects>, RequestsError> + Send),
) -> ApiResult<super::store::Updated> {
    let now = dev.clock.now();
    dev.requests
        .update(id, budget, now, f)
        .await
        .map_err(|e| store_error(e, now))
}

/// Takes one assistant check for the caller, if there is an assistant. `Ok(false)`: the day's
/// checks are used up.
async fn take_check(dev: &DevSettings, c: &Caller) -> ApiResult<bool> {
    if dev.shaper.is_none() {
        return Ok(true);
    }
    let now = dev.clock.now();
    dev.requests
        .take_shape_call(
            c.tenant,
            c.person,
            dev.limits.shapes_per_day,
            day_start(now),
            now,
        )
        .await
        .map_err(|e| store_error(e, now))
}

fn shape_limit(now: DateTime<Utc>) -> ApiError {
    ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "shape_limit",
        "the checks for today are used up",
    )
    .with_details(json!({ "resets_at": day_start(now) + Duration::days(1) }))
}

// ---------------------------------------------------------------- R1 file

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRequest {
    title: String,
    description: String,
    #[serde(default)]
    route: Option<String>,
    #[serde(default)]
    screenshot_png_base64: Option<String>,
    #[serde(default)]
    kind: Option<Value>,
    #[serde(default)]
    pointed: Option<Value>,
}

fn parse_kind(v: &Value) -> ApiResult<Option<Kind>> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Kind::parse(s)
            .map(Some)
            .ok_or_else(|| invalid("kind must be words, looks, broken or idea")),
        _ => Err(invalid("kind must be words, looks, broken or idea")),
    }
}

fn check_title_description(title: &str, description: &str) -> ApiResult<()> {
    check_text(
        title,
        MAX_TITLE_CHARS,
        true,
        "the title must be 1 to 120 characters",
    )?;
    check_text(
        description,
        MAX_DESCRIPTION_CHARS,
        true,
        "the description must be 1 to 8000 characters",
    )
}

/// `POST /v1/dev/requests` (R1): stores the request and starts the shape step. Nothing is built
/// and no build is counted until the person approves the plan (R7).
pub(super) async fn file(
    DevAuthed(auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let dev = &extras.dev;
    let bytes = read_body(&headers, body, MAX_BODY).await?;
    let new: NewRequest = parse_json(&bytes)?;
    check_title_description(&new.title, &new.description)?;
    let route = new.route.filter(|r| !r.is_empty());
    if let Some(r) = &route {
        check_text(
            r,
            MAX_ROUTE_CHARS,
            false,
            "the route must be at most 512 characters",
        )?;
    }
    let kind = match &new.kind {
        Some(v) => parse_kind(v)?,
        None => None,
    };
    let pointed = match &new.pointed {
        None | Some(Value::Null) => None,
        Some(v) => Some(shape::parse_pointed(v).map_err(invalid)?),
    };
    let screenshot = match new.screenshot_png_base64.as_deref() {
        None | Some("") => None,
        Some(encoded) => Some(screenshot(encoded)?),
    };

    let internal = || {
        tracing::error!("no randomness for a change request id");
        ApiError::internal()
    };
    let id = format!("cr_{}", random_token(16).ok_or_else(internal)?);
    let now = dev.clock.now();
    let mut request = ChangeRequest {
        id: id.clone(),
        tenant: c.tenant,
        person: c.person,
        title: new.title,
        description: new.description,
        route,
        has_screenshot: screenshot.is_some(),
        screenshot,
        status: RequestStatus::Shaping,
        reason: None,
        branch: None,
        pull_request_url: None,
        canary_id: None,
        created_at: now,
        updated_at: now,
        lane: Lane::Ui,
        iteration: 1,
        run_url: None,
        ci: None,
        requester_name: if c.name.is_empty() {
            super::store::ERASED_NAME.to_owned()
        } else {
            c.name.clone()
        },
        requester_slug: c.slug.clone(),
        requester_email: c.email.clone(),
        dispatched_at: None,
        kind,
        pointed,
        shape: None,
        approved_at: None,
        handoff: false,
        follow_up: None,
    };
    // The filing limit comes first: a refused filing takes no check.
    let window = RateWindow {
        max: MAX_REQUESTS_PER_HOUR,
        span: Duration::hours(1),
        now,
    };
    let assistant = dev.shaper.is_some();
    let (status, shape, mut events) = shape::fresh(&request, assistant, true, 1, now);
    request.status = status;
    request.shape = Some(shape);
    events.insert(0, EventKind::Filed);
    dev.requests
        .insert(request, window, events)
        .await
        .map_err(|e| store_error(e, now))?;

    if let Err(e) = ledger(&auth, "dev_request.filed", &id, status).await {
        // Not on the ledger, not carried out.
        let mut fail = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
            row.status = RequestStatus::Cancelled;
            row.updated_at = now;
            Ok(Some(Effects::default()))
        };
        let _ = dev.requests.update(&id, None, now, &mut fail).await;
        return Err(e);
    }
    if assistant {
        start_check(dev, &c, &id).await?;
    }
    let row = dev
        .requests
        .get(&id)
        .await
        .map_err(|e| store_error(e, now))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "status": row.status,
            "dispatch": "not_yet",
            "request": view_now(dev, &c, &row).await?,
        })),
    ))
}

/// Takes a check and puts the request's current shape in thinking (spawning the model), or in
/// failed with the day's limit.
async fn start_check(dev: &DevSettings, c: &Caller, id: &str) -> ApiResult<()> {
    let taken = take_check(dev, c).await?;
    let now = dev.clock.now();
    let mut version = 0;
    let mut go = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        let Some(s) = row.shape.as_mut() else {
            return Ok(None);
        };
        if row.status != RequestStatus::Shaping {
            return Ok(None);
        }
        version = s.version;
        if taken {
            s.state = ShapeState::Thinking;
            s.error = None;
            s.started_at = Some(now);
            s.rounds = shape::round_of(s);
        } else {
            s.state = ShapeState::Failed;
            s.error = Some(shape::LIMIT.to_owned());
            s.started_at = None;
        }
        row.updated_at = now;
        Ok(Some(Effects::default()))
    };
    let u = change(dev, id, None, &mut go).await?;
    if u.written && taken {
        shape::spawn(dev, id, version);
    }
    Ok(())
}

// ---------------------------------------------------------------- R2, R3 read

#[derive(Deserialize)]
pub(super) struct ListQuery {
    #[serde(default)]
    scope: Option<String>,
}

/// `GET /v1/dev/requests?scope=mine|all` (R2): newest first, with the caller's budget. `all` is
/// for engineers (a shaper gets their own).
pub(super) async fn list(
    DevAuthed(_auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    let now = dev.clock.now();
    sweep(dev).await;
    let all = q.scope.as_deref() == Some("all") && c.engineer();
    let owner = (!all).then_some((c.tenant, c.person));
    let rows = dev
        .requests
        .list(owner, LIST_LIMIT)
        .await
        .map_err(|e| store_error(e, now))?;
    let running = counts(dev, &c).await?.running;
    let mut out = Vec::with_capacity(rows.len());
    for r in &rows {
        out.push(view(dev, &c, r, running).await?);
    }
    Ok(Json(
        json!({ "requests": out, "budget": budget(dev, &c).await? }),
    ))
}

/// Marks builds with no word for too long as lost (0220 rule 4), without starting any.
async fn sweep(dev: &DevSettings) {
    let now = dev.clock.now();
    let stale_before = now - Duration::minutes(dev.limits.stale_minutes);
    match dev.requests.claim(0, stale_before, now).await {
        Ok(claimed) => {
            for r in &claimed.lost {
                flow::mail(
                    dev,
                    r,
                    &flow::to_requester(r, super::store::NotificationKind::NeedsYou),
                )
                .await;
            }
        }
        Err(_) => tracing::error!("lost dev builds could not be looked at"),
    }
}

/// `GET /v1/dev/requests/{id}` (R3): with its events, oldest first.
pub(super) async fn get_one(
    DevAuthed(_auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    let now = dev.clock.now();
    sweep(dev).await;
    let r = readable(dev, &c, &id).await?;
    let events = dev
        .requests
        .events(&id)
        .await
        .map_err(|e| store_error(e, now))?;
    let mut v = view_now(dev, &c, &r).await?;
    if let Some(map) = v.as_object_mut() {
        map.insert(
            "events".to_owned(),
            Value::Array(
                events
                    .iter()
                    .map(|e| {
                        json!({ "at": e.at, "kind": e.kind, "iteration": e.iteration, "text": e.text })
                    })
                    .collect(),
            ),
        );
    }
    Ok(Json(v))
}

// ---------------------------------------------------------------- R4 to R7 the shape step

/// `PATCH /v1/dev/requests/{id}` (R4): replaces the given fields and starts the shape step
/// again. Only while `shaping` or `planned`.
pub(super) async fn edit(
    DevAuthed(auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    own(dev, &c, &id).await?;
    let bytes = read_body(&headers, body, MAX_SMALL_BODY).await?;
    let fields: Map<String, Value> = parse_json(&bytes)?;
    if fields
        .keys()
        .any(|k| !matches!(k.as_str(), "title" | "description" | "kind" | "pointed"))
    {
        return Err(ApiError::bad_request(
            "the body is not of the expected shape",
        ));
    }
    let text = |key: &str| -> ApiResult<Option<String>> {
        match fields.get(key) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(ApiError::bad_request(
                "the body is not of the expected shape",
            )),
        }
    };
    let title = text("title")?;
    let description = text("description")?;
    if let Some(t) = &title {
        check_text(
            t,
            MAX_TITLE_CHARS,
            true,
            "the title must be 1 to 120 characters",
        )?;
    }
    if let Some(d) = &description {
        check_text(
            d,
            MAX_DESCRIPTION_CHARS,
            true,
            "the description must be 1 to 8000 characters",
        )?;
    }
    let kind = fields.get("kind").map(parse_kind).transpose()?;
    let pointed = match fields.get("pointed") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => Some(Some(shape::parse_pointed(v).map_err(invalid)?)),
    };
    let assistant = dev.shaper.is_some();
    let now = dev.clock.now();
    let mut edit = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        if !matches!(row.status, RequestStatus::Shaping | RequestStatus::Planned) {
            return Err(RequestsError::WrongState(row.status));
        }
        if let Some(t) = &title {
            row.title.clone_from(t);
        }
        if let Some(d) = &description {
            row.description.clone_from(d);
        }
        if let Some(k) = kind {
            row.kind = k;
        }
        if let Some(p) = &pointed {
            row.pointed.clone_from(p);
        }
        let version = row.shape.as_ref().map_or(1, |s| s.version + 1);
        // With an assistant the check is taken right after (or the limit noted).
        let (status, shape, events) = shape::fresh(row, assistant, true, version, now);
        row.status = status;
        row.shape = Some(shape);
        row.approved_at = None;
        row.updated_at = now;
        Ok(Some(Effects {
            events: events.into_iter().map(|e| (e, None)).collect(),
            ..Effects::default()
        }))
    };
    let u = change(dev, &id, None, &mut edit).await?;
    ledger(&auth, "dev_request.edited", &id, u.row.status).await?;
    if assistant {
        start_check(dev, &c, &id).await?;
    }
    let row = own(dev, &c, &id).await?;
    Ok(Json(view_now(dev, &c, &row).await?))
}

/// `POST /v1/dev/requests/{id}/shape` (R5): the current round again, only when the check
/// failed. Without an assistant the plan is the person's own words.
pub(super) async fn shape_again(
    DevAuthed(_auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let dev = &extras.dev;
    let now = dev.clock.now();
    let r = own(dev, &c, &id).await?;
    let bytes = read_body(&headers, body, MAX_SMALL_BODY).await?;
    let _: Map<String, Value> = parse_json(&bytes)?;
    let failed = r.status == RequestStatus::Shaping
        && r.shape
            .as_ref()
            .is_some_and(|s| shape::effective(s, now).state == ShapeState::Failed);
    if !failed {
        return Err(wrong_state(r.status));
    }
    if dev.shaper.is_none() {
        let mut plan = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
            if row.status != RequestStatus::Shaping {
                return Err(RequestsError::WrongState(row.status));
            }
            let version = row.shape.as_ref().map_or(1, |s| s.version + 1);
            let (status, shape, events) = shape::fresh(row, false, false, version, now);
            row.status = status;
            row.shape = Some(shape);
            row.updated_at = now;
            Ok(Some(Effects {
                events: events.into_iter().map(|e| (e, None)).collect(),
                ..Effects::default()
            }))
        };
        let u = change(dev, &id, None, &mut plan).await?;
        return Ok((StatusCode::ACCEPTED, Json(view_now(dev, &c, &u.row).await?)));
    }
    if !take_check(dev, &c).await? {
        return Err(shape_limit(now));
    }
    let mut version = 0;
    let mut go = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        let status = row.status;
        let Some(s) = row.shape.as_mut() else {
            return Err(RequestsError::WrongState(status));
        };
        if status != RequestStatus::Shaping || shape::effective(s, now).state != ShapeState::Failed
        {
            return Err(RequestsError::WrongState(status));
        }
        s.version += 1;
        version = s.version;
        s.state = ShapeState::Thinking;
        s.error = None;
        s.started_at = Some(now);
        s.rounds = shape::round_of(s);
        row.updated_at = now;
        Ok(Some(Effects::default()))
    };
    let u = change(dev, &id, None, &mut go).await?;
    shape::spawn(dev, &id, version);
    Ok((StatusCode::ACCEPTED, Json(view_now(dev, &c, &u.row).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    id: String,
    answer: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answers {
    answers: Vec<Answer>,
}

/// `POST /v1/dev/requests/{id}/answers` (R6): stores the answers and starts round 2.
pub(super) async fn answers(
    DevAuthed(_auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let dev = &extras.dev;
    let now = dev.clock.now();
    let r = own(dev, &c, &id).await?;
    let bytes = read_body(&headers, body, MAX_SMALL_BODY).await?;
    let input: Answers = parse_json(&bytes)?;
    let answers: Vec<(String, String)> = input
        .answers
        .into_iter()
        .map(|a| (a.id, a.answer))
        .collect();
    let asking = r.status == RequestStatus::Shaping
        && r.shape
            .as_ref()
            .is_some_and(|s| s.state == ShapeState::Questions);
    if !asking {
        return Err(wrong_state(r.status));
    }
    // Checked before a check is taken: bad answers take nothing.
    if let Some(s) = r.shape.as_ref() {
        let mut probe = s.clone();
        shape::apply_answers(&mut probe, &answers).map_err(invalid)?;
    }
    let assistant = dev.shaper.is_some();
    if assistant && !take_check(dev, &c).await? {
        return Err(shape_limit(now));
    }
    let mut version = 0;
    let mut store = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        let status = row.status;
        let Some(s) = row.shape.as_mut() else {
            return Err(RequestsError::WrongState(status));
        };
        if status != RequestStatus::Shaping || s.state != ShapeState::Questions {
            return Err(RequestsError::WrongState(status));
        }
        shape::apply_answers(s, &answers).map_err(|_| RequestsError::WrongState(status))?;
        version = s.version;
        let mut effects = Effects::event(EventKind::Answered);
        if assistant {
            s.state = ShapeState::Thinking;
            s.started_at = Some(now);
            s.rounds = 2;
        } else {
            s.state = ShapeState::Plan;
            s.plan = Some(shape::own_words_plan(
                &row.title,
                &row.description,
                row.route.as_deref(),
            ));
            row.status = RequestStatus::Planned;
            effects.events.push((EventKind::PlanReady, None));
        }
        row.updated_at = now;
        Ok(Some(effects))
    };
    let u = change(dev, &id, None, &mut store).await?;
    if assistant {
        shape::spawn(dev, &id, version);
    }
    Ok((StatusCode::ACCEPTED, Json(view_now(dev, &c, &u.row).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approve {
    #[serde(default)]
    plan: Option<PlanInput>,
}

fn needs_engineer() -> ApiError {
    ApiError::conflict(
        "needs_engineer",
        "this needs changes beyond the app's screens; an engineer has to allow that first",
    )
}

/// The answer of a call that may start a build (C6 `DevFiled`), read after the pump.
async fn filed(dev: &DevSettings, c: &Caller, id: &str) -> ApiResult<Json<Value>> {
    let now = dev.clock.now();
    let row = dev
        .requests
        .get(id)
        .await
        .map_err(|e| store_error(e, now))?;
    let running = counts(dev, c).await?.running;
    let (dispatch, reason, message) = match row.status {
        RequestStatus::Dispatched => ("dispatched", None, None),
        RequestStatus::Failed => ("failed", row.reason.clone(), None),
        RequestStatus::Queued if !dev.dispatcher.configured() => {
            ("not_configured", None, Some(NOT_CONFIGURED_MESSAGE))
        }
        RequestStatus::Queued => ("waiting", None, None),
        RequestStatus::Shaping | RequestStatus::Planned => ("not_yet", None, None),
        // Reported on, or cancelled, meanwhile.
        _ => ("dispatched", None, None),
    };
    let mut out = json!({
        "id": row.id,
        "status": row.status,
        "dispatch": dispatch,
        "request": view(dev, c, &row, running).await?,
    });
    if let Some(map) = out.as_object_mut() {
        if let Some(r) = reason {
            map.insert("reason".to_owned(), json!(r));
        }
        if let Some(m) = message {
            map.insert("message".to_owned(), json!(m));
        }
    }
    Ok(Json(out))
}

/// `POST /v1/dev/requests/{id}/approve` (R7): the plan (possibly edited) is approved, a build
/// is counted within the caps, and the request waits for a slot or starts.
pub(super) async fn approve(
    State(state): State<ApiState>,
    DevAuthed(auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    own(dev, &c, &id).await?;
    let bytes = read_body(&headers, body, MAX_SMALL_BODY).await?;
    let input: Approve = parse_json(&bytes)?;
    if let Some(p) = &input.plan {
        shape::check_plan_lines(&p.summary, &p.will_change, &p.will_not_change, &p.screens)
            .map_err(invalid)?;
    }
    let now = dev.clock.now();
    let mut go = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        let status = row.status;
        if status != RequestStatus::Planned {
            return Err(RequestsError::WrongState(status));
        }
        let lane = row.lane;
        let Some(plan) = row.shape.as_mut().and_then(|s| s.plan.as_mut()) else {
            return Err(RequestsError::WrongState(status));
        };
        if plan.outside_ui && lane == Lane::Ui {
            return Err(RequestsError::Conflict {
                code: "needs_engineer",
                message: "this needs changes beyond the app's screens; an engineer has to allow that first",
            });
        }
        let mut effects = Effects::event(EventKind::Approved);
        if let Some(p) = &input.plan {
            plan.summary.clone_from(&p.summary);
            plan.will_change.clone_from(&p.will_change);
            plan.will_not_change.clone_from(&p.will_not_change);
            plan.screens.clone_from(&p.screens);
            plan.edited = true;
            effects.events.insert(0, (EventKind::PlanEdited, None));
        }
        row.status = RequestStatus::Queued;
        row.approved_at = Some(now);
        row.follow_up = None;
        row.reason = None;
        row.updated_at = now;
        effects.count_run = Some("build");
        Ok(Some(effects))
    };
    match dev
        .requests
        .update(&id, Some(caps(dev, &c)), now, &mut go)
        .await
    {
        Ok(_) => {}
        Err(RequestsError::Conflict {
            code: "needs_engineer",
            ..
        }) => return Err(needs_engineer()),
        Err(e) => return Err(store_error(e, now)),
    }
    ledger(&auth, "dev_request.approved", &id, RequestStatus::Queued).await?;
    flow::pump(&state, dev).await;
    filed(dev, &c, &id).await
}

// ---------------------------------------------------------------- R8, R9

/// `POST /v1/dev/requests/{id}/cancel` (R8): a request of the caller's that is being shaped,
/// planned, waiting or building. A build that had not started is given back. Cancelling marks
/// the record; it does not stop a workflow run that already started.
pub(super) async fn cancel(
    State(state): State<ApiState>,
    DevAuthed(auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    own(dev, &c, &id).await?;
    let now = dev.clock.now();
    let mut go = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        let give_back = match row.status {
            RequestStatus::Shaping | RequestStatus::Planned | RequestStatus::Dispatched => false,
            RequestStatus::Queued => true,
            other => return Err(RequestsError::WrongState(other)),
        };
        row.status = RequestStatus::Cancelled;
        row.dispatched_at = None;
        row.updated_at = now;
        Ok(Some(Effects {
            events: vec![(EventKind::Cancelled, None)],
            give_back_run: give_back,
            ..Effects::default()
        }))
    };
    let u = match dev.requests.update(&id, None, now, &mut go).await {
        Ok(u) => u,
        Err(RequestsError::WrongState(_)) => {
            return Err(ApiError::conflict(
                "not_cancellable",
                "the change request can no longer be cancelled",
            ));
        }
        Err(e) => return Err(store_error(e, now)),
    };
    ledger(&auth, "dev_request.cancelled", &id, u.row.status).await?;
    flow::pump(&state, dev).await;
    Ok(Json(view_now(dev, &c, &u.row).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LaneBody {
    lane: String,
}

/// `POST /v1/dev/requests/{id}/lane` (R9): an engineer, on any request that is not running or
/// finished.
pub(super) async fn lane(
    DevAuthed(auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    let r = readable(dev, &c, &id).await?;
    if !c.engineer() {
        // A shaper cannot see the control; the route is a 404 to them, like their others'.
        let _ = r;
        return Err(ApiError::not_found());
    }
    let bytes = read_body(&headers, body, MAX_SMALL_BODY).await?;
    let input: LaneBody = parse_json(&bytes)?;
    let lane = Lane::parse(&input.lane).ok_or_else(|| invalid("lane must be ui or wide"))?;
    let now = dev.clock.now();
    let mut go = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        if matches!(
            row.status,
            RequestStatus::Dispatched
                | RequestStatus::Merged
                | RequestStatus::Closed
                | RequestStatus::Cancelled
        ) {
            return Err(RequestsError::WrongState(row.status));
        }
        if row.lane == lane {
            return Ok(None);
        }
        row.lane = lane;
        row.updated_at = now;
        Ok(Some(Effects::event(match lane {
            Lane::Wide => EventKind::LaneWidened,
            Lane::Ui => EventKind::LaneNarrowed,
        })))
    };
    let u = change(dev, &id, None, &mut go).await?;
    if u.written {
        crate::audit::record(
            &auth,
            "dev_request.lane",
            json!({ "request_id": id, "lane": lane }),
        )
        .await?;
    }
    Ok(Json(view_now(dev, &c, &u.row).await?))
}

// ---------------------------------------------------------------- R10, R11 (spec 0222)

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revise {
    message: String,
}

/// `POST /v1/dev/requests/{id}/revise` (R10): "Ask for a change". A build is counted within the
/// caps; the next try is built on the request's branch (`revise`) or again (`build`).
pub(super) async fn revise(
    State(state): State<ApiState>,
    DevAuthed(auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    own(dev, &c, &id).await?;
    let bytes = read_body(&headers, body, MAX_SMALL_BODY).await?;
    let input: Revise = parse_json(&bytes)?;
    check_text(
        &input.message,
        MAX_FOLLOW_UP_CHARS,
        true,
        "the message must be 1 to 4000 characters",
    )?;
    let now = dev.clock.now();
    let mut iteration = 0;
    let mut go = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        let allowed = matches!(
            row.status,
            RequestStatus::Opened
                | RequestStatus::CheckFailed
                | RequestStatus::Refused
                | RequestStatus::Failed
        ) && !row.handoff
            && row.iteration < MAX_ITERATION;
        if !allowed {
            return Err(RequestsError::WrongState(row.status));
        }
        let outside = row
            .shape
            .as_ref()
            .and_then(|s| s.plan.as_ref())
            .is_some_and(|p| p.outside_ui);
        if outside && row.lane == Lane::Ui {
            return Err(RequestsError::Conflict {
                code: "needs_engineer",
                message: "this needs changes beyond the app's screens; an engineer has to allow that first",
            });
        }
        row.iteration += 1;
        iteration = row.iteration;
        row.canary_id = None;
        row.reason = None;
        row.follow_up = Some(input.message.clone());
        row.status = RequestStatus::Queued;
        row.dispatched_at = None;
        row.run_url = None;
        row.updated_at = now;
        Ok(Some(Effects {
            events: vec![(EventKind::ChangeAsked, Some(input.message.clone()))],
            count_run: Some(if row.branch.is_some() {
                "revise"
            } else {
                "build"
            }),
            ..Effects::default()
        }))
    };
    match dev
        .requests
        .update(&id, Some(caps(dev, &c)), now, &mut go)
        .await
    {
        Ok(_) => {}
        Err(RequestsError::Conflict {
            code: "needs_engineer",
            ..
        }) => return Err(needs_engineer()),
        Err(e) => return Err(store_error(e, now)),
    }
    crate::audit::record(
        &auth,
        "dev_request.revised",
        json!({ "request_id": id, "iteration": iteration }),
    )
    .await?;
    flow::pump(&state, dev).await;
    filed(dev, &c, &id).await
}

/// `POST /v1/dev/requests/{id}/looks-good` (R11): hands the pull request to an engineer
/// (`ready`; not a build, no cap).
pub(super) async fn looks_good(
    DevAuthed(auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    own(dev, &c, &id).await?;
    if !dev.dispatcher.configured() {
        return Err(ApiError::conflict(
            "not_configured",
            "handing to an engineer is not set up on this server",
        ));
    }
    let now = dev.clock.now();
    // Marked first, so a quick answer from CI finds it asked.
    let mut ask = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
        if !matches!(
            row.status,
            RequestStatus::Opened | RequestStatus::CheckFailed
        ) || row.handoff
        {
            return Err(RequestsError::WrongState(row.status));
        }
        row.handoff = true;
        row.reason = None;
        row.updated_at = now;
        Ok(Some(Effects::event(EventKind::LooksGood)))
    };
    let u = change(dev, &id, None, &mut ask).await?;
    ledger(&auth, "dev_request.looks_good", &id, u.row.status).await?;
    let request = flow::dispatch_request(&u.row, DispatchAction::Ready);
    let row = match dev.dispatcher.dispatch(&request).await {
        Ok(()) => u.row,
        Err(_) => {
            let mut back = |row: &mut ChangeRequest| -> Result<Option<Effects>, RequestsError> {
                if !row.handoff {
                    return Ok(None);
                }
                row.handoff = false;
                row.reason = Some(READY_FAILED.to_owned());
                row.updated_at = now;
                Ok(Some(Effects::default()))
            };
            change(dev, &id, None, &mut back).await?.row
        }
    };
    Ok(Json(view_now(dev, &c, &row).await?))
}

// ---------------------------------------------------------------- R12 pictures

/// `GET /v1/dev/requests/{id}/screenshots/{before|after}` (R12).
pub(super) async fn screenshot_file(
    DevAuthed(_auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path((id, which)): Path<(String, String)>,
) -> ApiResult<Response> {
    let dev = &extras.dev;
    if !matches!(which.as_str(), "before" | "after") {
        return Err(ApiError::not_found());
    }
    readable(dev, &c, &id).await?;
    let now = dev.clock.now();
    let (_, png) = dev
        .requests
        .screenshot(&id, &which)
        .await
        .map_err(|e| store_error(e, now))?
        .ok_or_else(ApiError::not_found)?;
    let mut response = png.into_response();
    let h = response.headers_mut();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("image/png"));
    h.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    Ok(response)
}

// ---------------------------------------------------------------- R14, R15 notifications

/// `GET /v1/dev/notifications` (R14): the caller's own, newest first, at most 50.
pub(super) async fn notifications(
    DevAuthed(_auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    let now = dev.clock.now();
    let (unread, items) = dev
        .requests
        .notifications(&c.slug, &c.email, 50)
        .await
        .map_err(|e| store_error(e, now))?;
    Ok(Json(json!({
        "unread": unread,
        "items": items.iter().map(|n| json!({
            "id": n.id,
            "kind": n.kind,
            "request_id": n.request_id,
            "title": n.title,
            "at": n.at,
            "read": n.read,
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MarkRead {
    #[serde(default)]
    ids: Option<Vec<String>>,
    #[serde(default)]
    all: Option<bool>,
}

/// `POST /v1/dev/notifications/read` (R15): `{ ids }` or `{ all: true }`.
pub(super) async fn mark_read(
    DevAuthed(_auth, c): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    let dev = &extras.dev;
    let bytes = read_body(&headers, body, MAX_SMALL_BODY).await?;
    let input: MarkRead = parse_json(&bytes)?;
    let ids = match (input.ids, input.all) {
        (Some(ids), None | Some(false)) if ids.len() <= 500 => Some(ids),
        (None, Some(true)) => None,
        _ => {
            return Err(ApiError::bad_request(
                "the body is not of the expected shape",
            ));
        }
    };
    let now = dev.clock.now();
    let unread = dev
        .requests
        .mark_read(&c.slug, &c.email, ids, now)
        .await
        .map_err(|e| store_error(e, now))?;
    Ok(Json(json!({ "unread": unread })))
}
