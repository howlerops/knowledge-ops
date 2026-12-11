//! Slack identity mapping (spec 0048): which tenant a Slack team belongs to and which person a
//! Slack user is. The mapping is set by a workspace admin and kept in the tenant's vault (as
//! named secrets, so it survives a restart wherever the vault does). Matching users to people
//! by verified email is out of scope: nothing here guesses.
//!
//! The mapping is the only way Slack reaches a tenant: an unmapped team or user is unknown to
//! `ko-slack`, which then reads nothing.

use std::sync::Arc;

use async_trait::async_trait;
use axum::Json;
use axum::extract::{Path, State};
use ko_control::TenantStatus;
use ko_kernel::{Person, PersonId, TenantId};
use ko_slack::SlackDirectory;
use ko_store::Ref;
use ko_vault::Vault;
use ko_worker::Runtime;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiState;
use crate::audit;
use crate::auth::{ApiJson, Authed};
use crate::error::ApiError;
use crate::skills::require_admin;

type ApiResult<T> = Result<T, ApiError>;

const TEAM_SECRET: &str = "slack_team";
const USER_PREFIX: &str = "slack_user:";
const MAX_USERS: usize = 10_000;

/// Slack ids are upper-case letters and digits (`T0123ABC`, `U0123ABC`).
fn valid_slack_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// [`SlackDirectory`] over the tenant registry and the per-tenant mapping in the vault.
#[derive(Clone)]
pub struct ApiSlackDirectory {
    runtime: Runtime,
}

impl ApiSlackDirectory {
    pub fn new(runtime: Runtime) -> Self {
        Self { runtime }
    }
}

impl std::fmt::Debug for ApiSlackDirectory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiSlackDirectory")
    }
}

#[async_trait]
impl SlackDirectory for ApiSlackDirectory {
    async fn tenant_for_team(&self, team_id: &str) -> Option<TenantId> {
        if !valid_slack_id(team_id) {
            return None;
        }
        let vault = self.runtime.vault()?;
        let tenants = self.runtime.registry().list().await.ok()?;
        for tenant in tenants {
            if tenant.status != TenantStatus::Active {
                continue;
            }
            if let Ok(Some(mapped)) = vault.get_secret(tenant.id, TEAM_SECRET).await
                && mapped == team_id
            {
                return Some(tenant.id);
            }
        }
        None
    }

    async fn person_for_user(&self, tenant: TenantId, slack_user_id: &str) -> Option<PersonId> {
        if !valid_slack_id(slack_user_id) {
            return None;
        }
        let vault = self.runtime.vault()?;
        let raw = vault
            .get_secret(tenant, &format!("{USER_PREFIX}{slack_user_id}"))
            .await
            .ok()??;
        let person: PersonId = raw.parse().ok()?;
        // A mapping to someone who is no longer in the tenant is no mapping.
        let rt = self.runtime.tenant(tenant).await.ok()?;
        let sys = rt.system_ctx();
        let view = rt.graph.view(&sys, &Ref::main()).await.ok()?;
        view.record::<Person>(person.into()).await.ok()??;
        // Spec 0196: an erased person is nobody to Slack either (unmapped reads nothing).
        if rt.graph.person_standing(&sys, person).await.ok()?.erased {
            return None;
        }
        Some(person)
    }
}

/// The directory as the trait object `ko-slack` takes.
pub fn directory(runtime: Runtime) -> Arc<dyn SlackDirectory> {
    Arc::new(ApiSlackDirectory::new(runtime))
}

fn vault_of(state: &ApiState) -> ApiResult<&Arc<Vault>> {
    state.runtime.vault().ok_or_else(|| {
        ApiError::new(
            axum::http::StatusCode::NOT_IMPLEMENTED,
            "not_configured",
            "this server has no vault, so it cannot store the Slack mapping",
        )
    })
}

fn vault_failed(e: ko_vault::VaultError) -> ApiError {
    tracing::error!(error = %e, "vault error");
    ApiError::internal()
}

/// `GET /v1/settings/slack`: this tenant's Slack team and user mapping. Admin.
pub async fn get(State(state): State<ApiState>, auth: Authed) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let vault = vault_of(&state)?;
    let tenant = auth.rt.tenant.id;
    let team = vault
        .get_secret(tenant, TEAM_SECRET)
        .await
        .map_err(vault_failed)?;
    let mut users = Vec::new();
    for name in vault.list_secrets(tenant).await.map_err(vault_failed)? {
        let Some(slack_user) = name.strip_prefix(USER_PREFIX) else {
            continue;
        };
        let person = vault
            .get_secret(tenant, &name)
            .await
            .map_err(vault_failed)?;
        users.push(json!({ "slack_user": slack_user, "person": person }));
    }
    Ok(Json(json!({ "team": team, "users": users })))
}

#[derive(Deserialize)]
pub struct TeamBody {
    team: String,
}

/// `PUT /v1/settings/slack/team`: ties a Slack workspace to this tenant. Admin. A workspace
/// already tied to another tenant is refused.
pub async fn put_team(
    State(state): State<ApiState>,
    auth: Authed,
    ApiJson(body): ApiJson<TeamBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let vault = vault_of(&state)?;
    let team = body.team.trim().to_owned();
    if !valid_slack_id(&team) {
        return Err(ApiError::bad_request(
            "a Slack team id is upper-case letters and digits, like T0123ABC",
        ));
    }
    let tenant = auth.rt.tenant.id;
    let directory = ApiSlackDirectory::new(state.runtime.clone());
    if let Some(owner) = directory.tenant_for_team(&team).await
        && owner != tenant
    {
        return Err(ApiError::conflict(
            "slack_team_in_use",
            "that Slack workspace is already connected to another workspace",
        ));
    }
    vault
        .put_secret(tenant, TEAM_SECRET, &team)
        .await
        .map_err(vault_failed)?;
    audit::record(&auth, "slack_team", json!({ "team": team })).await?;
    Ok(Json(json!({ "team": team })))
}

#[derive(Deserialize)]
pub struct UserBody {
    person: PersonId,
}

/// `PUT /v1/settings/slack/users/{slack_user}`: says which person a Slack user is. Admin. The
/// person must exist in this tenant.
pub async fn put_user(
    State(state): State<ApiState>,
    auth: Authed,
    Path(slack_user): Path<String>,
    ApiJson(body): ApiJson<UserBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let vault = vault_of(&state)?;
    if !valid_slack_id(&slack_user) {
        return Err(ApiError::bad_request(
            "a Slack user id is upper-case letters and digits, like U0123ABC",
        ));
    }
    let view = auth.rt.graph.view(&auth.ctx(), &Ref::main()).await?;
    if view.record::<Person>(body.person.into()).await?.is_none() {
        return Err(ApiError::not_found());
    }
    let tenant = auth.rt.tenant.id;
    let existing = vault.list_secrets(tenant).await.map_err(vault_failed)?;
    let name = format!("{USER_PREFIX}{slack_user}");
    if !existing.contains(&name)
        && existing
            .iter()
            .filter(|n| n.starts_with(USER_PREFIX))
            .count()
            >= MAX_USERS
    {
        return Err(ApiError::bad_request("too many Slack users are mapped"));
    }
    vault
        .put_secret(tenant, &name, &body.person.to_string())
        .await
        .map_err(vault_failed)?;
    audit::record(
        &auth,
        "slack_user",
        json!({ "slack_user": slack_user, "person": body.person }),
    )
    .await?;
    Ok(Json(
        json!({ "slack_user": slack_user, "person": body.person }),
    ))
}

/// `DELETE /v1/settings/slack/users/{slack_user}`: removes a mapping. Admin.
pub async fn delete_user(
    State(state): State<ApiState>,
    auth: Authed,
    Path(slack_user): Path<String>,
) -> ApiResult<axum::http::StatusCode> {
    require_admin(&auth).await?;
    let vault = vault_of(&state)?;
    if !valid_slack_id(&slack_user) {
        return Err(ApiError::not_found());
    }
    let removed = vault
        .delete_secret(auth.rt.tenant.id, &format!("{USER_PREFIX}{slack_user}"))
        .await
        .map_err(vault_failed)?;
    if !removed {
        return Err(ApiError::not_found());
    }
    audit::record(
        &auth,
        "slack_user_removed",
        json!({ "slack_user": slack_user }),
    )
    .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// `POST /v1/admin/slack/replies/retry`: tries again to delete the bot's replies whose deletion
/// Slack refused earlier (`pending` and `failed` both), for this tenant. Admin
/// (`Action::Erase`). Answers `{slack_replies: {deleted, pending, failed}}`; with no Slack
/// configured nothing can be deleted and the answer is 501.
pub async fn retry_reply_deletions(
    axum::Extension(extras): axum::Extension<Arc<crate::ApiExtras>>,
    auth: Authed,
) -> ApiResult<Json<Value>> {
    let Some(surface) = &extras.slack else {
        return Err(ApiError::new(
            axum::http::StatusCode::NOT_IMPLEMENTED,
            "not_configured",
            "this server has no Slack connection, so it cannot delete replies",
        ));
    };
    let ctx = auth.ctx();
    let out = surface
        .retry_deletions(&auth.rt, &ctx, chrono::Utc::now())
        .await
        .map_err(crate::admin::slack_error)?;
    audit::record(
        &auth,
        "slack_replies_retry",
        json!({ "deleted": out.deleted, "pending": out.pending, "failed": out.failed }),
    )
    .await?;
    Ok(Json(
        json!({ "slack_replies": crate::admin::replies_json(&out) }),
    ))
}
