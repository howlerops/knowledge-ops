#![recursion_limit = "512"]
//! `ko-server-omnigraph`: the dev and single-node server whose knowledge and tenants survive
//! a restart. Tenant graphs live in Omnigraph under `<KO_DATA_DIR>/graphs`, the tenant
//! registry in `<KO_DATA_DIR>/tenants.json`; the meter and job queue stay in memory.
//!
//! Configuration comes from the environment; the token and the API key are never logged.
//!
//! - `KO_DATA_DIR` data directory (required)
//! - `KO_BIND` (default `127.0.0.1:8080`)
//! - `KO_DEV_TENANT` slug (default `dev`)
//! - `KO_DEV_ADMIN_EMAIL` (default `admin@dev.example`)
//! - `KO_DEV_TOKEN` bearer token for the admin (required)
//! - `ANTHROPIC_API_KEY` (required) and `KO_MODEL` (default `claude-sonnet-5-5`)
//!
//! One server process per data directory: Omnigraph supports a single writer process.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use chrono::Utc;
use ko_api::{ApiState, DevBootstrap, dev_bootstrap, serve};
use ko_control::{FileRegistry, MemoryMeter};
use ko_models::{AnthropicChat, ModelSet};
use ko_policy::PolicySet;
use ko_skills::ActionRegistry;
use ko_store_omnigraph::{OmnigraphConfig, OmnigraphStore};
use ko_worker::{FixedModels, MemoryQueue, NoConnectors, Runtime, RuntimeParts};

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

async fn run() -> Result<(), String> {
    let data_dir = PathBuf::from(
        var("KO_DATA_DIR").ok_or("KO_DATA_DIR is not set: choose a directory for the data")?,
    );
    let bind = var("KO_BIND").unwrap_or_else(|| "127.0.0.1:8080".to_owned());
    let slug = var("KO_DEV_TENANT").unwrap_or_else(|| "dev".to_owned());
    let email = var("KO_DEV_ADMIN_EMAIL").unwrap_or_else(|| "admin@dev.example".to_owned());
    let token = var("KO_DEV_TOKEN")
        .ok_or("KO_DEV_TOKEN is not set: choose a bearer token for the dev admin")?;
    let api_key = var("ANTHROPIC_API_KEY").ok_or(
        "ANTHROPIC_API_KEY is not set: the server needs a model; set it and start again",
    )?;
    let model = var("KO_MODEL").unwrap_or_else(|| "claude-sonnet-5-5".to_owned());
    let addr: SocketAddr = bind
        .parse()
        .map_err(|_| format!("KO_BIND is not a socket address: {bind}"))?;

    tokio::fs::create_dir_all(&data_dir)
        .await
        .map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
    let graphs = data_dir.join("graphs");
    let graphs = graphs
        .to_str()
        .ok_or("KO_DATA_DIR is not valid UTF-8")?
        .to_owned();
    let store = OmnigraphStore::open(OmnigraphConfig::new(graphs))
        .await
        .map_err(|e| format!("cannot open the graph store: {e}"))?;
    let registry = FileRegistry::open(data_dir.join("tenants.json"))
        .await
        .map_err(|e| format!("cannot open the tenant registry: {e}"))?;

    let chat = Arc::new(AnthropicChat::new(api_key, model.clone()));
    let runtime = Runtime::new(RuntimeParts {
        store: Arc::new(store),
        registry: Arc::new(registry),
        meter: Arc::new(MemoryMeter::new()),
        models: Arc::new(FixedModels(ModelSet::offline(chat))),
        queue: Arc::new(MemoryQueue::new()),
        policies: PolicySet::default_policies(),
        connectors: Arc::new(NoConnectors),
        actions: ActionRegistry::new(),
        allowed_actions: BTreeSet::new(),
    });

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

    tracing::info!(tenant = %slug, %model, data_dir = %data_dir.display(), "ko-server-omnigraph starting");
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
            eprintln!("ko-server-omnigraph: {message}");
            ExitCode::FAILURE
        }
    }
}
