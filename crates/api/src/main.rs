//! `ko-server`: dev server with an in-memory runtime. Configuration comes from the
//! environment; the token and the API key are never logged.
//!
//! - `KO_BIND` (default `127.0.0.1:8080`)
//! - `KO_DEV_TENANT` slug (default `dev`)
//! - `KO_DEV_ADMIN_EMAIL` (default `admin@dev.example`)
//! - `KO_DEV_TOKEN` bearer token for the admin (required)
//! - `ANTHROPIC_API_KEY` (required) and `KO_MODEL` (default `claude-sonnet-5-5`)

use std::process::ExitCode;
use std::sync::Arc;

use chrono::Utc;
use ko_api::{ApiState, DevTokens, Identity, router};
use ko_kernel::{PersonId, Region};
use ko_models::{AnthropicChat, ModelSet};
use ko_worker::{NewTenant, Runtime};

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

    let (local, domain) = email
        .rsplit_once('@')
        .ok_or("KO_DEV_ADMIN_EMAIL is not an email address")?;
    let admin = ko_kernel::Person {
        id: PersonId::new(),
        display_name: local.to_owned(),
        email: Some(email.clone()),
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    let tenant = runtime
        .provision(
            NewTenant {
                slug: slug.clone(),
                name: slug.clone(),
                region: Region::new("dev"),
                domains: vec![domain.to_owned()],
                regulated: false,
                admin,
            },
            Utc::now(),
        )
        .await
        .map_err(|e| format!("could not provision tenant `{slug}`: {e}"))?;

    let tokens = DevTokens::new();
    tokens.insert(
        &token,
        Identity {
            tenant: tenant.id,
            person: admin_id,
        },
    );
    let app = router(ApiState {
        runtime,
        auth: Arc::new(tokens),
        worker_inline: true,
    });

    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .map_err(|e| format!("cannot bind {bind}: {e}"))?;
    tracing::info!(%bind, tenant = %slug, %model, "ko-server listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutting down");
        })
        .await
        .map_err(|e| format!("server error: {e}"))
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
