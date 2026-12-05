//! Dev access and change requests (spec 0097, ADR 0015 layer 3, server side).
//!
//! Operator staff flagged in `KO_DEV_ACCESS` can file a change request from the live app; the
//! server hands it to the repository's CI (`workflow_dispatch`) and records what happened. The
//! flag grants nothing over tenant data. Everything here answers 404 to anyone without it, so
//! the feature does not show that it exists.
//!
//! - The flag is resolved at request time from the signed-in person's email in their tenant's
//!   graph and the tenant's slug, against the operator's list. Nothing a request carries can
//!   set it, and no stored role or group is consulted.
//! - A request is a record in a [`ChangeRequests`] store (operator data, not the tenant graph).
//!   Filing, dispatching, failing and cancelling each write one audit entry holding who, the
//!   request id and the status, never the text.
//! - Title, description and route are untrusted text. See [`GithubWorkflowDispatcher`].

mod access;
mod callback;
mod canary;
mod dispatch;
mod store;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRequestParts, Path};
use axum::http::header::CONTENT_LENGTH;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Extension, Json};
use base64::Engine;
use chrono::Duration;
use ko_auth::{Clock, SystemClock, random_token};
use ko_kernel::Person;
use ko_store::Ref;
use serde::Deserialize;
use serde_json::{Value, json};

pub use access::{DevAccess, DevAccessError};
pub use callback::{
    CallbackConfig, CallbackConfigError, MAX_AGE_SECONDS as CALLBACK_MAX_AGE_SECONDS,
    MAX_SKEW_SECONDS as CALLBACK_MAX_SKEW_SECONDS, MIN_SECRET_BYTES as CALLBACK_MIN_SECRET_BYTES,
    SIGNATURE_HEADER as CALLBACK_SIGNATURE_HEADER,
};
pub(crate) use canary::{Active as ActiveCanary, active as active_canary, active_for};
pub use canary::{COOKIE as CANARY_COOKIE, CanaryDir, CanaryDirError};
pub use dispatch::{
    ChangeDispatcher, DispatchConfigError, DispatchError, DispatchRequest,
    GithubWorkflowDispatcher, NoDispatcher,
};
pub use store::{
    ChangeRequest, ChangeRequests, MemoryRequests, RateWindow, Reported, RequestStatus,
    RequestsError, ResultReport, Screenshot,
};

use crate::audit;
use crate::auth::Authed;
use crate::error::ApiError;
use crate::{ApiExtras, ApiState};

type ApiResult<T> = Result<T, ApiError>;

/// Longest title, in characters.
pub const MAX_TITLE_CHARS: usize = 120;
/// Longest description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 8_000;
/// Longest route, in characters.
pub const MAX_ROUTE_CHARS: usize = 512;
/// Largest screenshot, decoded.
pub const MAX_SCREENSHOT_BYTES: usize = 2 * 1024 * 1024;
/// Requests one person may file per hour.
pub const MAX_REQUESTS_PER_HOUR: usize = 20;
/// Most requests one listing returns.
const LIST_LIMIT: usize = 100;
/// The whole body: a screenshot at the limit in base64 (4/3 of it), the text with JSON
/// escaping, and some slack.
const MAX_BODY: usize = MAX_SCREENSHOT_BYTES / 3 * 4 + 128 * 1024;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// What a host sets to turn dev access on. `Default` is nobody, no CI, a memory store and the
/// system clock, which is what `router()` uses.
#[derive(Clone)]
pub struct DevSettings {
    pub access: DevAccess,
    pub requests: Arc<dyn ChangeRequests>,
    pub dispatcher: Arc<dyn ChangeDispatcher>,
    /// Read for the hourly limit, the times on records and the age of a CI callback (tests move
    /// it).
    pub clock: Arc<dyn Clock>,
    /// The secret CI signs its result with, and the repository its pull requests are on
    /// (`KO_DEV_CALLBACK_SECRET`, spec 0100). `None`: the callback route is a 404.
    pub callback: Option<CallbackConfig>,
    /// The directory of canary UI bundles (`KO_UI_CANARY_DIR`, spec 0100). `None`: no canary.
    pub canary_dir: Option<CanaryDir>,
}

impl Default for DevSettings {
    fn default() -> Self {
        Self::new(DevAccess::none())
    }
}

impl std::fmt::Debug for DevSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevSettings")
            .field("access", &self.access)
            .field("dispatching", &self.dispatcher.configured())
            .field("callback", &self.callback.is_some())
            .field("canary", &self.canary_dir.is_some())
            .finish()
    }
}

impl DevSettings {
    pub fn new(access: DevAccess) -> Self {
        Self {
            access,
            requests: Arc::new(MemoryRequests::new()),
            dispatcher: Arc::new(NoDispatcher),
            clock: Arc::new(SystemClock),
            callback: None,
            canary_dir: None,
        }
    }

    pub fn with_dispatcher(mut self, dispatcher: Arc<dyn ChangeDispatcher>) -> Self {
        self.dispatcher = dispatcher;
        self
    }

    pub fn with_requests(mut self, requests: Arc<dyn ChangeRequests>) -> Self {
        self.requests = requests;
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_callback(mut self, callback: CallbackConfig) -> Self {
        self.callback = Some(callback);
        self
    }

    pub fn with_canary_dir(mut self, dir: CanaryDir) -> Self {
        self.canary_dir = Some(dir);
        self
    }
}

/// Whether the caller has dev access: their email in their tenant's graph, with the tenant's
/// slug, is on the operator's list.
pub(crate) async fn has_access(dev: &DevSettings, auth: &Authed) -> ApiResult<bool> {
    if dev.access.is_empty() {
        return Ok(false);
    }
    let ctx = auth.ctx();
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let person = view.record::<Person>(auth.identity.person.into()).await?;
    Ok(person
        .and_then(|p| p.value.email.clone())
        .is_some_and(|email| dev.access.allows(&auth.rt.tenant.slug, &email)))
}

/// A caller with dev access. Anyone else, signed in or not, is a 404 identical to an unknown
/// path (the only other answers are server errors).
struct DevAuthed(Authed);

impl FromRequestParts<ApiState> for DevAuthed {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &ApiState,
    ) -> Result<Self, Self::Rejection> {
        let extras = parts
            .extensions
            .get::<Arc<ApiExtras>>()
            .cloned()
            .ok_or_else(ApiError::not_found)?;
        if extras.dev.access.is_empty() {
            return Err(ApiError::not_found());
        }
        let auth = match Authed::from_request_parts(parts, state).await {
            Ok(auth) => auth,
            Err(e) if e.status.is_client_error() => return Err(ApiError::not_found()),
            Err(e) => return Err(e),
        };
        if !has_access(&extras.dev, &auth).await? {
            return Err(ApiError::not_found());
        }
        Ok(Self(auth))
    }
}

async fn not_found() -> ApiError {
    ApiError::not_found()
}

pub(crate) fn routes() -> Router<ApiState> {
    // A method that is not offered is a 404 too: a 405 would show the route exists.
    Router::new()
        .route("/v1/dev/requests", post(file).get(list).fallback(not_found))
        .route("/v1/dev/requests/{id}", get(get_one).fallback(not_found))
        .route(
            "/v1/dev/requests/{id}/cancel",
            post(cancel).fallback(not_found),
        )
        // Signed by CI, not by a person (spec 0100).
        .route(
            "/v1/dev/requests/{id}/result",
            post(callback::result).fallback(not_found),
        )
        .route(
            "/v1/dev/canary",
            post(canary::select)
                .delete(canary::clear)
                .fallback(not_found),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRequest {
    title: String,
    description: String,
    #[serde(default)]
    route: Option<String>,
    #[serde(default)]
    screenshot_png_base64: Option<String>,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request", message)
}

fn too_large(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", message)
}

/// Text from a person is kept exactly as sent (it must arrive in CI byte for byte); only an
/// empty value and a NUL (which a database cannot hold) are refused.
fn check_text(
    value: &str,
    max_chars: usize,
    required: bool,
    message: &'static str,
) -> ApiResult<()> {
    if (required && value.trim().is_empty())
        || value.chars().count() > max_chars
        || value.contains('\0')
    {
        return Err(invalid(message));
    }
    Ok(())
}

fn screenshot(encoded: &str) -> ApiResult<Screenshot> {
    // Standard base64 of N bytes is 4*ceil(N/3) characters: refuse by length before decoding.
    if encoded.len() > MAX_SCREENSHOT_BYTES.div_ceil(3) * 4 {
        return Err(too_large("the screenshot is larger than 2 MiB"));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|_| invalid("the screenshot is not valid base64"))?;
    if bytes.len() > MAX_SCREENSHOT_BYTES {
        return Err(too_large("the screenshot is larger than 2 MiB"));
    }
    if !bytes.starts_with(PNG_MAGIC) {
        return Err(invalid("the screenshot is not a PNG"));
    }
    Ok(Screenshot(Arc::new(bytes)))
}

/// What the person sees of a request. The screenshot itself is not returned.
fn view(r: &ChangeRequest) -> Value {
    json!({
        "id": r.id,
        "status": r.status,
        "title": r.title,
        "description": r.description,
        "route": r.route,
        "has_screenshot": r.screenshot.is_some(),
        "reason": r.reason,
        "branch": r.branch,
        "pull_request_url": r.pull_request_url,
        "canary_id": r.canary_id,
        "created_at": r.created_at,
        "updated_at": r.updated_at,
    })
}

fn store_error(e: RequestsError, now: chrono::DateTime<chrono::Utc>) -> ApiError {
    match e {
        RequestsError::RateLimited { retry_at } => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many change requests; try again later",
        )
        .with_details(json!({
            "retry_after_seconds": (retry_at - now).num_seconds().max(1),
        })),
        RequestsError::NotFound => ApiError::not_found(),
        RequestsError::WrongState(_) => ApiError::conflict(
            "not_cancellable",
            "the change request can no longer be cancelled",
        ),
        RequestsError::Unavailable => {
            tracing::error!("change request store unavailable");
            ApiError::internal()
        }
        RequestsError::CanaryTaken => ApiError::conflict(
            "canary_taken",
            "that canary id belongs to another change request",
        ),
    }
}

/// One audit entry for a state change: who (the caller), the request id and the status.
async fn ledger(auth: &Authed, event: &str, id: &str, status: RequestStatus) -> ApiResult<()> {
    audit::record(auth, event, json!({ "request_id": id, "status": status })).await
}

/// One audit entry for something that happened to a request without a person doing it (CI
/// reported a result): the actor is the system and `by` is null. Ids and states only.
async fn ledger_system(rt: &ko_worker::TenantRuntime, event: &str, detail: Value) -> ApiResult<()> {
    use std::collections::BTreeSet;

    use ko_graph::GraphError;
    use ko_kernel::{BranchName, Cause, Label, LabelSet, Node, NodeId, TypeName};
    use ko_store::StoreError;

    let internal = |what: &str, e: &dyn std::fmt::Display| {
        tracing::error!(error = %e, "{what}");
        ApiError::internal()
    };
    let sys = rt.system_ctx();
    let label = Label::new("internal").map_err(|e| internal("audit label", &e))?;
    let mut props = std::collections::BTreeMap::new();
    props.insert("action".to_owned(), json!(event));
    props.insert("by".to_owned(), Value::Null);
    props.insert("detail".to_owned(), detail);
    let message = format!("audit: {event}");
    for _ in 0..5 {
        let mut tx = rt.graph.tx(&sys, &BranchName::main()).await?;
        tx.put_node(Node {
            id: NodeId::new(),
            ty: TypeName::new(audit::AUDIT_TYPE),
            props: props.clone(),
            labels: LabelSet::from_labels([label.clone()]),
            scopes: BTreeSet::new(),
        })?;
        match tx
            .commit_at(
                Cause::System {
                    job: "dev_result".to_owned(),
                },
                &message,
                Vec::new(),
                chrono::Utc::now(),
            )
            .await
        {
            Err(GraphError::Store(StoreError::HeadMoved { .. })) => continue,
            other => {
                other?;
                return Ok(());
            }
        }
    }
    Err(internal("audit commit", &"head kept moving"))
}

/// `POST /v1/dev/requests`.
///
/// The request is dispatched inside this call, so the answer says how it went: `status` is
/// `queued` (nothing to dispatch to), `dispatched` or `failed`, and `dispatch` says which.
async fn file(
    DevAuthed(auth): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let dev = &extras.dev;
    let declared = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > MAX_BODY) {
        return Err(too_large("the request body is too large"));
    }
    let bytes = axum::body::to_bytes(body, MAX_BODY)
        .await
        .map_err(|_| too_large("the request body is too large"))?;
    let new: NewRequest = serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::bad_request("the body is not a valid change request"))?;

    check_text(
        &new.title,
        MAX_TITLE_CHARS,
        true,
        "the title must be 1 to 120 characters",
    )?;
    check_text(
        &new.description,
        MAX_DESCRIPTION_CHARS,
        true,
        "the description must be 1 to 8000 characters",
    )?;
    let route = new.route.filter(|r| !r.is_empty());
    if let Some(r) = &route {
        check_text(
            r,
            MAX_ROUTE_CHARS,
            false,
            "the route must be at most 512 characters",
        )?;
    }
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
    let request = ChangeRequest {
        id: id.clone(),
        tenant: auth.identity.tenant,
        person: auth.identity.person,
        title: new.title,
        description: new.description,
        route,
        screenshot,
        status: RequestStatus::Queued,
        reason: None,
        branch: None,
        pull_request_url: None,
        canary_id: None,
        created_at: now,
        updated_at: now,
    };
    let dispatch = DispatchRequest {
        request_id: id.clone(),
        title: request.title.clone(),
        description: request.description.clone(),
        route: request.route.clone(),
        requested_by: auth.identity.person,
    };
    let (tenant, person) = (request.tenant, request.person);
    dev.requests
        .insert(
            request,
            RateWindow {
                max: MAX_REQUESTS_PER_HOUR,
                span: Duration::hours(1),
                now,
            },
        )
        .await
        .map_err(|e| store_error(e, now))?;

    if let Err(e) = ledger(&auth, "dev_request.filed", &id, RequestStatus::Queued).await {
        // Not on the ledger, not carried out.
        let _ = dev
            .requests
            .transition(
                tenant,
                person,
                &id,
                &[RequestStatus::Queued],
                RequestStatus::Failed,
                Some("the request could not be recorded".to_owned()),
                dev.clock.now(),
            )
            .await;
        return Err(e);
    }

    if !dev.dispatcher.configured() {
        return Ok((
            StatusCode::CREATED,
            Json(json!({
                "id": id,
                "status": RequestStatus::Queued,
                "dispatch": "not_configured",
                "message": "dispatch is not configured; the request stays queued",
            })),
        ));
    }

    let (status, reason, outcome) = match dev.dispatcher.dispatch(&dispatch).await {
        Ok(()) => (RequestStatus::Dispatched, None, "dispatched"),
        Err(e) => (RequestStatus::Failed, Some(e.to_string()), "failed"),
    };
    // A request cancelled while it was being dispatched stays cancelled.
    match dev
        .requests
        .transition(
            tenant,
            person,
            &id,
            &[RequestStatus::Queued],
            status,
            reason.clone(),
            dev.clock.now(),
        )
        .await
    {
        Ok(_) => {
            let event = if status == RequestStatus::Failed {
                "dev_request.failed"
            } else {
                "dev_request.dispatched"
            };
            ledger(&auth, event, &id, status).await?;
        }
        Err(RequestsError::WrongState(_)) => {}
        Err(e) => return Err(store_error(e, now)),
    }
    let mut out = json!({ "id": id, "status": status, "dispatch": outcome });
    if let (Some(reason), Some(map)) = (reason, out.as_object_mut()) {
        map.insert("reason".to_owned(), json!(reason));
    }
    Ok((StatusCode::CREATED, Json(out)))
}

/// `GET /v1/dev/requests`: the caller's own, newest first.
async fn list(
    DevAuthed(auth): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
) -> ApiResult<Json<Value>> {
    let now = extras.dev.clock.now();
    let rows = extras
        .dev
        .requests
        .list(auth.identity.tenant, auth.identity.person, LIST_LIMIT)
        .await
        .map_err(|e| store_error(e, now))?;
    Ok(Json(
        json!({ "requests": rows.iter().map(view).collect::<Vec<_>>() }),
    ))
}

/// `GET /v1/dev/requests/{id}`: someone else's request is a 404.
async fn get_one(
    DevAuthed(auth): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let now = extras.dev.clock.now();
    let row = extras
        .dev
        .requests
        .get(auth.identity.tenant, auth.identity.person, &id)
        .await
        .map_err(|e| store_error(e, now))?;
    Ok(Json(view(&row)))
}

/// `POST /v1/dev/requests/{id}/cancel`: a queued or dispatched request of the caller's.
/// Cancelling marks the record; it does not stop a workflow run that already started (what CI
/// reports back, and honouring a cancel, is a later spec).
async fn cancel(
    DevAuthed(auth): DevAuthed,
    Extension(extras): Extension<Arc<ApiExtras>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let now = extras.dev.clock.now();
    let row = extras
        .dev
        .requests
        .transition(
            auth.identity.tenant,
            auth.identity.person,
            &id,
            &[RequestStatus::Queued, RequestStatus::Dispatched],
            RequestStatus::Cancelled,
            None,
            now,
        )
        .await
        .map_err(|e| store_error(e, now))?;
    ledger(&auth, "dev_request.cancelled", &row.id, row.status).await?;
    Ok(Json(view(&row)))
}
