#![recursion_limit = "512"]
//! `ko-server-omnigraph`: the dev and single-node server whose knowledge and tenants survive
//! a restart. Tenant graphs live in Omnigraph under `<KO_DATA_DIR>/graphs`, the tenant
//! registry in `<KO_DATA_DIR>/tenants.json` (or Postgres, see `KO_DATABASE_URL`).
//!
//! It reads the same environment as `ko-server` and behaves the same way: the shared assembly
//! lives in `ko_api::assemble`. Configuration comes from the environment; tokens and keys are
//! never logged.
//!
//! - `KO_DATA_DIR` data directory (required)
//! - `KO_GRAPH_ROOT` (optional) where tenant graphs live: a directory, or `s3://bucket/prefix`
//!   (endpoint, region and credentials from the engine's `AWS_*` variables). Default
//!   `<KO_DATA_DIR>/graphs`. Any other scheme is a start-up error.
//! - `KO_S3_ALLOW_UNCONDITIONAL_POINTER` (`1`) let purges run on an object store that ignores
//!   `If-None-Match`/`If-Match` (Garage v1.0.1). Without it such a purge is refused. Only with
//!   one server process per bucket.
//! - `KO_SHUTDOWN_GRACE_SECONDS` (default 25), `KO_EXIT_WHEN_IDLE_SECONDS`, `KO_WAKE_INTERVAL_SECONDS`
//!   (stop and idle exit), `KO_TICK_SECS` (default 900, 0 = off: how often scheduled work runs),
//!   `KO_JOB_POLL_SECS`, `KO_JOB_LEASE_SECS`: see `docs/DEPLOY-FLY.md` and `docs/DEPLOY.md`
//! - `KO_BIND` (default `127.0.0.1:8080`)
//! - `KO_DEV_TENANT` slug (default `dev`), `KO_DEV_TENANT_NAME`, `KO_DEV_ADMIN_EMAIL`
//!   (default `admin@dev.example`)
//! - `KO_DEV_TOKEN` bearer token for the admin. Dev tokens exist only when this is set;
//!   without it the only way in is OpenID Connect (`KO_OIDC_*`, `KO_PUBLIC_URL`).
//! - `KO_PROVIDER` `anthropic` (default) or `openai`; see `ko_api::models_from` for the
//!   per-provider variables (`ANTHROPIC_API_KEY`, `KO_MODEL`, `KO_OPENAI_BASE_URL`,
//!   `OPENAI_API_KEY`), and `KO_ALLOW_PRIVATE_MODEL_HOSTS`
//! - `KO_DATABASE_URL`, `KO_VAULT_DIR` plus `KO_MASTER_KEY` (required without a dev token; with a
//!   dev token and no vault, sources are stored unsealed and erasure is unavailable, because a
//!   throwaway key would make them unreadable after a restart), `KO_EMBEDDINGS_*`, `KO_STT_*`,
//!   `KO_TTS_*`, `KO_QUOTA_QUESTIONS_PER_DAY`, `KO_QUOTA_TOKENS_PER_DAY`,
//!   `KO_SLACK_SIGNING_SECRET`, `KO_SLACK_BOT_TOKEN`, `KO_UI_DIR`: see `docs/DEPLOY.md`
//!
//! One server process per data directory: Omnigraph supports a single writer process.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use chrono::Utc;
use ko_api::{
    ApiState, Backend, DevBootstrap, SignIn, assemble, dev_bootstrap, env_lookup, models_from_env,
    reindex_all, serve_with, ui_dir_from_env,
};
use ko_control::FileRegistry;
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore, graph_root};

fn var(name: &str) -> Option<String> {
    env_lookup(name)
}

async fn run() -> Result<(), String> {
    let data_dir = PathBuf::from(
        var("KO_DATA_DIR").ok_or("KO_DATA_DIR is not set: choose a directory for the data")?,
    );
    let bind = var("KO_BIND").unwrap_or_else(|| "127.0.0.1:8080".to_owned());
    let slug = var("KO_DEV_TENANT").unwrap_or_else(|| "dev".to_owned());
    let email = var("KO_DEV_ADMIN_EMAIL").unwrap_or_else(|| "admin@dev.example".to_owned());
    let dev_token = var("KO_DEV_TOKEN");
    if dev_token.is_none() && var("KO_OIDC_ISSUER").is_none() {
        return Err(
            "neither KO_DEV_TOKEN nor KO_OIDC_ISSUER is set: choose a bearer token for the dev \
             admin or configure sign-in"
                .to_owned(),
        );
    }
    let models = models_from_env().map_err(|e| e.message)?;
    let info = models.chat.info();
    let (provider, model) = (info.name, info.model);
    let addr: SocketAddr = bind
        .parse()
        .map_err(|_| format!("KO_BIND is not a socket address: {bind}"))?;

    tokio::fs::create_dir_all(&data_dir)
        .await
        .map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
    let graphs =
        graph_root(&data_dir, var("KO_GRAPH_ROOT").as_deref()).map_err(|e| e.to_string())?;
    let mut config = OmnigraphConfig::new(graphs.clone());
    config.allow_unconditional_pointer = matches!(
        var("KO_S3_ALLOW_UNCONDITIONAL_POINTER").as_deref(),
        Some("1" | "true")
    );
    let store = OmnigraphStore::open(config)
        .await
        .map_err(|e| format!("cannot open the graph store: {e}"))?;
    let registry = FileRegistry::open(data_dir.join("tenants.json"))
        .await
        .map_err(|e| format!("cannot open the tenant registry: {e}"))?;

    let assembled = assemble(
        &env_lookup,
        Backend {
            store: Arc::new(store),
            registry: Arc::new(registry),
            persistent: true,
        },
        models,
        dev_token.is_some(),
    )
    .await
    .map_err(|e| e.0)?;
    let runtime = assembled.runtime.clone();

    let tokens = dev_bootstrap(
        &runtime,
        &DevBootstrap {
            tenant_slug: slug.clone(),
            admin_email: email,
            // Without a dev token the tenant is still created; the unused token is random
            // and never registered with the server.
            token: match &dev_token {
                Some(t) => t.clone(),
                None => ko_auth::random_token(32).ok_or("no source of randomness")?,
            },
        },
        Utc::now(),
    )
    .await
    .map_err(|e| format!("could not bootstrap tenant `{slug}`: {e}"))?;

    tracing::info!(tenant = %slug, %provider, %model, data_dir = %data_dir.display(), graph_root = %graphs, "ko-server-omnigraph starting");
    // Dev tokens only when KO_DEV_TOKEN is set; sign-in and SCIM are always available.
    let bearer: Option<Arc<dyn ko_api::Authenticator>> =
        dev_token.is_some().then(|| Arc::new(tokens) as _);
    let mut sign_in = SignIn::from_env(
        runtime.clone(),
        assembled.secrets.clone(),
        dev_token.is_some(),
    )
    .map_err(|e| e.message)?;
    if let Some(sessions) = assembled.sessions.clone() {
        sign_in = sign_in.with_sessions(sessions);
    }
    // The embedding index lives in memory: refill it for every tenant after a start.
    let indexing = runtime.clone();
    // Held from here, not from when the task first runs, so no idle look can fall in between
    // (an idle exit during the refill would lose it).
    let busy = ko_api::background_work();
    tokio::spawn(async move {
        let _busy = busy;
        reindex_all(&indexing).await
    });
    serve_with(
        ApiState {
            runtime,
            auth: sign_in.wrap(bearer),
            worker_inline: true,
        },
        assembled.extras,
        addr,
        ui_dir_from_env(),
    )
    .await
    .map_err(|e| format!("server error on {bind}: {e}"))
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ko-server-omnigraph: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(run());
    // A stop must not hang on a blocking task that never ends (the engine's storage calls run
    // on blocking threads): the grace period already passed.
    runtime.shutdown_timeout(std::time::Duration::from_secs(5));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ko-server-omnigraph: {message}");
            ExitCode::FAILURE
        }
    }
}
