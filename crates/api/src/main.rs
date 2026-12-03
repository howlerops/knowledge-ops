//! `ko-server`: dev server with an in-memory runtime. Configuration comes from the
//! environment; the token and the API key are never logged.
//!
//! - `KO_BIND` (default `127.0.0.1:8080`)
//! - `KO_DEV_TENANT` slug (default `dev`)
//! - `KO_DEV_TENANT_NAME` display name (default: the slug, capitalised)
//! - `KO_DEV_ADMIN_EMAIL` (default `admin@dev.example`)
//! - `KO_DEV_TOKEN` bearer token for the admin. Dev tokens exist only when this is set;
//!   without it the only way in is OpenID Connect.
//! - `KO_OIDC_ISSUER`, `KO_OIDC_CLIENT_ID`, `KO_OIDC_CLIENT_SECRET`, `KO_OIDC_NAME` (button
//!   label), `KO_OIDC_ALLOWED_DOMAINS` (optional, comma separated) and `KO_PUBLIC_URL` (the
//!   server's public URL, for the redirect URI and the same-origin check) turn on sign-in.
//!   `KO_INSECURE_COOKIES=1` drops `Secure` from the session cookie (local http only).
//! - `KO_ALLOW_PRIVATE_MODEL_HOSTS` `1`: let a tenant admin point a self-hosted provider at a
//!   loopback or private address (link-local, including the cloud metadata address, is never allowed)
//! - `KO_DATABASE_URL` (Postgres control plane), `KO_VAULT_DIR` and `KO_MASTER_KEY` (vault; required
//!   without a dev token), `KO_EMBEDDINGS_*` (semantic index), `KO_STT_*` and `KO_TTS_*` (voice),
//!   `KO_QUOTA_QUESTIONS_PER_DAY`, `KO_QUOTA_TOKENS_PER_DAY`, `KO_SLACK_SIGNING_SECRET`,
//!   `KO_SLACK_BOT_TOKEN`: see the `config` module of `ko-api` and `docs/DEPLOY.md`
//! - `KO_PROVIDER` `anthropic` (default) or `openai`
//! - anthropic: `ANTHROPIC_API_KEY` (required) and `KO_MODEL` (default `claude-fable-5-2`)
//! - openai (any OpenAI-compatible endpoint): `KO_MODEL` (required), `KO_OPENAI_BASE_URL`
//!   (default `https://api.openai.com`), `OPENAI_API_KEY` (optional: a placeholder is used
//!   when the credential is injected by the network)

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use chrono::Utc;
use ko_api::{
    ApiState, Backend, DevBootstrap, SignIn, assemble, dev_bootstrap_in_memory, env_lookup,
    models_from_env, reindex_all, serve_with, ui_dir_from_env,
};
use ko_control::MemoryRegistry;
use ko_store::MemoryStore;

fn var(name: &str) -> Option<String> {
    env_lookup(name)
}

async fn run() -> Result<(), String> {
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
    // Everything else the environment configures (database, vault, index, speech, quotas,
    // Slack) is read in one place, shared with `ko-server-omnigraph`. Tenants choose their own
    // provider in Settings; this environment's is their default.
    let assembled = assemble(
        &env_lookup,
        Backend {
            store: Arc::new(MemoryStore::new()),
            registry: Arc::new(MemoryRegistry::new()),
            persistent: false,
        },
        models,
        dev_token.is_some(),
    )
    .await
    .map_err(|e| e.0)?;
    let runtime = assembled.runtime.clone();

    let tokens = dev_bootstrap_in_memory(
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

    let addr: SocketAddr = bind
        .parse()
        .map_err(|_| format!("KO_BIND is not a socket address: {bind}"))?;
    tracing::info!(tenant = %slug, %provider, %model, "ko-server starting");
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
    tokio::spawn(async move { reindex_all(&indexing).await });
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

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ko-server: {message}");
            ExitCode::FAILURE
        }
    }
}
