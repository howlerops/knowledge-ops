//! Reusable serving and dev bootstrap, shared by `ko-server` and other host binaries
//! (for example the Omnigraph-backed server in `backends/omnigraph`).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ko_graph::{GraphError, ROLE_ADMIN};
use ko_kernel::{Person, PersonId, Region};
use ko_models::{AnthropicChat, ModelSet, OpenAiCompatChat};
use ko_store::{Ref, StoreError};
use ko_worker::{NewTenant, Runtime, RuntimeError};

use crate::auth::{DevTokens, Identity};
use crate::error::ApiError;
use crate::{ApiExtras, ApiState, router_with, router_with_ui_and};

/// The directory of the built web UI from `KO_UI_DIR`, when set and not blank.
pub fn ui_dir_from_env() -> Option<std::path::PathBuf> {
    env_var("KO_UI_DIR").map(std::path::PathBuf::from)
}

/// Serves `router(state)` on `addr` until ctrl-c; logs the bound address only. When
/// `KO_UI_DIR` is set the built web UI is served from that directory on the same origin
/// (see [`serve_with_ui`]).
pub async fn serve(state: ApiState, addr: SocketAddr) -> std::io::Result<()> {
    serve_with_ui(state, addr, ui_dir_from_env()).await
}

/// [`serve`] with the UI directory given. A directory that is missing or has no `index.html`
/// is an error before anything is bound.
pub async fn serve_with_ui(
    state: ApiState,
    addr: SocketAddr,
    ui_dir: Option<std::path::PathBuf>,
) -> std::io::Result<()> {
    serve_with(state, ApiExtras::default(), addr, ui_dir).await
}

/// [`serve_with_ui`] with quotas and Slack (see [`ApiExtras`]), and the UI directory read from
/// `KO_UI_DIR` when `ui_dir` is `None` is the caller's choice: pass [`ui_dir_from_env`].
pub async fn serve_with(
    state: ApiState,
    extras: ApiExtras,
    addr: SocketAddr,
    ui_dir: Option<std::path::PathBuf>,
) -> std::io::Result<()> {
    let app_runtime = (state.worker_inline).then(|| state.runtime.clone());
    let slack = extras.slack.clone();
    let app = match &ui_dir {
        Some(dir) => router_with_ui_and(state, dir, extras).map_err(std::io::Error::other)?,
        None => router_with(state, extras),
    };
    // Queued work is drained on an interval, so it does not wait for the next request (spec 0075).
    let drain = state_drain(&app_runtime);
    // Replies Slack refused to delete after an erasure are tried again on a timer (spec 0077).
    let slack_retry = slack.map(|surface| spawn_slack_retry(surface, SLACK_RETRY_INTERVAL));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    tracing::info!(addr = %bound, ui = ui_dir.is_some(), "listening");
    // The peer address is what the sign-in rate limit keys on.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("shutting down");
    })
    .await?;
    if let Some(handle) = drain {
        handle.abort();
    }
    if let Some(handle) = slack_retry {
        handle.abort();
    }
    Ok(())
}

/// How often refused Slack reply deletions are retried.
pub const SLACK_RETRY_INTERVAL: Duration = Duration::from_secs(300);

/// Retries, on every `interval`, the deletion of bot replies that Slack refused after an
/// erasure. Replies that have failed for good are left to the admin route. Abort to stop.
pub fn spawn_slack_retry(
    surface: ko_slack::SlackSurface,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(interval);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        timer.tick().await; // the first tick is immediate; nothing can be pending at start-up
        loop {
            timer.tick().await;
            for (tenant, replies) in surface.retry_pending_deletions(Utc::now()).await {
                if replies.deleted + replies.pending + replies.failed > 0 {
                    tracing::info!(
                        tenant = %tenant,
                        deleted = replies.deleted,
                        pending = replies.pending,
                        failed = replies.failed,
                        "slack reply deletions retried"
                    );
                }
            }
        }
    })
}

/// How often a server process polls the job queue (`KO_JOB_POLL_SECS`), unless configured.
pub const DEFAULT_JOB_POLL: Duration = Duration::from_secs(5);

/// How long a leased job stays invisible to other processes (`KO_JOB_LEASE_SECS`) unless
/// configured: the same 300 seconds as before the setting existed.
pub const DEFAULT_JOB_LEASE: Duration = Duration::from_secs(300);

fn seconds_setting(
    get: &dyn Fn(&str) -> Option<String>,
    name: &str,
    default: Duration,
    range: std::ops::RangeInclusive<u64>,
) -> Result<Duration, String> {
    match get(name)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        None => Ok(default),
        Some(v) => match v.parse::<u64>() {
            Ok(n) if range.contains(&n) => Ok(Duration::from_secs(n)),
            _ => Err(format!(
                "{name} must be a whole number of seconds from {} to {}",
                range.start(),
                range.end()
            )),
        },
    }
}

/// `KO_JOB_POLL_SECS`: seconds between background drains of the job queue, 1 to 3600 (default 5).
pub fn job_poll_from(get: &dyn Fn(&str) -> Option<String>) -> Result<Duration, String> {
    seconds_setting(get, "KO_JOB_POLL_SECS", DEFAULT_JOB_POLL, 1..=3600)
}

/// `KO_JOB_LEASE_SECS`: how long a leased job stays invisible to other processes, 30 to 86400
/// (default 300). It must exceed the longest time a job handler runs, or slow jobs run twice.
/// For `PgQueue::with_lease`; `ko_api::assemble` should pass it (see the report of spec 0075).
pub fn job_lease_from(get: &dyn Fn(&str) -> Option<String>) -> Result<Duration, String> {
    seconds_setting(get, "KO_JOB_LEASE_SECS", DEFAULT_JOB_LEASE, 30..=86_400)
}

/// Drains the job queue once for every tick received, until the sender is dropped. The
/// interval lives in the caller (a timer in production, an explicit send in tests).
pub async fn drain_on(runtime: Runtime, mut ticks: tokio::sync::mpsc::Receiver<()>) {
    let worker = ko_worker::Worker::new(runtime);
    while ticks.recv().await.is_some() {
        worker.drain(Utc::now()).await;
    }
}

/// Starts the background drain: one tick per `interval` (a tick that arrives while a drain is
/// running is dropped, not queued). Abort the handle to stop it.
pub fn spawn_drain(runtime: Runtime, interval: Duration) -> tokio::task::JoinHandle<()> {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(interval);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        timer.tick().await; // the first tick is immediate; a start-up drain is the caller's
        loop {
            timer.tick().await;
            if tx.is_closed() {
                break;
            }
            let _ = tx.try_send(());
        }
    });
    tokio::spawn(drain_on(runtime, rx))
}

fn state_drain(runtime: &Option<Runtime>) -> Option<tokio::task::JoinHandle<()>> {
    let runtime = runtime.clone()?;
    let interval = match job_poll_from(&env_var) {
        Ok(i) => i,
        Err(message) => {
            tracing::warn!("{message}; using {} seconds", DEFAULT_JOB_POLL.as_secs());
            DEFAULT_JOB_POLL
        }
    };
    Some(spawn_drain(runtime, interval))
}

/// Stand-in credential for providers whose real key is injected outside the process.
const PLACEHOLDER_KEY: &str = "placeholder-credential-injected-by-the-network";

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// The models for the server binaries, chosen by the process environment (see
/// [`models_from`]). Keys are never logged.
pub fn models_from_env() -> Result<ModelSet, ApiError> {
    models_from(&env_var)
}

/// Provider selection with injected variable lookups.
///
/// - `KO_PROVIDER=anthropic` (default): `ANTHROPIC_API_KEY` (required), `KO_MODEL`
///   (default `claude-fable-5-2`).
/// - `KO_PROVIDER=openai`: an OpenAI-compatible endpoint at `KO_OPENAI_BASE_URL` (default
///   `https://api.openai.com`), `KO_MODEL` (required), `OPENAI_API_KEY` (optional: some
///   environments inject the credential at the network layer, so a placeholder is used when
///   it is absent).
///
/// Embeddings stay on the local hash embedder.
pub fn models_from(get: &dyn Fn(&str) -> Option<String>) -> Result<ModelSet, ApiError> {
    let get = |name: &str| get(name).filter(|v| !v.trim().is_empty());
    let provider = get("KO_PROVIDER").unwrap_or_else(|| "anthropic".to_owned());
    match provider.trim().to_ascii_lowercase().as_str() {
        "anthropic" => {
            let key = get("ANTHROPIC_API_KEY").ok_or_else(|| {
                bad("ANTHROPIC_API_KEY is not set: the server needs a model; \
                     set it and start again")
            })?;
            let model = get("KO_MODEL").unwrap_or_else(|| "claude-fable-5-2".to_owned());
            Ok(ModelSet::offline(Arc::new(AnthropicChat::new(key, model))))
        }
        "openai" => {
            let model = get("KO_MODEL")
                .ok_or_else(|| bad("KO_MODEL is not set: KO_PROVIDER=openai needs a model name"))?;
            let base =
                get("KO_OPENAI_BASE_URL").unwrap_or_else(|| "https://api.openai.com".to_owned());
            let key = get("OPENAI_API_KEY").unwrap_or_else(|| PLACEHOLDER_KEY.to_owned());
            // `KO_MODEL_THINKING=off|on`: for OpenAI-compatible servers that take a
            // `thinking` switch (Z.ai). Unset sends nothing.
            let thinking = match get("KO_MODEL_THINKING").as_deref().map(str::trim) {
                None | Some("") => None,
                Some("off") => Some(false),
                Some("on") => Some(true),
                Some(_) => return Err(bad("KO_MODEL_THINKING must be `on` or `off`")),
            };
            Ok(ModelSet::offline(Arc::new(
                OpenAiCompatChat::new(base, Some(key), model).thinking(thinking),
            )))
        }
        _ => Err(bad("KO_PROVIDER must be `anthropic` or `openai`")),
    }
}

/// The dev tenant, its admin and the admin's bearer token. `Debug` hides the token.
#[derive(Clone)]
pub struct DevBootstrap {
    pub tenant_slug: String,
    pub admin_email: String,
    pub token: String,
}

impl std::fmt::Debug for DevBootstrap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevBootstrap")
            .field("tenant_slug", &self.tenant_slug)
            .field("admin_email", &self.admin_email)
            .field("token", &"..")
            .finish()
    }
}

fn bad(message: &str) -> ApiError {
    ApiError::bad_request(message.to_owned())
}

/// Ensures the dev tenant and admin exist and returns the authenticator for the token.
///
/// Idempotent: if the tenant slug already exists (a restart), it is reused, not
/// re-provisioned, and the admin person is found by email (added with the admin role if the
/// tenant has no such person). A tenant that exists but is not `Active` is an error.
pub async fn dev_bootstrap(
    runtime: &Runtime,
    cfg: &DevBootstrap,
    now: DateTime<Utc>,
) -> Result<DevTokens, ApiError> {
    dev_bootstrap_with(runtime, cfg, now, false).await
}

/// [`dev_bootstrap`] for a host whose graphs live in this process's memory (`ko-server`).
///
/// With a shared registry (`KO_DATABASE_URL`) the tenant outlives the process, its graph does
/// not: after a restart, or on a second server process, the registry names a tenant whose graph
/// this process does not have. Here that graph is created again, empty, with the admin in it
/// (the same person id every time, see [`admin_id`]), so a cookie session or a download ticket
/// made by one process names the same admin on another. Nothing is copied between processes:
/// each still holds its own graph (spec 0070). A host with persistent graphs must use
/// [`dev_bootstrap`], where a missing graph is an error.
pub async fn dev_bootstrap_in_memory(
    runtime: &Runtime,
    cfg: &DevBootstrap,
    now: DateTime<Utc>,
) -> Result<DevTokens, ApiError> {
    dev_bootstrap_with(runtime, cfg, now, true).await
}

async fn dev_bootstrap_with(
    runtime: &Runtime,
    cfg: &DevBootstrap,
    now: DateTime<Utc>,
    rebuild_graph: bool,
) -> Result<DevTokens, ApiError> {
    let (local, domain) = cfg
        .admin_email
        .rsplit_once('@')
        .filter(|(l, d)| !l.is_empty() && !d.is_empty())
        .ok_or_else(|| bad("admin email is not an email address"))?;

    let identity = match runtime
        .registry()
        .by_slug(&cfg.tenant_slug)
        .await
        .map_err(RuntimeError::from)?
    {
        None => {
            let admin = new_admin(&cfg.tenant_slug, local, &cfg.admin_email);
            let admin_id = admin.id;
            let tenant = runtime
                .provision(
                    NewTenant {
                        slug: cfg.tenant_slug.clone(),
                        name: tenant_display_name(
                            &cfg.tenant_slug,
                            std::env::var("KO_DEV_TENANT_NAME").ok().as_deref(),
                        ),
                        region: Region::new("dev"),
                        domains: vec![domain.to_owned()],
                        regulated: false,
                        admin,
                    },
                    now,
                )
                .await?;
            Identity {
                tenant: tenant.id,
                person: admin_id,
            }
        }
        Some(tenant) => {
            let rt = runtime.tenant(tenant.id).await?;
            let ctx = rt.system_ctx();
            let view = match rt.graph.view(&ctx, &Ref::main()).await {
                Ok(view) => view,
                Err(GraphError::Store(StoreError::GraphNotFound)) if rebuild_graph => {
                    tracing::warn!(
                        tenant = %cfg.tenant_slug,
                        "the tenant is registered but this process has no graph for it: \
                         creating an empty one"
                    );
                    let admin = new_admin(&cfg.tenant_slug, local, &cfg.admin_email);
                    rt.graph.bootstrap(&ctx, admin).await?;
                    rt.graph.view(&ctx, &Ref::main()).await?
                }
                Err(e) => return Err(e.into()),
            };
            let found = view
                .records::<Person>()
                .await?
                .into_iter()
                .find(|r| {
                    r.value
                        .email
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case(&cfg.admin_email))
                })
                .map(|r| r.value.id);
            let person = match found {
                Some(id) => id,
                None => {
                    let admin = new_admin(&cfg.tenant_slug, local, &cfg.admin_email);
                    let id = admin.id;
                    rt.graph.add_person(&ctx, admin, &[ROLE_ADMIN], &[]).await?;
                    id
                }
            };
            Identity {
                tenant: tenant.id,
                person,
            }
        }
    };

    let tokens = DevTokens::new();
    tokens.insert(&cfg.token, identity);
    Ok(tokens)
}

/// The tenant's display name: `KO_DEV_TENANT_NAME` when set and not blank, else the slug with
/// its first letter capitalised.
fn tenant_display_name(slug: &str, configured: Option<&str>) -> String {
    match configured.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_owned(),
        None => display_name_of(slug),
    }
}

/// The display name for a dev admin: the local part of the email, first letter capitalised.
fn display_name_of(local: &str) -> String {
    let mut chars = local.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The id of a tenant's dev admin: fixed by the tenant slug and the email, so the processes of
/// one deployment that each create the admin in their own graph agree on who they are.
fn admin_id(slug: &str, email: &str) -> PersonId {
    const NAMESPACE: uuid::Uuid = uuid::Uuid::from_bytes([
        0x6b, 0x6f, 0x2d, 0x64, 0x65, 0x76, 0x2d, 0x61, 0x64, 0x6d, 0x69, 0x6e, 0x2d, 0x30, 0x37,
        0x30,
    ]);
    let name = format!("{slug}\0{}", email.to_ascii_lowercase());
    PersonId::from_uuid(uuid::Uuid::new_v5(&NAMESPACE, name.as_bytes()))
}

fn new_admin(slug: &str, local: &str, email: &str) -> Person {
    Person {
        id: admin_id(slug, email),
        display_name: display_name_of(local),
        email: Some(email.to_owned()),
        manager: None,
        locale: None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeSet;

    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use http_body_util::BodyExt;
    use ko_control::{MemoryMeter, MemoryRegistry, TenantRegistry};
    use ko_models::{MockChat, ModelSet};
    use ko_policy::PolicySet;
    use ko_skills::ActionRegistry;
    use ko_store::MemoryStore;
    use ko_worker::{FixedModels, MemoryQueue, NoConnectors, RuntimeParts};
    use tower::ServiceExt;

    use super::*;
    use crate::router;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn provider_selection() {
        // Default: anthropic, key required, model defaults.
        let err = models_from(&lookup(&[])).unwrap_err();
        assert!(err.message.contains("ANTHROPIC_API_KEY"));
        let set = models_from(&lookup(&[("ANTHROPIC_API_KEY", "k")])).unwrap();
        let info = set.chat.info();
        assert_eq!(
            (info.name.as_str(), info.model.as_str()),
            ("anthropic", "claude-fable-5-2")
        );
        let set = models_from(&lookup(&[
            ("KO_PROVIDER", "Anthropic"),
            ("ANTHROPIC_API_KEY", "k"),
            ("KO_MODEL", "other"),
        ]))
        .unwrap();
        assert_eq!(set.chat.info().model, "other");

        // OpenAI: model required, key optional.
        let err = models_from(&lookup(&[("KO_PROVIDER", "openai")])).unwrap_err();
        assert!(err.message.contains("KO_MODEL"));
        let set =
            models_from(&lookup(&[("KO_PROVIDER", "openai"), ("KO_MODEL", "gpt-x")])).unwrap();
        let info = set.chat.info();
        assert_eq!(
            (info.name.as_str(), info.model.as_str()),
            ("openai-compat", "gpt-x")
        );
        let set = models_from(&lookup(&[
            ("KO_PROVIDER", "openai"),
            ("KO_MODEL", "gpt-x"),
            ("OPENAI_API_KEY", "sk-secret"),
            ("KO_OPENAI_BASE_URL", "http://localhost:1"),
        ]))
        .unwrap();
        assert_eq!(set.chat.info().model, "gpt-x");
        assert!(!format!("{set:?} {:?}", set.chat.info()).contains("sk-secret"));

        // Unknown provider and blank values.
        assert!(models_from(&lookup(&[("KO_PROVIDER", "nope")])).is_err());
        let blank = models_from(&lookup(&[("KO_PROVIDER", "openai"), ("KO_MODEL", "  ")]));
        assert!(blank.is_err());
    }

    /// A runtime over the given shared store and registry: dropping it and building another
    /// over the same two is a restart.
    fn runtime(store: &Arc<MemoryStore>, registry: &Arc<MemoryRegistry>) -> Runtime {
        Runtime::new(RuntimeParts {
            store: store.clone(),
            registry: registry.clone(),
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(FixedModels(ModelSet::offline(Arc::new(MockChat::new())))),
            queue: Arc::new(MemoryQueue::new()),
            policies: PolicySet::default_policies(),
            connectors: Arc::new(NoConnectors),
            actions: ActionRegistry::new(),
            allowed_actions: BTreeSet::new(),
            vault: None,
            index: None,
        })
    }

    async fn me(
        runtime: Runtime,
        tokens: DevTokens,
        token: &str,
    ) -> (StatusCode, serde_json::Value) {
        let app = router(ApiState {
            runtime,
            auth: Arc::new(tokens),
            worker_inline: true,
        });
        let response = app
            .oneshot(
                Request::get("/v1/me")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[test]
    fn tenant_name_is_configured_or_the_capitalised_slug() {
        assert_eq!(super::tenant_display_name("northwind", None), "Northwind");
        assert_eq!(
            super::tenant_display_name("northwind", Some("  ")),
            "Northwind"
        );
        assert_eq!(
            super::tenant_display_name("northwind", Some("Northwind Traders")),
            "Northwind Traders"
        );
    }

    #[test]
    fn dev_admin_name_is_capitalised_local_part() {
        assert_eq!(super::display_name_of("lea"), "Lea");
        assert_eq!(super::display_name_of("Ada"), "Ada");
        assert_eq!(super::display_name_of(""), "");
    }

    #[tokio::test]
    async fn dev_bootstrap_is_idempotent() {
        let store = Arc::new(MemoryStore::new());
        let registry = Arc::new(MemoryRegistry::new());
        let cfg = DevBootstrap {
            tenant_slug: "dev".into(),
            admin_email: "Admin@dev.example".into(),
            token: "tok-1".into(),
        };
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();

        let rt1 = runtime(&store, &registry);
        let t1 = dev_bootstrap(&rt1, &cfg, now).await.unwrap();
        let (status, first) = me(rt1, t1, "tok-1").await;
        assert_eq!(status, StatusCode::OK);

        // Same registry and store, new runtime: a restart. The second call reuses both.
        let rt2 = runtime(&store, &registry);
        let t2 = dev_bootstrap(&rt2, &cfg, now).await.unwrap();
        let (status, second) = me(rt2.clone(), t2, "tok-1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["person"], second["person"]);
        assert_eq!(second["roles"], first["roles"]);
        assert_eq!(registry.list().await.unwrap().len(), 1);

        // A third call on the same runtime, and a wrong token still fails.
        let t3 = dev_bootstrap(&rt2, &cfg, now).await.unwrap();
        let (status, third) = me(rt2.clone(), t3.clone(), "tok-1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["person"], third["person"]);
        assert_eq!(me(rt2, t3, "other").await.0, StatusCode::UNAUTHORIZED);
    }

    /// Spec 0070: a second process (or a restart) over a shared registry has no graph for the
    /// tenant. The in-memory server makes one, with the same admin; a host with persistent
    /// graphs refuses.
    #[tokio::test]
    async fn a_registered_tenant_without_a_graph_is_rebuilt_only_for_memory_graphs() {
        let registry = Arc::new(MemoryRegistry::new());
        let cfg = DevBootstrap {
            tenant_slug: "dev".into(),
            admin_email: "admin@dev.example".into(),
            token: "tok-1".into(),
        };
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();

        let first_store = Arc::new(MemoryStore::new());
        let rt1 = runtime(&first_store, &registry);
        let t1 = dev_bootstrap_in_memory(&rt1, &cfg, now).await.unwrap();
        let (_, first) = me(rt1, t1, "tok-1").await;

        // A second process: same registry, its own empty store.
        let strict = runtime(&Arc::new(MemoryStore::new()), &registry);
        assert!(dev_bootstrap(&strict, &cfg, now).await.is_err());
        let second_store = Arc::new(MemoryStore::new());
        let rt2 = runtime(&second_store, &registry);
        let t2 = dev_bootstrap_in_memory(&rt2, &cfg, now).await.unwrap();
        let (status, second) = me(rt2.clone(), t2, "tok-1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["person"], second["person"], "the same admin id");
        assert_eq!(second["roles"], serde_json::json!(["admin"]));
        assert_eq!(registry.list().await.unwrap().len(), 1);
        // And a restart of that process finds its graph and reuses it.
        let rt3 = runtime(&second_store, &registry);
        let t3 = dev_bootstrap(&rt3, &cfg, now).await.unwrap();
        assert_eq!(me(rt3, t3, "tok-1").await.1["person"], first["person"]);
    }

    #[test]
    fn the_dev_admin_id_depends_on_the_tenant_and_the_email_only() {
        let id = super::admin_id("dev", "admin@dev.example");
        assert_eq!(id, super::admin_id("dev", "Admin@Dev.Example"));
        assert_ne!(id, super::admin_id("other", "admin@dev.example"));
        assert_ne!(id, super::admin_id("dev", "ada@dev.example"));
    }
}
