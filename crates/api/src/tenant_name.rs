//! `PATCH /v1/tenant`: an admin changes the tenant's display name.
//!
//! The slug and id never change. The name is read from the registry on every request
//! (`Runtime::tenant`, called by `Authed`), so `GET /v1/me` on any process that shares the
//! registry shows a rename on its next request; this crate caches nothing of it.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use ko_control::ControlError;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiState;
use crate::audit;
use crate::auth::{ApiJson, Authed};
use crate::error::ApiError;
use crate::skills::require_admin;

type ApiResult<T> = Result<T, ApiError>;

#[derive(Deserialize)]
pub struct RenameBody {
    /// A missing name is as empty as a blank one: both are refused with 422.
    #[serde(default)]
    name: String,
}

/// Fixed answers; the name the caller sent is never echoed in an error.
pub(crate) fn rename_error(e: ControlError) -> ApiError {
    match e {
        ControlError::BadName(why) => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_name",
            format!("{why}; a name is 1 to 100 characters with no control characters"),
        ),
        ControlError::NotFound => ApiError::not_found(),
        other => {
            tracing::error!(error = %other, "tenant rename failed");
            ApiError::internal()
        }
    }
}

// PATCH /v1/tenant
pub async fn rename(
    State(state): State<ApiState>,
    auth: Authed,
    ApiJson(body): ApiJson<RenameBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let tenant = state
        .runtime
        .registry()
        .set_name(auth.rt.tenant.id, &body.name)
        .await
        .map_err(rename_error)?;
    // Ids only, like every ledger entry: the tenant is the caller's own.
    audit::record(&auth, "tenant_rename", json!({ "tenant": tenant.id })).await?;
    Ok(Json(json!({ "slug": tenant.slug, "name": tenant.name })))
}
