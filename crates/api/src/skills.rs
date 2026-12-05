//! Connector and skill endpoints. Thin: each handler authorizes and delegates to the
//! tenant runtime; nothing here reads connector secrets or tenant data outside a `View`.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::Utc;
use ko_kernel::{Delivery, Role, RoleId, Skill, SkillId, Trigger};
use ko_policy::{Action, Resource};
use ko_skills::{SkillRun, TriggerEvent, brief};
use ko_store::Ref;
use ko_worker::Job;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiState;
use crate::auth::{ApiJson, ApiQuery, Authed};
use crate::error::ApiError;
use crate::routes::settle;
use crate::views::{parse_id, run_json, skill_json};

type ApiResult<T> = Result<T, ApiError>;

const DEFAULT_INBOX: usize = 20;
const MAX_INBOX: usize = 200;
const MAX_NAME_BYTES: usize = 256;

/// Connector administration needs `Action::Admin`.
pub(crate) async fn require_admin(auth: &Authed) -> ApiResult<()> {
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    auth.rt.graph.authorizer().authorize(
        view.principal(),
        Action::Admin,
        &Resource::of_type("Connector"),
        (),
    )?;
    Ok(())
}

pub async fn list_connectors(
    State(state): State<ApiState>,
    auth: Authed,
) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let sys = auth.rt.system_ctx();
    let mut out = Vec::new();
    for c in &auth.rt.connectors {
        // The cursor is opaque to callers: a string, never connector-internal JSON.
        let cursor = auth.rt.sync.cursor(&sys, c.name()).await?;
        let last = state
            .runtime
            .last_sync(auth.rt.tenant.id, c.name())
            .map(|s| {
                json!({
                    "at": s.at, "new_sources": s.new_sources,
                    "documents_created": s.documents_created,
                    "documents_updated": s.documents_updated,
                    "unchanged": s.unchanged, "shredded": s.shredded,
                    "done": s.done, "failed": s.failed,
                })
            });
        out.push(json!({ "name": c.name(), "cursor": cursor, "last_sync": last }));
    }
    Ok(Json(json!({ "connectors": out })))
}

pub async fn sync_connector(
    State(state): State<ApiState>,
    auth: Authed,
    Path(name): Path<String>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_admin(&auth).await?;
    let Some(connector) = auth.rt.connectors.iter().find(|c| c.name() == name) else {
        return Err(ApiError::not_found());
    };
    state
        .runtime
        .queue()
        .enqueue(Job::Sync {
            tenant: auth.rt.tenant.id,
            connector: connector.name().to_owned(),
        })
        .await
        .map_err(ko_worker::RuntimeError::Queue)?;
    settle(&state).await;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "connector": name, "queued": true })),
    ))
}

/// Skills the caller may read, as JSON.
pub async fn skills_for(auth: &Authed, ctx: &ko_kernel::TenantCtx) -> ApiResult<Vec<Value>> {
    let view = auth.rt.graph.view(ctx, &Ref::main()).await?;
    let list = auth.rt.skills.list(&view).await?;
    Ok(list.iter().map(|r| skill_json(&r.get().value)).collect())
}

pub async fn list_skills(auth: Authed) -> ApiResult<Json<Value>> {
    let skills = skills_for(&auth, &auth.ctx()).await?;
    Ok(Json(json!({ "skills": skills })))
}

#[derive(Deserialize)]
pub struct SkillBody {
    name: String,
    instructions: String,
    #[serde(default)]
    tools: Vec<String>,
    triggers: Vec<Trigger>,
    delivery: Vec<Delivery>,
    #[serde(default)]
    actions: Vec<String>,
    audience_roles: Vec<RoleId>,
    #[serde(default = "enabled")]
    enabled: bool,
}

fn enabled() -> bool {
    true
}

pub async fn put_skill(
    auth: Authed,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<SkillBody>,
) -> ApiResult<Json<Value>> {
    let id: SkillId = parse_id(&id)?;
    let skill = Skill {
        id,
        name: body.name,
        instructions: body.instructions,
        tools: body.tools,
        triggers: body.triggers,
        delivery: body.delivery,
        actions: body.actions,
        audience_roles: body.audience_roles,
        enabled: body.enabled,
    };
    let shown = skill_json(&skill);
    auth.rt.skills.save(&auth.ctx(), skill, Utc::now()).await?;
    Ok(Json(shown))
}

pub async fn run_skill(
    State(state): State<ApiState>,
    axum::Extension(extras): axum::Extension<std::sync::Arc<crate::ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let id: SkillId = parse_id(&id)?;
    crate::quota::enforce(&state, &extras, &auth, crate::quota::Use::ModelCall).await?;
    let run = run_for(&auth, &auth.ctx(), id).await?;
    Ok(Json(run_json(&run)))
}

/// Runs a skill for the caller. A skill the caller cannot read is a plain 404.
pub async fn run_for(
    auth: &Authed,
    ctx: &ko_kernel::TenantCtx,
    id: SkillId,
) -> ApiResult<SkillRun> {
    let view = auth.rt.graph.view(ctx, &Ref::main()).await?;
    if view.record::<Skill>(id.into()).await?.is_none() {
        return Err(ApiError::not_found());
    }
    let audience = auth.identity.person;
    Ok(auth
        .rt
        .skills
        .run(ctx, id, audience, TriggerEvent::OnDemand, Utc::now())
        .await?)
}

#[derive(Deserialize)]
pub struct InboxParams {
    #[serde(default)]
    limit: Option<usize>,
}

/// The caller's own delivered runs, newest first.
pub async fn inbox_for(
    auth: &Authed,
    ctx: &ko_kernel::TenantCtx,
    limit: Option<usize>,
) -> ApiResult<Vec<Value>> {
    let limit = limit.unwrap_or(DEFAULT_INBOX).clamp(1, MAX_INBOX);
    let view = auth.rt.graph.view(ctx, &Ref::main()).await?;
    let runs = auth.rt.skills.inbox(&view, limit).await?;
    Ok(runs.iter().map(run_json).collect())
}

pub async fn inbox(auth: Authed, ApiQuery(p): ApiQuery<InboxParams>) -> ApiResult<Json<Value>> {
    let runs = inbox_for(&auth, &auth.ctx(), p.limit).await?;
    Ok(Json(json!({ "inbox": runs })))
}

#[derive(Deserialize)]
pub struct BriefBody {
    name: String,
    cron: String,
    /// Role names, e.g. `["member"]`.
    roles: Vec<String>,
}

pub async fn create_brief(
    auth: Authed,
    ApiJson(body): ApiJson<BriefBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if body.name.trim().is_empty() || body.name.len() > MAX_NAME_BYTES {
        return Err(ApiError::bad_request("name must be 1 to 256 bytes"));
    }
    // Role names resolve against the roles of the graph (configuration, not content).
    let sys_view = auth
        .rt
        .graph
        .view(&auth.rt.system_ctx(), &Ref::main())
        .await?;
    let roles = sys_view.records::<Role>().await?;
    let mut ids = Vec::new();
    for name in &body.roles {
        let role = roles
            .iter()
            .find(|r| r.get().value.name == *name)
            .ok_or_else(|| ApiError::bad_request("unknown role"))?;
        ids.push(role.get().value.id);
    }
    let skill = brief(&body.name, &body.cron, ids);
    let shown = skill_json(&skill);
    auth.rt.skills.save(&auth.ctx(), skill, Utc::now()).await?;
    Ok((StatusCode::CREATED, Json(shown)))
}
