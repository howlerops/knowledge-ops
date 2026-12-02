//! HTTP, SSE and MCP surface over `ko-worker`'s runtime; authn and tenant resolution.
//!
//! Thin by design: every operation delegates to the runtime. The tenant comes only from
//! the bearer token (see [`Authenticator`]).

mod auth;
mod error;
mod mcp;
mod routes;
mod serve;
mod skills;
mod views;

use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post, put};
use ko_worker::Runtime;

pub use auth::{Authenticator, DevTokens, Identity, MAX_BODY_BYTES};
pub use error::ApiError;
pub use mcp::PROTOCOL_VERSION;
pub use serve::{DevBootstrap, dev_bootstrap, serve};

/// Shared state of the router.
#[derive(Clone)]
pub struct ApiState {
    pub runtime: Runtime,
    pub auth: Arc<dyn Authenticator>,
    /// True: run queued jobs to idle after each mutating request succeeds.
    pub worker_inline: bool,
}

async fn not_found() -> ApiError {
    ApiError::not_found()
}

/// The full application router: `/healthz`, `/v1/*` and `/mcp`.
pub fn router(state: ApiState) -> Router {
    use routes::*;
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/me", get(me))
        .route("/v1/interviews", post(create_interview))
        .route("/v1/interviews/{id}/start", post(start_interview))
        .route("/v1/interviews/{id}/reply", post(reply_interview))
        .route("/v1/interviews/{id}/complete", post(complete_interview))
        .route("/v1/interviews/{id}/decline", post(decline_interview))
        .route("/v1/interviews/{id}/approve", post(approve_interview))
        .route("/v1/interviews/{id}/reject", post(reject_interview))
        .route("/v1/questions", get(questions))
        .route("/v1/ask", post(ask))
        .route("/v1/conflicts", get(list_conflicts))
        .route("/v1/conflicts/{id}/resolve", post(resolve_conflict))
        .route("/v1/search", get(search))
        .route("/v1/nodes/{id}", get(get_node))
        .route("/v1/ontology", get(get_ontology))
        .route("/v1/ontology/proposals", post(propose_ontology))
        .route("/v1/branches", get(list_branches))
        // Branch names contain slashes (`ontology/<slug>`), so the tail is a wildcard:
        // GET `.../diff`, POST `.../merge`.
        .route("/v1/branches/{*rest}", get(branch_get).post(branch_post))
        .route("/v1/ledger", get(ledger))
        .route("/v1/connectors", get(skills::list_connectors))
        .route("/v1/connectors/{name}/sync", post(skills::sync_connector))
        .route("/v1/skills", get(skills::list_skills))
        .route("/v1/skills/{id}", put(skills::put_skill))
        .route("/v1/skills/{id}/run", post(skills::run_skill))
        .route("/v1/inbox", get(skills::inbox))
        .route("/v1/briefs", post(skills::create_brief))
        .route("/mcp", post(mcp::handle))
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state)
}
