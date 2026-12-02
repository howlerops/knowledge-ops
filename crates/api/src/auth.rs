//! Bearer-token authentication and tenant resolution.
//!
//! The tenant and person come only from the token's `Identity`; nothing in a request body,
//! query or path can name a tenant.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use ko_kernel::{Actor, PersonId, TenantCtx, TenantId};
use ko_store::Ref;
use ko_worker::TenantRuntime;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use crate::ApiState;
use crate::error::ApiError;

/// Largest accepted request body.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

/// Who a bearer token belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub tenant: TenantId,
    pub person: PersonId,
}

#[async_trait]
pub trait Authenticator: Send + Sync {
    async fn authenticate(&self, bearer: &str) -> Option<Identity>;
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Static token table for dev and tests. OIDC arrives in a later spec. Clones share the
/// table. Only digests of tokens are kept, and `Debug` prints nothing sensitive.
#[derive(Clone, Default)]
pub struct DevTokens {
    table: Arc<RwLock<HashMap<[u8; 32], Identity>>>,
}

impl std::fmt::Debug for DevTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DevTokens(..)")
    }
}

impl DevTokens {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, token: &str, identity: Identity) {
        self.table
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(digest(token), identity);
    }
}

#[async_trait]
impl Authenticator for DevTokens {
    async fn authenticate(&self, bearer: &str) -> Option<Identity> {
        self.table
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&digest(bearer))
            .copied()
    }
}

/// The bearer token of a request, if the header is well formed.
pub(crate) fn bearer(parts: &Parts) -> Option<&str> {
    let value = parts.headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// An authenticated caller with their tenant's engines.
pub struct Authed {
    pub identity: Identity,
    pub rt: TenantRuntime,
    /// SHA-256 of the bearer token (stable per token, reveals nothing about it).
    pub token_digest: [u8; 32],
}

impl Authed {
    /// The caller acting as themselves.
    pub fn ctx(&self) -> TenantCtx {
        self.rt.ctx(Actor::Person(self.identity.person))
    }

    pub fn ctx_as(&self, actor: Actor) -> TenantCtx {
        self.rt.ctx(actor)
    }
}

impl FromRequestParts<ApiState> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &ApiState,
    ) -> Result<Self, Self::Rejection> {
        let token = bearer(parts).ok_or_else(ApiError::unauthorized)?;
        let identity = state
            .auth
            .authenticate(token)
            .await
            .ok_or_else(ApiError::unauthorized)?;
        let rt = state.runtime.tenant(identity.tenant).await?;
        // Unknown person in this tenant is a 403.
        let ctx = rt.ctx(Actor::Person(identity.person));
        rt.graph.principal(&ctx, &Ref::main()).await?;
        Ok(Self {
            identity,
            rt,
            token_digest: digest(token),
        })
    }
}

/// JSON body limited to 1 MiB; an empty body reads as `{}`. Errors use the API format.
pub struct ApiJson<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for ApiJson<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let bytes = axum::body::to_bytes(req.into_body(), MAX_BODY_BYTES)
            .await
            .map_err(|_| {
                ApiError::new(
                    axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                    "payload_too_large",
                    "the request body is too large",
                )
            })?;
        let slice: &[u8] = if bytes.iter().all(u8::is_ascii_whitespace) {
            b"{}"
        } else {
            &bytes
        };
        serde_json::from_slice(slice)
            .map(ApiJson)
            .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))
    }
}

/// Query string with errors in the API format.
pub struct ApiQuery<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for ApiQuery<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(q)| ApiQuery(q))
            .map_err(|_| ApiError::bad_request("invalid query string"))
    }
}
