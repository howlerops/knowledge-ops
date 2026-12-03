//! SCIM 2.0 over HTTP (`/scim/v2/*`) and the admin settings that issue its token.
//!
//! The SCIM routes are not session routes: they take a per-tenant bearer token
//! (`kosc_<tenant>_<random>`), and the tenant is the one in the token, checked against the
//! token's SHA-256 kept in the tenant's secret store. The token is write-only: `PUT
//! /v1/settings/scim/token` returns it once, and nothing returns it again.

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use ko_auth::{ScimError, ScimReply, random_token};
use ko_kernel::{Actor, BranchName, Cause, Label, LabelSet, Node, NodeId, TenantId, TypeName};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::ApiState;
use crate::auth::{Authed, bearer};
use crate::directory::SCIM_TOKEN;
use crate::error::ApiError;
use crate::signin::SignIn;
use crate::skills::require_admin;

const SCIM_CONTENT_TYPE: &str = "application/scim+json";
const TOKEN_PREFIX: &str = "kosc_";

fn token_digest(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The tenant a SCIM token belongs to, or `None` for anything else.
async fn tenant_of(si: &SignIn, token: &str) -> Option<TenantId> {
    let rest = token.strip_prefix(TOKEN_PREFIX)?;
    let (tenant, _) = rest.split_once('_')?;
    let tenant = TenantId::from_uuid(uuid::Uuid::try_parse(tenant).ok()?);
    let stored = si.secrets.get(tenant, SCIM_TOKEN).await.ok()??;
    let given = token_digest(token);
    let same: bool = given.as_bytes().ct_eq(stored.as_bytes()).into();
    same.then_some(tenant)
}

/// A request that carries a valid SCIM token: the tenant it may act on.
pub struct ScimCaller {
    tenant: TenantId,
}

pub struct ScimRejection(ScimError);

impl IntoResponse for ScimRejection {
    fn into_response(self) -> Response {
        error_response(&self.0)
    }
}

impl FromRequestParts<ApiState> for ScimCaller {
    type Rejection = ScimRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &ApiState,
    ) -> Result<Self, Self::Rejection> {
        let si = state
            .auth
            .sign_in()
            .ok_or(ScimRejection(ScimError::not_found()))?;
        let token = bearer(parts).ok_or(ScimRejection(ScimError::unauthorized()))?;
        let tenant = tenant_of(si, token)
            .await
            .ok_or(ScimRejection(ScimError::unauthorized()))?;
        Ok(Self { tenant })
    }
}

fn scim_headers(r: &mut Response) {
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(SCIM_CONTENT_TYPE),
    );
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

fn error_response(e: &ScimError) -> Response {
    let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut r = (status, e.body().to_string()).into_response();
    scim_headers(&mut r);
    if status == StatusCode::UNAUTHORIZED {
        r.headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    r
}

fn reply(result: Result<ScimReply, ScimError>) -> Response {
    match result {
        Err(e) => error_response(&e),
        Ok(ok) => {
            let status = StatusCode::from_u16(ok.status).unwrap_or(StatusCode::OK);
            let mut r = match ok.body {
                Some(body) => (status, body.to_string()).into_response(),
                None => status.into_response(),
            };
            if status != StatusCode::NO_CONTENT {
                scim_headers(&mut r);
            }
            if let Some(loc) = ok.location
                && let Ok(v) = HeaderValue::from_str(&loc)
            {
                r.headers_mut().insert(header::LOCATION, v);
            }
            r
        }
    }
}

fn json_body(bytes: &Bytes) -> Result<Value, ScimError> {
    serde_json::from_slice(bytes)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| ScimError::invalid_syntax("the body must be a JSON object"))
}

fn scim_of(state: &ApiState) -> Result<&SignIn, ScimError> {
    state.auth.sign_in().ok_or_else(ScimError::not_found)
}

type Query1 = Query<BTreeMap<String, String>>;

/// `filter`, `startIndex` and `count` of a list request.
type Paging = (Option<String>, Option<usize>, Option<usize>);

fn paging(q: &BTreeMap<String, String>) -> Result<Paging, ScimError> {
    let number = |name: &str| -> Result<Option<usize>, ScimError> {
        q.get(name)
            .map(|v| {
                v.parse::<i64>()
                    .map(|n| n.max(0) as usize)
                    .map_err(|_| ScimError::invalid_syntax("startIndex and count must be numbers"))
            })
            .transpose()
    };
    Ok((
        q.get("filter").cloned(),
        number("startIndex")?,
        number("count")?,
    ))
}

pub async fn service_provider_config(State(state): State<ApiState>, _c: ScimCaller) -> Response {
    match scim_of(&state) {
        Ok(si) => {
            let mut r = (
                StatusCode::OK,
                si.scim.service_provider_config().to_string(),
            )
                .into_response();
            scim_headers(&mut r);
            r
        }
        Err(e) => error_response(&e),
    }
}

macro_rules! with_scim {
    ($state:expr, $si:ident, $body:expr) => {
        match scim_of(&$state) {
            Ok($si) => reply($body.await),
            Err(e) => error_response(&e),
        }
    };
}

pub async fn list_users(
    State(state): State<ApiState>,
    c: ScimCaller,
    Query(q): Query1,
) -> Response {
    let (filter, start, count) = match paging(&q) {
        Ok(p) => p,
        Err(e) => return error_response(&e),
    };
    with_scim!(
        state,
        si,
        si.scim
            .list_users(c.tenant, filter.as_deref(), start, count)
    )
}

pub async fn create_user(State(state): State<ApiState>, c: ScimCaller, body: Bytes) -> Response {
    match json_body(&body) {
        Err(e) => error_response(&e),
        Ok(v) => with_scim!(state, si, si.scim.create_user(c.tenant, &v)),
    }
}

pub async fn get_user(
    State(state): State<ApiState>,
    c: ScimCaller,
    Path(id): Path<String>,
) -> Response {
    with_scim!(state, si, si.scim.get_user(c.tenant, &id))
}

pub async fn replace_user(
    State(state): State<ApiState>,
    c: ScimCaller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    match json_body(&body) {
        Err(e) => error_response(&e),
        Ok(v) => with_scim!(state, si, si.scim.replace_user(c.tenant, &id, &v)),
    }
}

pub async fn patch_user(
    State(state): State<ApiState>,
    c: ScimCaller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    match json_body(&body) {
        Err(e) => error_response(&e),
        Ok(v) => with_scim!(state, si, si.scim.patch_user(c.tenant, &id, &v)),
    }
}

pub async fn delete_user(
    State(state): State<ApiState>,
    c: ScimCaller,
    Path(id): Path<String>,
) -> Response {
    with_scim!(state, si, si.scim.delete_user(c.tenant, &id))
}

pub async fn list_groups(
    State(state): State<ApiState>,
    c: ScimCaller,
    Query(q): Query1,
) -> Response {
    let (filter, start, count) = match paging(&q) {
        Ok(p) => p,
        Err(e) => return error_response(&e),
    };
    with_scim!(
        state,
        si,
        si.scim
            .list_groups(c.tenant, filter.as_deref(), start, count)
    )
}

pub async fn create_group(State(state): State<ApiState>, c: ScimCaller, body: Bytes) -> Response {
    match json_body(&body) {
        Err(e) => error_response(&e),
        Ok(v) => with_scim!(state, si, si.scim.create_group(c.tenant, &v)),
    }
}

pub async fn get_group(
    State(state): State<ApiState>,
    c: ScimCaller,
    Path(id): Path<String>,
) -> Response {
    with_scim!(state, si, si.scim.get_group(c.tenant, &id))
}

pub async fn replace_group(
    State(state): State<ApiState>,
    c: ScimCaller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    match json_body(&body) {
        Err(e) => error_response(&e),
        Ok(v) => with_scim!(state, si, si.scim.replace_group(c.tenant, &id, &v)),
    }
}

pub async fn patch_group(
    State(state): State<ApiState>,
    c: ScimCaller,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    match json_body(&body) {
        Err(e) => error_response(&e),
        Ok(v) => with_scim!(state, si, si.scim.patch_group(c.tenant, &id, &v)),
    }
}

pub async fn delete_group(
    State(state): State<ApiState>,
    c: ScimCaller,
    Path(id): Path<String>,
) -> Response {
    with_scim!(state, si, si.scim.delete_group(c.tenant, &id))
}

// ---------------------------------------------------------------- settings (admin)

type ApiResult<T> = Result<T, ApiError>;

fn sign_in_of(state: &ApiState) -> ApiResult<&SignIn> {
    state.auth.sign_in().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "not_configured",
            "this server does not support SCIM",
        )
    })
}

fn secret_error(e: &dyn std::fmt::Display) -> ApiError {
    tracing::error!(error = %e, "secret store failure");
    ApiError::internal()
}

fn no_store(mut r: Response) -> Response {
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// `GET /v1/settings/scim` (admin): whether a token exists. Never the token.
pub async fn settings(State(state): State<ApiState>, auth: Authed) -> ApiResult<Response> {
    require_admin(&auth).await?;
    let si = sign_in_of(&state)?;
    let configured = si
        .secrets
        .exists(auth.identity.tenant, SCIM_TOKEN)
        .await
        .map_err(|e| secret_error(&e))?;
    Ok(no_store(
        Json(json!({
            "configured": configured,
            "auto_provision": !configured,
            "base_path": "/scim/v2",
        }))
        .into_response(),
    ))
}

/// `PUT /v1/settings/scim/token` (admin): issues a new token, replacing any old one, and
/// returns it. This is the only time it is visible.
pub async fn put_token(State(state): State<ApiState>, auth: Authed) -> ApiResult<Response> {
    require_admin(&auth).await?;
    let si = sign_in_of(&state)?;
    let tenant = auth.identity.tenant;
    let random = random_token(32).ok_or_else(ApiError::internal)?;
    let token = format!("{TOKEN_PREFIX}{}_{random}", tenant.as_uuid().simple());
    si.secrets
        .put(tenant, SCIM_TOKEN, &token_digest(&token))
        .await
        .map_err(|e| secret_error(&e))?;
    record_change(&auth, "token_set").await?;
    Ok(no_store(
        Json(json!({
            "token": token,
            "note": "This token is shown once. Store it in your identity provider now.",
            "base_path": "/scim/v2",
        }))
        .into_response(),
    ))
}

/// `DELETE /v1/settings/scim/token` (admin): turns SCIM off for the tenant. Sign-in then
/// creates unknown people again (auto-provisioning is on whenever no token exists).
pub async fn delete_token(State(state): State<ApiState>, auth: Authed) -> ApiResult<Response> {
    require_admin(&auth).await?;
    let si = sign_in_of(&state)?;
    si.secrets
        .delete(auth.identity.tenant, SCIM_TOKEN)
        .await
        .map_err(|e| secret_error(&e))?;
    record_change(&auth, "token_removed").await?;
    Ok(no_store(StatusCode::NO_CONTENT.into_response()))
}

/// The ledger entry of a change: who and what, never the token.
async fn record_change(auth: &Authed, action: &str) -> ApiResult<()> {
    let internal = |what: &str, e: &dyn std::fmt::Display| {
        tracing::error!(error = %e, "{what}");
        ApiError::internal()
    };
    let sys = auth.rt.system_ctx();
    let actor = Actor::Person(auth.identity.person);
    let mut props = BTreeMap::new();
    props.insert("action".to_owned(), json!(action));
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
            ty: TypeName::new("ScimSettingsChange"),
            props: props.clone(),
            labels: LabelSet::from_labels([label.clone()]),
            scopes: BTreeSet::new(),
        })?;
        match tx
            .commit_at(
                Cause::Human,
                &format!("scim settings: {action}"),
                Vec::new(),
                Utc::now(),
            )
            .await
        {
            Err(ko_graph::GraphError::Store(ko_store::StoreError::HeadMoved { .. })) => continue,
            other => {
                other?;
                return Ok(());
            }
        }
    }
    Err(internal("ledger commit", &"head kept moving"))
}
