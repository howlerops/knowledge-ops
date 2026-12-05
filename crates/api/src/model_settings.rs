//! Model providers as a tenant setting (spec 0038). Admin only, except `GET /v1/models/current`.
//!
//! The API key is write-only: it goes in with a PUT or a test, lives in the tenant's
//! `SecretStore`, and no response, error, log line or ledger entry ever carries it. Errors
//! from a provider are reduced to a kind. The tenant is always the caller's own.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::Utc;
use ko_control::{ControlError, ProviderConfig, TenantEgress, TenantModelSettings};
use ko_graph::GraphError;
use ko_kernel::{Actor, BranchName, Cause, Label, LabelSet, Node, NodeId, TypeName};
use ko_models::ModelError;
use ko_store::StoreError;
use ko_worker::{Candidate, ConnectionTest, ProviderErrorKind, TenantModels};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiState;
use crate::auth::{ApiJson, Authed};
use crate::error::ApiError;
use crate::presets::{self, Kind, PRESETS};
use crate::skills::require_admin;

type ApiResult<T> = Result<T, ApiError>;

const MAX_MODEL_BYTES: usize = 200;
const MAX_URL_BYTES: usize = 2048;
const MAX_KEY_BYTES: usize = 4096;
/// The graph node type of the audit entry written for each change.
const CHANGE_TYPE: &str = "ModelSettingsChange";

#[derive(Deserialize)]
pub struct SettingsBody {
    preset: String,
    #[serde(default)]
    base_url: Option<String>,
    model: String,
    #[serde(default)]
    covered_by_agreement: Option<bool>,
    #[serde(default)]
    api_key: Option<String>,
}

fn models_of(state: &ApiState) -> ApiResult<&TenantModels> {
    state.runtime.tenant_models().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "not_configured",
            "this server does not support model settings",
        )
    })
}

fn bad_url(message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "bad_base_url", message.to_owned())
}

/// Turns the form into a candidate. Nothing in an error message echoes the key.
fn candidate(body: SettingsBody) -> ApiResult<Candidate> {
    let preset = presets::preset(&body.preset).ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "unknown_preset",
            "unknown provider example",
        )
    })?;
    let model = body.model.trim().to_owned();
    if model.is_empty() {
        return Err(ApiError::bad_request("the model name must not be empty"));
    }
    if model.len() > MAX_MODEL_BYTES || model.chars().any(char::is_control) {
        return Err(ApiError::bad_request("the model name is not valid"));
    }
    let api_key = match body.api_key {
        None => None,
        Some(k) if k.is_empty() => None,
        Some(k) => {
            if k.len() > MAX_KEY_BYTES || k.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(ApiError::bad_request(
                    "the API key is not valid: it must be one token without spaces",
                ));
            }
            Some(k)
        }
    };
    let covered = body.covered_by_agreement.unwrap_or(false);
    let entered = || -> ApiResult<String> {
        let url = body.base_url.as_deref().map(str::trim).unwrap_or_default();
        if url.is_empty() {
            return Err(bad_url("a base URL is required for this provider"));
        }
        if url.len() > MAX_URL_BYTES {
            return Err(bad_url("the base URL is too long"));
        }
        Ok(url.to_owned())
    };
    let provider = match preset.kind {
        Kind::Anthropic => ProviderConfig::Anthropic {
            model,
            covered_by_agreement: covered,
        },
        Kind::Hosted => ProviderConfig::OpenAiCompat {
            base_url: preset.base_url.unwrap_or_default().to_owned(),
            model,
            self_hosted: false,
            covered_by_agreement: covered,
        },
        Kind::SelfHosted => ProviderConfig::OpenAiCompat {
            base_url: entered()?,
            model,
            self_hosted: true,
            covered_by_agreement: covered,
        },
        Kind::Custom => ProviderConfig::OpenAiCompat {
            base_url: entered()?,
            model,
            self_hosted: false,
            covered_by_agreement: covered,
        },
    };
    Ok(Candidate {
        provider,
        preset: Some(preset.id.to_owned()),
        api_key,
    })
}

/// Control errors of this feature, as fixed messages (never the URL or a key).
fn control_error(e: ControlError) -> ApiError {
    match e {
        ControlError::BaseUrl(u) => bad_url(&u.to_string()),
        ControlError::Model(ModelError::NotPermitted(_)) => ApiError::new(
            StatusCode::BAD_REQUEST,
            "not_permitted_in_regulated_mode",
            "Regulated workspaces may only use a self-hosted model or a provider covered by an \
             agreement with your organisation.",
        ),
        ControlError::MissingSecret(_) => ApiError::new(
            StatusCode::BAD_REQUEST,
            "api_key_required",
            "this provider needs an API key",
        ),
        other => {
            tracing::error!(error = %other, "model settings failed");
            ApiError::internal()
        }
    }
}

fn settings_json(s: &TenantModelSettings) -> Value {
    let (base_url, covered) = match &s.provider {
        ProviderConfig::Anthropic {
            covered_by_agreement,
            ..
        } => (None, *covered_by_agreement),
        ProviderConfig::OpenAiCompat {
            base_url,
            covered_by_agreement,
            ..
        } => (Some(base_url.clone()), *covered_by_agreement),
    };
    json!({
        "preset": s.preset.as_deref().unwrap_or("custom"),
        "base_url": base_url,
        "model": s.provider.model(),
        "covered_by_agreement": covered,
        "updated_at": s.updated_at,
        "updated_by": s.updated_by,
    })
}

// GET /v1/settings/models
pub async fn get(State(state): State<ApiState>, auth: Authed) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let models = models_of(&state)?;
    let tenant = auth.rt.tenant.id;
    let settings = models.settings(tenant).await.map_err(control_error)?;
    let key_set = models.key_set(tenant).await.map_err(control_error)?;
    Ok(Json(json!({
        "settings": settings.as_ref().map(settings_json),
        "key_set": key_set,
        "regulated": auth.rt.tenant.regulated,
        "source": if settings.is_some() { "tenant" } else { "server_default" },
        "presets": PRESETS.iter().map(presets::preset_json).collect::<Vec<_>>(),
    })))
}

// PUT /v1/settings/models
pub async fn put(
    State(state): State<ApiState>,
    auth: Authed,
    ApiJson(body): ApiJson<SettingsBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let models = models_of(&state)?;
    let candidate = candidate(body)?;
    let saved = models
        .save(&auth.rt.tenant, candidate, auth.identity.person, Utc::now())
        .await
        .map_err(control_error)?;
    let key_set = models
        .key_set(auth.rt.tenant.id)
        .await
        .map_err(control_error)?;
    record_change(
        &auth,
        "set",
        saved.provider.provider_name(),
        saved.provider.model(),
        saved.preset.as_deref(),
    )
    .await?;
    Ok(Json(json!({
        "settings": settings_json(&saved),
        "key_set": key_set,
    })))
}

// DELETE /v1/settings/models
pub async fn delete(State(state): State<ApiState>, auth: Authed) -> ApiResult<StatusCode> {
    require_admin(&auth).await?;
    let models = models_of(&state)?;
    models
        .clear(auth.rt.tenant.id)
        .await
        .map_err(control_error)?;
    record_change(&auth, "reset", "server default", "", None).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct TestBody {
    preset: String,
    #[serde(default)]
    base_url: Option<String>,
    model: String,
    #[serde(default)]
    api_key: Option<String>,
}

// POST /v1/settings/models/test
pub async fn test(
    State(state): State<ApiState>,
    auth: Authed,
    ApiJson(body): ApiJson<TestBody>,
) -> ApiResult<Json<Value>> {
    require_admin(&auth).await?;
    let models = models_of(&state)?;
    let candidate = candidate(SettingsBody {
        preset: body.preset,
        base_url: body.base_url,
        model: body.model,
        covered_by_agreement: None,
        api_key: body.api_key,
    })?;
    // The test sends no tenant data, so the regulated-mode gate applies when settings are
    // saved and used, not here: a regulated admin can check a provider before choosing to
    // cover it by agreement. The address rules and the rate limit apply as always.
    let mut tenant = auth.rt.tenant.clone();
    tenant.regulated = false;
    match models
        .test_connection(&tenant, candidate, Utc::now())
        .await
        .map_err(control_error)?
    {
        ConnectionTest::RateLimited { retry_after } => Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "one connection test every five seconds",
        )
        .with_details(json!({ "retry_after_seconds": retry_after.as_secs() + 1 }))),
        ConnectionTest::Done(r) => {
            let mut out = json!({
                "ok": r.ok,
                "latency_ms": r.latency_ms,
                "model_reported": r.model_reported,
                "structured_output": r.structured_output,
            });
            if let (Some(kind), Some(map)) = (r.error_kind, out.as_object_mut()) {
                map.insert("error_kind".to_owned(), json!(kind.as_str()));
                // A connection failure on a server whose only way out is a proxy reads as that
                // (spec 0076), not as a bare "unreachable".
                if kind == ProviderErrorKind::Unreachable
                    && let Some(detail) =
                        egress_detail(&TenantEgress::from_env().unwrap_or_default())
                {
                    map.insert("detail".to_owned(), json!(detail));
                }
            }
            Ok(Json(out))
        }
    }
}

/// What to tell an admin whose connection test could not connect, given how this server's
/// tenant model calls leave the deployment. Never names a URL.
fn egress_detail(egress: &TenantEgress) -> Option<&'static str> {
    egress.unreachable_detail()
}

// GET /v1/models/current (any member)
pub async fn current(State(state): State<ApiState>, auth: Authed) -> ApiResult<Json<Value>> {
    let info = auth.rt.models.chat.info();
    let hint = match state.runtime.tenant_models() {
        Some(m) => m
            .settings(auth.rt.tenant.id)
            .await
            .map_err(control_error)?
            .and_then(|s| s.preset),
        None => None,
    };
    Ok(Json(json!({
        "provider": info.name,
        "model": info.model,
        "evaluation": presets::evaluation_for(&info.model, hint.as_deref()),
    })))
}

/// The ledger entry of a change: who, which provider and model, never the key.
async fn record_change(
    auth: &Authed,
    action: &str,
    provider: &str,
    model: &str,
    preset: Option<&str>,
) -> ApiResult<()> {
    let internal = |what: &str, e: &dyn std::fmt::Display| {
        tracing::error!(error = %e, "{what}");
        ApiError::internal()
    };
    let sys = auth.rt.system_ctx();
    let actor = Actor::Person(auth.identity.person);
    let message = match action {
        "set" => format!("model settings: {provider} {model}"),
        _ => "model settings: reset to the server default".to_owned(),
    };
    let mut props = std::collections::BTreeMap::new();
    props.insert("action".to_owned(), json!(action));
    props.insert("provider".to_owned(), json!(provider));
    props.insert("model".to_owned(), json!(model));
    props.insert("preset".to_owned(), json!(preset));
    props.insert("by".to_owned(), json!(auth.identity.person));
    let label = Label::new("internal").map_err(|e| internal("ledger label", &e))?;
    for _ in 0..5 {
        let mut tx = auth
            .rt
            .graph
            .tx_on_behalf(&sys, &BranchName::main(), actor.clone())
            .await?;
        tx.put_node(Node {
            id: NodeId::new(),
            ty: TypeName::new(CHANGE_TYPE),
            props: props.clone(),
            labels: LabelSet::from_labels([label.clone()]),
            scopes: BTreeSet::new(),
        })?;
        match tx
            .commit_at(Cause::Human, &message, Vec::new(), Utc::now())
            .await
        {
            Err(GraphError::Store(StoreError::HeadMoved { .. })) => continue,
            other => {
                other?;
                return Ok(());
            }
        }
    }
    Err(internal("ledger commit", &"head kept moving"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_settings_test_says_when_direct_egress_is_not_possible() {
        // Direct with a proxy in the environment: the failure reads as the cause.
        let d = egress_detail(&TenantEgress::Direct {
            proxy_in_environment: true,
        })
        .unwrap();
        assert!(d.contains("Direct egress is not possible"), "{d}");
        assert!(d.contains("KO_TENANT_MODEL_EGRESS=proxy"), "{d}");
        // No proxy anywhere: nothing to add to a plain connection failure.
        assert!(egress_detail(&TenantEgress::default()).is_none());
        // Through a proxy that did not let the call through.
        let p = TenantEgress::from_values(Some("proxy"), Some("http://p:3128"), None).unwrap();
        assert!(egress_detail(&p).unwrap().contains("egress proxy"));
    }
}
