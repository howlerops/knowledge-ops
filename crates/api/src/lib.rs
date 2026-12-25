//! HTTP, SSE and MCP surface over `ko-worker`'s runtime; authn and tenant resolution.
//!
//! Thin by design: every operation delegates to the runtime. The tenant comes only from
//! the bearer token (see [`Authenticator`]).

mod admin;
mod audit;
mod auth;
mod chat;
mod config;
mod custom;
mod dev;
mod directory;
mod download;
pub mod early;
mod entries;
mod error;
mod files;
mod idle;
mod interviews;
mod local_mods;
mod magic;
mod mcp;
mod members;
mod model_settings;
mod presets;
mod quota;
mod quotes;
mod recheck;
mod retry;
mod routes;
mod runs;
mod scim;
mod serve;
mod shared_queue;
mod signin;
mod skills;
mod slack;
mod speech;
pub mod startup;
mod tenant_name;
mod ui;
mod views;
mod workspace;

use std::sync::Arc;

use axum::Extension;
use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::routing::{delete, get, patch, post, put};
use ko_worker::Runtime;

pub use audit::NEXT_CURSOR_HEADER;
pub use auth::{Authenticator, DevTokens, Identity, MAX_BODY_BYTES, NoTokens, Revoked};
pub use config::{
    Assembled, Backend, ConfigError, PgJobQueue, assemble, dev_from, env_lookup,
    erasure_purge_days_from, index_from, reindex_all, slack_config_from, text_index_from,
    vault_from, with_speech,
};
pub use custom::{
    CustomError, ENABLE_TYPE, ErasedCustomisation, ITEM_TYPE, Invalid, Item, Kind,
    MAX_CONTENT_BYTES, MAX_NAME_CHARS, ORDER as CUSTOM_ORDER, Scope, content_hash,
    erase_person as erase_person_customisation,
};
pub use dev::{
    CALLBACK_MAX_AGE_SECONDS, CALLBACK_MAX_SKEW_SECONDS, CALLBACK_MIN_SECRET_BYTES,
    CALLBACK_SIGNATURE_HEADER, CANARY_COOKIE, CallbackConfig, CallbackConfigError, CanaryDir,
    CanaryDirError, ChangeDispatcher, ChangeRequest, ChangeRequests, DevAccess, DevAccessError,
    DevSettings, DispatchConfigError, DispatchError, DispatchRequest, GithubApp,
    GithubWorkflowDispatcher, MemoryRequests, NoDispatcher, RateWindow, Reported, RequestStatus,
    RequestsError, ResultReport, Screenshot,
};
// Specs 0220 to 0223 (additive).
pub use dev::{
    Budget as DevBudget, CiStart as DevCiStart, Confidence as DevConfidence, DISPATCH_FAILED,
    DevLimits, DevRole, DispatchAction, Effects as DevEffects, Event as DevEvent,
    EventKind as DevEventKind, FreeSpace as DevFreeSpace, Kind as DevKind, Lane as DevLane,
    MAX_FOLLOW_UP_CHARS, NOT_CONFIGURED_MESSAGE, Notification as DevNotification,
    NotificationKind as DevNotificationKind, Notify as DevNotify, PgChangeRequests,
    Plan as DevPlan, Pointed as DevPointed, Question as DevQuestion, READY_FAILED, SCREEN_MAP,
    Shape as DevShape, ShapeState as DevShapeState, Theme as DevTheme, Viewport as DevViewport,
    erase_requester, shape_system_prompt,
};
pub use download::{MemoryTickets, PgTicketStore, TicketStore};
pub use error::ApiError;
pub use idle::{
    Activity, BackgroundDuty, Clock, DEFAULT_SHUTDOWN_GRACE, DETACHED_ALLOWANCE, Duty, ErasureDuty,
    Gate, IdleMonitor, IdlePolicy, JobsDuty, PendingPurge, RequestGuard, ServeOutcome,
    SettingError, Shutdown, SlackRetryDuty, StopReason, SystemClock, Verdict, WorkStatus,
    background_work, instrument, purge_status, run_idle_loop, serve_until, shutdown_grace_from,
    wait_for_signal,
};
pub use magic::START_FLOOR;
pub use mcp::PROTOCOL_VERSION;
pub use members::{Bootstrap, bootstrap_admin};
pub use quota::Quotas;
pub use runs::{
    DEFAULT_MAX_RUNS_PER_PERSON, FINISHED_KEPT_FOR, FINISHED_KEPT_PER_PERSON,
    MAX_RUNS_PER_PERSON_CAP, RunClock, RunInfo, RunState, Runs, max_runs_from,
};
pub use serve::{
    DEFAULT_JOB_LEASE, DEFAULT_JOB_POLL, DEFAULT_PACK_REFRESH_DELAY, DevBootstrap, dev_bootstrap,
    dev_bootstrap_in_memory, drain_on, job_lease_from, job_poll_from, models_from, models_from_env,
    pack_refresh_delay_from, serve, serve_with, serve_with_ui, spawn_drain, ui_dir_from_env,
};
pub use serve::{
    DEFAULT_SCHEDULE_HORIZON, DEFAULT_TICK, TickDuty, TickScheduler, spawn_ticks,
    tick_interval_from,
};
pub use serve::{PURGE_CHECK_INTERVAL, ServeSettings, serve_with_settings};
pub use shared_queue::SharedJobQueue;
pub use signin::{LOGIN_COOKIE, SESSION_COOKIE, SignIn};
pub use slack::ApiSlackDirectory;
pub use ui::{UI_CSP, UiError};
pub use workspace::{WorkspaceOutcome, WorkspaceSettings, ensure_workspace, move_bootstrap_admin};

/// Shared state of the router.
#[derive(Clone)]
pub struct ApiState {
    pub runtime: Runtime,
    pub auth: Arc<dyn Authenticator>,
    /// True: run queued jobs to idle after each mutating request succeeds.
    pub worker_inline: bool,
}

/// What a host adds to the router beyond [`ApiState`] (which stays as it is, so existing
/// hosts keep compiling): per-tenant daily quotas and the Slack routes. `Default` is no
/// quotas and no Slack, which is what [`router`] uses.
#[derive(Clone)]
pub struct ApiExtras {
    pub quotas: Quotas,
    /// Mounts `POST /slack/events` and `POST /slack/commands` (spec 0049).
    pub slack: Option<ko_slack::SlackSurface>,
    /// Where one-time download tickets are kept (spec 0070): Postgres when `KO_DATABASE_URL` is
    /// set, so any server process can redeem a ticket another issued; memory otherwise.
    pub tickets: Arc<dyn TicketStore>,
    /// Dev access and change requests (spec 0097). `Default`: nobody has access and every
    /// `/v1/dev/*` route is a 404.
    pub dev: DevSettings,
    /// Answers in flight and just finished (spec 0229): process-local, so one server process
    /// (`replicas: 1`) is what makes it correct. `Default`: at most
    /// [`DEFAULT_MAX_RUNS_PER_PERSON`] working runs per person.
    pub runs: Runs,
}

impl Default for ApiExtras {
    fn default() -> Self {
        Self {
            quotas: Quotas::default(),
            slack: None,
            tickets: Arc::new(MemoryTickets::new()),
            dev: DevSettings::default(),
            runs: Runs::default(),
        }
    }
}

impl std::fmt::Debug for ApiExtras {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiExtras")
            .field("quotas", &self.quotas)
            .field("slack", &self.slack.is_some())
            .field("runs", &self.runs)
            .finish()
    }
}

async fn not_found() -> ApiError {
    ApiError::not_found()
}

/// Gives the handlers their [`ApiExtras`] and mounts the Slack router when configured.
fn with_extras(app: Router, extras: ApiExtras) -> Router {
    let slack = extras.slack.clone();
    let app = app.layer(Extension(Arc::new(extras)));
    match slack {
        Some(surface) => app.merge(ko_slack::router(surface)),
        None => app,
    }
}

/// The full application router: `/healthz`, `/v1/*` and `/mcp`.
pub fn router(state: ApiState) -> Router {
    router_with(state, ApiExtras::default())
}

/// [`router`] with quotas and Slack (see [`ApiExtras`]).
pub fn router_with(state: ApiState, extras: ApiExtras) -> Router {
    with_extras(
        api_routes()
            .fallback(not_found)
            .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
            .with_state(state),
        extras,
    )
}

/// [`router`] plus the built web UI in `ui_dir`, served on the same origin (spec 0035): a
/// file under the directory, or `index.html` for a deep link. The API's own paths (`/v1/*`,
/// `/mcp`, `/healthz`) are never answered by the UI. A directory that does not exist or has
/// no `index.html` is an error here, at startup, not a 404 later.
pub fn router_with_ui(
    state: ApiState,
    ui_dir: impl AsRef<std::path::Path>,
) -> Result<Router, UiError> {
    router_with_ui_and(state, ui_dir, ApiExtras::default())
}

/// [`router_with_ui`] with quotas and Slack.
pub fn router_with_ui_and(
    state: ApiState,
    ui_dir: impl AsRef<std::path::Path>,
    extras: ApiExtras,
) -> Result<Router, UiError> {
    let files = ui::UiFiles::open(ui_dir.as_ref())?;
    Ok(with_extras(
        api_routes()
            .fallback(
                move |State(state): State<ApiState>,
                      Extension(extras): Extension<Arc<ApiExtras>>,
                      request: axum::extract::Request| {
                    ui::respond(files.clone(), state, extras, request)
                },
            )
            .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
            .with_state(state),
        extras,
    ))
}

fn api_routes() -> Router<ApiState> {
    use routes::*;
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/me", get(me).patch(members::rename_self))
        .route("/v1/tenant", patch(tenant_name::rename))
        .merge(dev::routes())
        .merge(recheck::routes())
        .merge(custom::routes())
        .route(
            "/v1/interviews",
            post(create_interview).get(interviews::list),
        )
        .route("/v1/interviews/{id}/voice", post(interviews::voice))
        .route("/v1/speech/transcribe", post(speech::transcribe))
        .route(
            "/v1/interviews/{id}/attachments",
            post(files::attach_interview).get(files::interview_attachments),
        )
        .route("/v1/interviews/{id}/start", post(start_interview))
        .route("/v1/interviews/{id}", get(interviews::get))
        .route("/v1/interviews/{id}/reply", post(interviews::reply))
        .route("/v1/interviews/{id}/complete", post(interviews::complete))
        .route("/v1/interviews/{id}/retry", post(interviews::retry))
        .route("/v1/interviews/{id}/decline", post(decline_interview))
        .route("/v1/interviews/{id}/approve", post(approve_interview))
        .route("/v1/interviews/{id}/reject", post(reject_interview))
        .route("/v1/questions", get(questions))
        .route("/v1/ask", post(ask))
        .route(
            "/v1/threads",
            post(chat::create_thread).get(chat::list_threads),
        )
        .route(
            "/v1/threads/{id}",
            get(chat::get_thread)
                .patch(chat::rename_thread)
                .delete(chat::delete_thread),
        )
        .route(
            "/v1/threads/{id}/people/{person}",
            put(chat::share_thread).delete(chat::unshare_thread),
        )
        .route("/v1/threads/{id}/ask", post(chat::ask_thread))
        // Answers are runs the server owns (spec 0229).
        .route("/v1/threads/{id}/run", get(runs::watch))
        .route("/v1/threads/{id}/stop", post(runs::stop))
        .route("/v1/runs", get(runs::list))
        .route("/v1/threads/{id}/fork", post(chat::fork_thread))
        // Side chats on a turn, and bringing them back (spec 0231).
        .route("/v1/threads/{id}/sides", post(chat::open_side))
        .route("/v1/threads/{id}/bring-back", post(chat::bring_back))
        .route("/v1/captures/{id}/save", post(chat::save_capture))
        .route("/v1/captures/{id}/dismiss", post(chat::dismiss_capture))
        .route("/v1/turns/{id}/corrections", post(chat::correct_turn))
        .route("/v1/turns/{id}/rating", put(chat::rate_turn))
        .route("/v1/memory", get(chat::list_memory).post(chat::add_memory))
        .route(
            "/v1/memory/settings",
            get(chat::memory_settings).put(chat::set_memory_settings),
        )
        .route(
            "/v1/memory/{id}",
            axum::routing::patch(chat::update_memory).delete(chat::delete_memory),
        )
        .route("/v1/people", get(chat::people))
        .route("/v1/conflicts", get(list_conflicts))
        .route("/v1/conflicts/{id}/resolve", post(resolve_conflict))
        .route(
            "/v1/conflicts/{id}/evidence",
            post(files::conflict_evidence),
        )
        // Files (spec 0052). The upload route reads a large body, bounded in the handler; the
        // layer closest to the route wins over the router's small default.
        .route(
            "/v1/files",
            post(files::upload)
                .layer(files::upload_limit_layer())
                .get(files::list),
        )
        .route("/v1/files/{id}", get(files::get).delete(files::erase))
        // Documents written in the app and their versions (spec 0205). The static
        // `documents` segment wins over `{id}`.
        .route("/v1/files/documents", post(files::create_document))
        .route(
            "/v1/files/{id}/text",
            get(files::text).put(files::save_text),
        )
        .route("/v1/files/{id}/versions", get(files::versions))
        .route("/v1/files/{id}/versions/{n}", get(files::version))
        .route(
            "/v1/files/{id}/versions/{n}/restore",
            post(files::restore_version),
        )
        .route("/v1/files/{id}/content", get(files::content))
        // Shared entries (spec 0235). The static `changes` segment wins over `{id}`.
        .route("/v1/entries", get(entries::list).post(entries::create))
        .route("/v1/entries/changes", get(entries::changes))
        .route("/v1/entries/{id}", get(entries::get).patch(entries::update))
        .route("/v1/entries/{id}/retire", post(entries::retire))
        .route("/v1/files/{id}/download-link", post(files::download_link))
        .route("/v1/files/{id}/perceptions", post(files::perceive))
        .route("/v1/files/{id}/share", post(files::share))
        .route("/v1/files/{id}/labels", put(files::put_labels))
        // Video (spec 0214): uploads in parts, media settings, transcript and key frames.
        .merge(files::video_routes())
        .route("/v1/search", get(search))
        .route("/v1/nodes/{id}", get(get_node))
        .route("/v1/ontology", get(get_ontology))
        .route("/v1/ontology/proposals", post(propose_ontology))
        .route("/v1/branches", get(list_branches))
        // Branch names contain slashes (`ontology/<slug>`), so the tail is a wildcard:
        // GET `.../diff`, POST `.../merge`.
        .route("/v1/branches/{*rest}", get(branch_get).post(branch_post))
        .route("/v1/ledger", get(ledger))
        .route("/v1/audit", get(audit::export))
        .route("/v1/sources/{id}", delete(admin::erase_source))
        // Erasure also stops and drops the person's runs (spec 0229).
        .route("/v1/people/{id}/erase", post(runs::erase_person))
        .route("/v1/roles", get(admin::list_roles))
        .route("/v1/roles/{role}/clearances", put(admin::put_clearances))
        .route("/v1/admin/reindex", post(admin::reindex))
        .route("/v1/admin/erasures", get(admin::list_erasures))
        .route("/v1/admin/queue", get(admin::queue_status))
        .route(
            "/v1/admin/local-mods",
            get(local_mods::get).put(local_mods::put),
        )
        .route("/v1/admin/local-mods/loaded", get(local_mods::list_loaded))
        .route("/v1/me/local-mods/loaded", post(local_mods::loaded))
        .route(
            "/v1/admin/slack/replies/retry",
            post(slack::retry_reply_deletions),
        )
        .route("/v1/settings/slack", get(slack::get))
        .route("/v1/settings/slack/team", put(slack::put_team))
        .route(
            "/v1/settings/slack/users/{slack_user}",
            put(slack::put_user).delete(slack::delete_user),
        )
        .route("/v1/connectors", get(skills::list_connectors))
        .route("/v1/connectors/{name}/sync", post(skills::sync_connector))
        .route("/v1/skills", get(skills::list_skills))
        .route("/v1/skills/{id}", put(skills::put_skill))
        .route("/v1/skills/{id}/run", post(skills::run_skill))
        .route("/v1/inbox", get(skills::inbox))
        .route("/v1/briefs", post(skills::create_brief))
        .route(
            "/v1/settings/models",
            get(model_settings::get)
                .put(model_settings::put)
                .delete(model_settings::delete),
        )
        .route("/v1/settings/models/test", post(model_settings::test))
        .route("/v1/models/current", get(model_settings::current))
        .route("/mcp", post(mcp::handle))
        // Sign-in (spec 0040).
        .route("/auth/config", get(signin::config))
        .route("/auth/login", get(signin::login))
        .route("/auth/callback", get(signin::callback))
        .route("/auth/logout", post(signin::logout))
        // Sign-in by emailed link, and the people it lets in (spec 0208).
        .route("/auth/magic/start", post(magic::start))
        .route("/auth/magic/verify", get(magic::verify))
        .route("/auth/magic/finish", post(magic::finish))
        .route("/v1/members", get(members::list).post(members::invite))
        .route("/v1/members/{id}", patch(members::change))
        .route("/v1/members/{id}/signin-link", post(members::signin_link))
        // A person's own tokens for MCP clients (spec 0217).
        .route(
            "/v1/me/mcp-tokens",
            get(mcp::list_tokens).post(mcp::create_token),
        )
        .route("/v1/me/mcp-tokens/{id}", delete(mcp::revoke_token))
        .route("/v1/settings/scim", get(scim::settings))
        .route(
            "/v1/settings/scim/token",
            put(scim::put_token).delete(scim::delete_token),
        )
        .route(
            "/scim/v2/ServiceProviderConfig",
            get(scim::service_provider_config),
        )
        .route(
            "/scim/v2/Users",
            get(scim::list_users).post(scim::create_user),
        )
        .route(
            "/scim/v2/Users/{id}",
            get(scim::get_user)
                .put(scim::replace_user)
                .patch(scim::patch_user)
                .delete(scim::delete_user),
        )
        .route(
            "/scim/v2/Groups",
            get(scim::list_groups).post(scim::create_group),
        )
        .route(
            "/scim/v2/Groups/{id}",
            get(scim::get_group)
                .put(scim::replace_group)
                .patch(scim::patch_group)
                .delete(scim::delete_group),
        )
}
