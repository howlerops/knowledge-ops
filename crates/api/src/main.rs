//! `ko-server`: dev server with an in-memory runtime. Configuration comes from the
//! environment; the token and the API key are never logged.
//!
//! - `KO_BIND` (default `127.0.0.1:8080`)
//! - `KO_DEV_TENANT` slug (default `dev`)
//! - `KO_DEV_ADMIN_EMAIL` (default `admin@dev.example`)
//! - `KO_DEV_TOKEN` bearer token for the admin (required)
//! - `ANTHROPIC_API_KEY` (required) and `KO_MODEL` (default `claude-sonnet-5-5`)

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use chrono::Utc;
use ko_api::{ApiState, DevBootstrap, dev_bootstrap, serve};
use ko_models::{AnthropicChat, ModelSet};
use ko_worker::Runtime;

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

async fn run() -> Result<(), String> {
    let bind = var("KO_BIND").unwrap_or_else(|| "127.0.0.1:8080".to_owned());
    let slug = var("KO_DEV_TENANT").unwrap_or_else(|| "dev".to_owned());
    let email = var("KO_DEV_ADMIN_EMAIL").unwrap_or_else(|| "admin@dev.example".to_owned());
    let token = var("KO_DEV_TOKEN")
        .ok_or("KO_DEV_TOKEN is not set: choose a bearer token for the dev admin")?;
    let api_key = var("ANTHROPIC_API_KEY").ok_or(
        "ANTHROPIC_API_KEY is not set: the dev server needs a model; \
         set it and start again",
    )?;
    let model = var("KO_MODEL").unwrap_or_else(|| "claude-sonnet-5-5".to_owned());

    let chat = Arc::new(AnthropicChat::new(api_key, model.clone()));
    let runtime = Runtime::in_memory(ModelSet::offline(chat));

    let tokens = dev_bootstrap(
        &runtime,
        &DevBootstrap {
            tenant_slug: slug.clone(),
            admin_email: email,
            token,
        },
        Utc::now(),
    )
    .await
    .map_err(|e| format!("could not bootstrap tenant `{slug}`: {e}"))?;

    let addr: SocketAddr = bind
        .parse()
        .map_err(|_| format!("KO_BIND is not a socket address: {bind}"))?;
    tracing::info!(tenant = %slug, %model, "ko-server starting");
    serve(
        ApiState {
            runtime,
            auth: Arc::new(tokens),
            worker_inline: true,
        },
        addr,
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
