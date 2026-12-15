//! Dev access and change requests (specs 0097, 0100, 0220 to 0223; ADR 0015 layer 3, server
//! side).
//!
//! Engineers (`KO_DEV_ACCESS`, or the in-app list) and shapers (the in-app list) can describe a
//! change to the live app. The request is shaped into a plan (by an assistant when
//! `KO_DEV_SHAPING=on`, else from the person's own words), the person approves the plan, and the
//! server hands it to the repository's CI (`workflow_dispatch`) within monthly caps and a limit
//! of builds at once. CI reports back (signed); the person tries the result, asks for changes, or
//! hands it to an engineer. Access grants nothing over tenant data. Everything here answers 404
//! to anyone without it, so the feature does not show that it exists.
//!
//! - Access is resolved at request time from the signed-in person's email in their tenant's
//!   graph and the tenant's slug: `KO_DEV_ACCESS` (engineer), else the in-app list (its role).
//!   Nothing a request carries can set it. Operators (`KO_DEV_OPERATORS`) edit the in-app list;
//!   that grants no dev access by itself.
//! - A request is a record in a [`ChangeRequests`] store (operator data, not the tenant graph).
//!   Each state change a person makes writes one audit entry holding who, the request id and
//!   the status, never the text.
//! - Title, description, route, plan, follow-up and pointed element are untrusted text. See
//!   [`GithubWorkflowDispatcher`] and `scripts/dev/`.

mod access;
mod callback;
mod canary;
mod dispatch;
mod flow;
mod github_app;
mod people;
mod pg;
mod requests;
mod shape;
mod store;
mod upload;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::FromRequestParts;
use axum::http::header::CONTENT_LENGTH;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post, put};
use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use ko_auth::{Clock, Mailer, SystemClock, normalize_email};
use ko_kernel::{Person, PersonId, TenantId};
use ko_models::ChatModel;
use ko_store::Ref;
use serde::de::DeserializeOwned;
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
    ChangeDispatcher, DispatchAction, DispatchConfigError, DispatchError, DispatchRequest,
    GithubWorkflowDispatcher, NoDispatcher,
};
pub use github_app::GithubApp;
pub use pg::PgChangeRequests;
pub use shape::{SCREEN_MAP, shape_system_prompt};
pub use store::{
    Budget, ChangeRequest, ChangeRequests, CiStart, Confidence, Effects, Event, EventKind, Kind,
    Lane, MemoryRequests, Notification, NotificationKind, Notify, Plan, Pointed, Question,
    RateWindow, Reported, RequestStatus, RequestsError, ResultReport, Screenshot, Shape,
    ShapeState, Theme, Viewport,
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
/// Longest "Ask for a change" message, in characters (spec 0222).
pub const MAX_FOLLOW_UP_CHARS: usize = 4_000;
/// Highest try of one request.
pub const MAX_ITERATION: u32 = 99;
/// Most requests one listing returns.
const LIST_LIMIT: usize = 100;
/// The whole body of a filing: a screenshot at the limit in base64 (4/3 of it), the text with
/// JSON escaping, and some slack.
const MAX_BODY: usize = MAX_SCREENSHOT_BYTES / 3 * 4 + 128 * 1024;
/// The body of any other person route.
const MAX_SMALL_BODY: usize = 128 * 1024;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Text written when a dispatch fails (C3); the HTTP status stays in the ledger only.
pub const DISPATCH_FAILED: &str =
    "The build could not be started. An engineer needs to check the setup.";
/// Text written when "Looks good" could not be handed on (C3).
pub const READY_FAILED: &str = "It could not be handed to an engineer. Try again.";
/// The answer's message when nothing can build (C6 `not_configured`).
pub const NOT_CONFIGURED_MESSAGE: &str =
    "Your request is saved. Building is not set up on this server yet, so nobody is working on it.";

/// Limits and budgets from the environment (C11). `Default` is the documented defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DevLimits {
    /// Builds at once, 1 to 5 (`KO_DEV_MAX_RUNNING`, default 1).
    pub max_running: u32,
    /// Builds per person per calendar month (`KO_DEV_RUNS_PER_PERSON_MONTH`, default 10).
    pub runs_per_person: u32,
    /// Builds for everyone per calendar month (`KO_DEV_RUNS_PER_MONTH`, default 40).
    pub runs_per_month: u32,
    /// A build with no word for this long is lost (`KO_DEV_RUN_STALE_MINUTES`, default 240).
    pub stale_minutes: i64,
    /// Assistant checks per person per day (`KO_DEV_SHAPES_PER_PERSON_DAY`, default 30).
    pub shapes_per_day: u32,
    /// Bundles kept in the canary directory (`KO_DEV_CANARY_KEEP`, default 10).
    pub canary_keep: usize,
    /// Megabytes the canary directory's volume keeps free (`KO_MIN_FREE_MB`, default 300).
    pub min_free_mb: u64,
}

impl Default for DevLimits {
    fn default() -> Self {
        Self {
            max_running: 1,
            runs_per_person: 10,
            runs_per_month: 40,
            stale_minutes: 240,
            shapes_per_day: 30,
            canary_keep: 10,
            min_free_mb: 300,
        }
    }
}

/// Reads the free bytes of the volume holding a path (`None`: unknown, the write goes ahead).
pub type FreeSpace = ko_files::FreeSpaceProbe;

/// What a host sets to turn dev access on. `Default` is nobody, no CI, no assistant, a memory
/// store and the system clock, which is what `router()` uses.
#[derive(Clone)]
pub struct DevSettings {
    /// Engineers (`KO_DEV_ACCESS`).
    pub access: DevAccess,
    /// Who edits the in-app access list (`KO_DEV_OPERATORS`).
    pub operators: DevAccess,
    pub requests: Arc<dyn ChangeRequests>,
    pub dispatcher: Arc<dyn ChangeDispatcher>,
    /// Read for the limits, the times on records and the age of a CI callback (tests move it).
    pub clock: Arc<dyn Clock>,
    /// The secret CI signs with, and the repository its pull requests are on
    /// (`KO_DEV_CALLBACK_SECRET`, spec 0100). `None`: the CI routes are a 404.
    pub callback: Option<CallbackConfig>,
    /// The directory of canary UI bundles (`KO_UI_CANARY_DIR`, spec 0100). `None`: no canary.
    pub canary_dir: Option<CanaryDir>,
    /// The model that shapes requests (`KO_DEV_SHAPING=on`, spec 0221). `None`: the plan is the
    /// person's own words and nothing is sent to a model.
    pub shaper: Option<Arc<dyn ChatModel>>,
    pub limits: DevLimits,
    /// Mails notifications (the sign-in mailer, spec 0222). `None`: no mail.
    pub mailer: Option<Arc<dyn Mailer>>,
    /// The server's public origin, for links in mail (`KO_PUBLIC_URL`).
    pub public_url: Option<String>,
    /// Free space of the canary directory's volume.
    pub free_space: FreeSpace,
    /// Whether waiting builds were looked at since this process started.
    started: Arc<AtomicBool>,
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
            .field("operators", &self.operators)
            .field("dispatching", &self.dispatcher.configured())
            .field("callback", &self.callback.is_some())
            .field("canary", &self.canary_dir.is_some())
            .field("shaping", &self.shaper.is_some())
            .field("limits", &self.limits)
            .field("mail", &self.mailer.is_some())
            .field("persistent", &self.requests.persistent())
            .finish()
    }
}

/// `fs4`'s free space of the nearest existing directory.
fn statvfs_probe() -> FreeSpace {
    Arc::new(|path: &std::path::Path| {
        let mut at = Some(path);
        while let Some(p) = at {
            if p.is_dir() {
                return fs4::available_space(p).ok();
            }
            at = p.parent();
        }
        None
    })
}

impl DevSettings {
    pub fn new(access: DevAccess) -> Self {
        Self {
            access,
            operators: DevAccess::none(),
            requests: Arc::new(MemoryRequests::new()),
            dispatcher: Arc::new(NoDispatcher),
            clock: Arc::new(SystemClock),
            callback: None,
            canary_dir: None,
            shaper: None,
            limits: DevLimits::default(),
            mailer: None,
            public_url: None,
            free_space: statvfs_probe(),
            started: Arc::new(AtomicBool::new(false)),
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

    pub fn with_operators(mut self, operators: DevAccess) -> Self {
        self.operators = operators;
        self
    }

    /// Turns the assistant on: the plan is made by this model (spec 0221).
    pub fn with_shaper(mut self, shaper: Arc<dyn ChatModel>) -> Self {
        self.shaper = Some(shaper);
        self
    }

    pub fn with_limits(mut self, limits: DevLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Mails each notification, with links to `public_url`.
    pub fn with_mailer(mut self, mailer: Arc<dyn Mailer>, public_url: &str) -> Self {
        self.mailer = Some(mailer);
        self.public_url = Some(public_url.trim_end_matches('/').to_owned());
        self
    }

    pub fn with_free_space(mut self, probe: FreeSpace) -> Self {
        self.free_space = probe;
        self
    }
}

/// A role in the dev feature (C1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevRole {
    Shaper,
    Engineer,
}

impl DevRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shaper => "shaper",
            Self::Engineer => "engineer",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "shaper" => Some(Self::Shaper),
            "engineer" => Some(Self::Engineer),
            _ => None,
        }
    }
}

/// Who the caller is to this feature, resolved at request time.
#[derive(Debug, Clone)]
pub(crate) struct Caller {
    pub role: Option<DevRole>,
    pub operator: bool,
    /// Normalised; empty when the person has none.
    pub email: String,
    pub name: String,
    pub slug: String,
    pub tenant: TenantId,
    pub person: PersonId,
    /// The in-app list's own monthly builds for them (`None`: the default).
    pub monthly_runs: Option<u32>,
}

impl Caller {
    pub fn engineer(&self) -> bool {
        self.role == Some(DevRole::Engineer)
    }

    /// Whether `r` was filed by the caller.
    pub fn owns(&self, r: &ChangeRequest) -> bool {
        r.tenant == self.tenant && r.person == self.person
    }

    pub fn runs_limit(&self, dev: &DevSettings) -> u32 {
        self.monthly_runs.unwrap_or(dev.limits.runs_per_person)
    }
}

/// Resolves the caller's role and operator flag: their email in their tenant's graph with the
/// tenant's slug, against `KO_DEV_ACCESS` (engineer), the in-app list (its role) and
/// `KO_DEV_OPERATORS`.
pub(crate) async fn caller(dev: &DevSettings, auth: &Authed) -> ApiResult<Caller> {
    let ctx = auth.ctx();
    let view = auth.rt.graph.view(&ctx, &Ref::main()).await?;
    let person = view.record::<Person>(auth.identity.person.into()).await?;
    let (email, name) = person
        .map(|p| {
            (
                p.value
                    .email
                    .as_deref()
                    .map(normalize_email)
                    .unwrap_or_default(),
                p.value.display_name.trim().to_owned(),
            )
        })
        .unwrap_or_default();
    let slug = auth.rt.tenant.slug.clone();
    let mut out = Caller {
        role: None,
        operator: false,
        email,
        name,
        slug,
        tenant: auth.identity.tenant,
        person: auth.identity.person,
        monthly_runs: None,
    };
    if out.email.is_empty() {
        return Ok(out);
    }
    out.operator = dev.operators.allows(&out.slug, &out.email);
    if dev.access.allows(&out.slug, &out.email) {
        out.role = Some(DevRole::Engineer);
        return Ok(out);
    }
    if let Some(row) = dev
        .requests
        .access_find(&out.slug, &out.email)
        .await
        .map_err(|e| store_error(e, dev.clock.now()))?
    {
        out.role = DevRole::parse(&row.role);
        out.monthly_runs = row.monthly_runs.and_then(|n| u32::try_from(n).ok());
    }
    Ok(out)
}

/// Whether the caller has dev access (either role).
pub(crate) async fn has_access(dev: &DevSettings, auth: &Authed) -> ApiResult<bool> {
    Ok(caller(dev, auth).await?.role.is_some())
}

/// What `GET /v1/me` says about the feature (C6): access, role, operator flag, unread count.
pub(crate) async fn me_fields(
    state: &ApiState,
    dev: &DevSettings,
    auth: &Authed,
) -> ApiResult<(bool, Value)> {
    let c = caller(dev, auth).await?;
    if c.role.is_some() || c.operator {
        started(state, dev).await;
    }
    let unread = if c.role.is_some() {
        dev.requests
            .notifications(&c.slug, &c.email, 0)
            .await
            .map(|(n, _)| n)
            .unwrap_or(0)
    } else {
        0
    };
    Ok((
        c.role.is_some(),
        json!({
            "dev_role": c.role.map(DevRole::as_str),
            "dev_operator": c.operator,
            "dev_unread": unread,
        }),
    ))
}

/// Erasing a person (lead's decision for wave 116): their name and address on their change
/// requests are blanked and their notifications deleted. The requests themselves stay (operator
/// records of what was built). Returns the requests changed.
pub async fn erase_requester(
    dev: &DevSettings,
    tenant: TenantId,
    person: PersonId,
) -> Result<u64, RequestsError> {
    dev.requests.erase_person(tenant, person).await
}

/// Waiting builds are looked at once after start (0220 rule 3), on the first dev call.
async fn started(state: &ApiState, dev: &DevSettings) {
    if !dev.started.swap(true, Ordering::SeqCst) {
        if !dev.requests.persistent() {
            tracing::warn!(
                "change requests are kept in memory and are lost on a restart (set KO_DATABASE_URL)"
            );
        }
        flow::pump(state, dev).await;
    }
}

/// A caller with dev access. Anyone else, signed in or not, is a 404 identical to an unknown
/// path (the only other answers are server errors).
pub(crate) struct DevAuthed(pub Authed, pub Caller);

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
        let auth = match Authed::from_request_parts(parts, state).await {
            Ok(auth) => auth,
            Err(e) if e.status.is_client_error() => return Err(ApiError::not_found()),
            Err(e) => return Err(e),
        };
        let c = caller(&extras.dev, &auth).await?;
        if c.role.is_none() {
            return Err(ApiError::not_found());
        }
        started(state, &extras.dev).await;
        Ok(Self(auth, c))
    }
}

/// An operator (`KO_DEV_OPERATORS`). Anyone else is a 404.
pub(crate) struct OperatorAuthed(pub Authed, pub Caller);

impl FromRequestParts<ApiState> for OperatorAuthed {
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
        if extras.dev.operators.is_empty() {
            return Err(ApiError::not_found());
        }
        let auth = match Authed::from_request_parts(parts, state).await {
            Ok(auth) => auth,
            Err(e) if e.status.is_client_error() => return Err(ApiError::not_found()),
            Err(e) => return Err(e),
        };
        let c = caller(&extras.dev, &auth).await?;
        if !c.operator {
            return Err(ApiError::not_found());
        }
        Ok(Self(auth, c))
    }
}

async fn not_found() -> ApiError {
    ApiError::not_found()
}

pub(crate) fn routes() -> Router<ApiState> {
    use requests as r;
    // A method that is not offered is a 404 too: a 405 would show the route exists.
    Router::new()
        .route(
            "/v1/dev/requests",
            post(r::file).get(r::list).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}",
            get(r::get_one).patch(r::edit).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}/shape",
            post(r::shape_again).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}/answers",
            post(r::answers).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}/approve",
            post(r::approve).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}/cancel",
            post(r::cancel).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}/lane",
            post(r::lane).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}/revise",
            post(r::revise).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}/looks-good",
            post(r::looks_good).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}/screenshots/{which}",
            get(r::screenshot_file).fallback(not_found),
        )
        .route(
            "/v1/dev/notifications",
            get(r::notifications).fallback(not_found),
        )
        .route(
            "/v1/dev/notifications/read",
            post(r::mark_read).fallback(not_found),
        )
        .route(
            "/v1/dev/access",
            get(people::list).post(people::add).fallback(not_found),
        )
        .route(
            "/v1/dev/access/audit",
            get(people::audit).fallback(not_found),
        )
        .route(
            "/v1/dev/access/{entry_id}",
            axum::routing::patch(people::change)
                .delete(people::remove)
                .fallback(not_found),
        )
        // Signed by CI, not by a person (spec 0100, 0222).
        .route(
            "/v1/dev/requests/{id}/result",
            post(callback::result).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}/canary/{canary_id}",
            put(upload::bundle).fallback(not_found),
        )
        .route(
            "/v1/dev/requests/{id}/iterations/{n}/screenshots/{which}",
            put(upload::screenshot).fallback(not_found),
        )
        .route(
            "/v1/dev/canary",
            post(canary::select)
                .delete(canary::clear)
                .fallback(not_found),
        )
}

// ---------------------------------------------------------------- shared helpers

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request", message)
}

fn too_large(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", message)
}

fn wrong_state(status: RequestStatus) -> ApiError {
    ApiError::conflict(
        "wrong_state",
        "the change request cannot do that in its current state",
    )
    .with_details(json!({ "status": status }))
}

/// Reads a body of at most `max` bytes (declared and read).
async fn read_body(headers: &HeaderMap, body: Body, max: usize) -> ApiResult<Bytes> {
    let declared = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > max) {
        return Err(too_large("the request body is too large"));
    }
    axum::body::to_bytes(body, max)
        .await
        .map_err(|_| too_large("the request body is too large"))
}

/// JSON of the declared shape, else a 400 that quotes nothing of the body.
fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> ApiResult<T> {
    serde_json::from_slice(bytes)
        .map_err(|_| ApiError::bad_request("the body is not of the expected shape"))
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
    use base64::Engine;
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

/// The first instant of `now`'s calendar month, UTC.
pub(crate) fn month_start(now: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(now)
}

/// The first instant of the next calendar month, UTC.
pub(crate) fn next_month(now: DateTime<Utc>) -> DateTime<Utc> {
    let (y, m) = if now.month() == 12 {
        (now.year() + 1, 1)
    } else {
        (now.year(), now.month() + 1)
    };
    Utc.with_ymd_and_hms(y, m, 1, 0, 0, 0)
        .single()
        .unwrap_or(now)
}

/// The first instant of `now`'s day, UTC.
pub(crate) fn day_start(now: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(now.year(), now.month(), now.day(), 0, 0, 0)
        .single()
        .unwrap_or(now)
}

fn store_error(e: RequestsError, now: DateTime<Utc>) -> ApiError {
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
        RequestsError::WrongState(status) => wrong_state(status),
        RequestsError::Unavailable => {
            tracing::error!("change request store unavailable");
            ApiError::internal()
        }
        RequestsError::CanaryTaken => ApiError::conflict(
            "canary_taken",
            "that canary id belongs to another change request",
        ),
        RequestsError::BudgetSpent(scope) => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "run_budget_spent",
            "the builds for this month are used up",
        )
        .with_details(json!({
            "scope": match scope {
                ko_control_pg::BudgetScope::Person => "person",
                ko_control_pg::BudgetScope::Everyone => "everyone",
            },
            "resets_at": next_month(now),
        })),
        RequestsError::Conflict { code, message } => ApiError::conflict(code, message),
        RequestsError::InvalidResult(message) => {
            ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_result", message)
        }
    }
}

/// One audit entry for a state change: who (the caller), the request id and the status.
async fn ledger(auth: &Authed, event: &str, id: &str, status: RequestStatus) -> ApiResult<()> {
    audit::record(auth, event, json!({ "request_id": id, "status": status })).await
}

/// One audit entry for something that happened to a request without a person doing it (CI
/// reported a result, a build was started or lost): the actor is the system and `by` is null.
/// Ids and states only.
async fn ledger_system(rt: &ko_worker::TenantRuntime, event: &str, detail: Value) -> ApiResult<()> {
    use std::collections::BTreeSet;

    use ko_kernel::{BranchName, Cause, Label, LabelSet, Node, NodeId, TypeName};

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
    audit::commit_retrying("dev ledger", || async {
        let mut tx = rt.graph.tx(&sys, &BranchName::main()).await?;
        tx.put_node(Node {
            id: NodeId::new(),
            ty: TypeName::new(audit::AUDIT_TYPE),
            props: props.clone(),
            labels: LabelSet::from_labels([label.clone()]),
            scopes: BTreeSet::new(),
        })?;
        tx.commit_at(
            Cause::System {
                job: "dev_result".to_owned(),
            },
            &message,
            Vec::new(),
            chrono::Utc::now(),
        )
        .await?;
        Ok(())
    })
    .await
}

/// [`ledger_system`] in the workspace of `tenant`, logged (not returned) when it fails: the
/// state change it records is already stored.
async fn ledger_system_quiet(state: &ApiState, tenant: TenantId, event: &str, detail: Value) {
    match state.runtime.tenant(tenant).await {
        Ok(rt) => {
            if ledger_system(&rt, event, detail).await.is_err() {
                tracing::error!(event, "dev ledger entry could not be written");
            }
        }
        Err(e) => tracing::error!(error = %e, event, "dev ledger: tenant unavailable"),
    }
}

/// How long a check may think before it reads as failed.
pub(crate) fn thinking_limit() -> Duration {
    Duration::minutes(3)
}
