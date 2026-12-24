//! Bearer-token authentication and tenant resolution.
//!
//! The tenant and person come only from the token's `Identity`; nothing in a request body,
//! query or path can name a tenant.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use chrono::{DateTime, Utc};
use ko_auth::Directory as _;
use ko_kernel::{Actor, PersonId, TenantCtx, TenantId};
use ko_store::Ref;
use ko_worker::TenantRuntime;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use crate::ApiState;
use crate::error::ApiError;
use crate::signin::SignIn;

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

    /// Cookie sessions, OpenID Connect and SCIM (spec 0040), when this authenticator was
    /// built with [`SignIn::wrap`]. Bearer-only authenticators answer `None`, so existing
    /// implementations and `ApiState` literals keep compiling.
    fn sign_in(&self) -> Option<&SignIn> {
        None
    }

    /// Ends every credential this authenticator holds for `identity` (spec 0196): browser
    /// sessions, tokens. Called by the erase route after the person's marker is written.
    /// Best effort by design: what it cannot reach (another process's sessions, a static
    /// operator token) is refused by the check in [`Authed`] on every request anyway.
    /// Default: holds nothing.
    async fn revoke(&self, _identity: &Identity) -> Result<Revoked, ApiError> {
        Ok(Revoked::default())
    }

    /// Whether `identity` is the operator's break-glass identity (the dev token's admin).
    /// The erase route refuses to erase it: nothing could sign in to undo that. Default: no.
    fn is_break_glass(&self, _identity: &Identity) -> bool {
        false
    }
}

/// What [`Authenticator::revoke`] ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Revoked {
    /// Browser sessions (cookie) of the person in this process's session store.
    pub sessions: usize,
    /// Bearer tokens that stood for the person.
    pub tokens: usize,
}

/// Refuses every bearer token: for a server whose only way in is signing in.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoTokens;

#[async_trait]
impl Authenticator for NoTokens {
    async fn authenticate(&self, _bearer: &str) -> Option<Identity> {
        None
    }
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Static token table for dev and tests. OIDC arrives in a later spec. Clones share the
/// table. Only digests of tokens are kept, and `Debug` prints nothing sensitive.
#[derive(Clone, Default)]
pub struct DevTokens {
    table: Arc<RwLock<HashMap<[u8; 32], Identity>>>,
    /// Identities whose token is the operator's break-glass way in (spec 0196).
    break_glass: Arc<RwLock<HashSet<(TenantId, PersonId)>>>,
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

    /// [`DevTokens::insert`] for the operator's own token (`KO_DEV_TOKEN`): its identity cannot
    /// be erased through the API and [`Authenticator::revoke`] leaves the token in place, so a
    /// restore makes it work again without a restart (spec 0196). Nothing exempts it from the
    /// erased check: a person erased by another route is refused, token or not.
    pub fn insert_break_glass(&self, token: &str, identity: Identity) {
        self.insert(token, identity);
        self.break_glass
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert((identity.tenant, identity.person));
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

    async fn revoke(&self, identity: &Identity) -> Result<Revoked, ApiError> {
        if self.is_break_glass(identity) {
            return Ok(Revoked::default());
        }
        let mut table = self.table.write().unwrap_or_else(|e| e.into_inner());
        let before = table.len();
        table.retain(|_, i| i != identity);
        Ok(Revoked {
            sessions: 0,
            tokens: before - table.len(),
        })
    }

    fn is_break_glass(&self, identity: &Identity) -> bool {
        self.break_glass
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(identity.tenant, identity.person))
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
    /// SHA-256 of the bearer token, or of the session id for a cookie (stable per credential,
    /// reveals nothing about it).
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

    /// 403 `person_erased` when the caller is a person `erase_person` erased (spec 0189). Since
    /// spec 0196 the extractor refuses an erased person on every request, so a route that built
    /// `Authed` through it never reaches this; it stays as the early answer for an `Authed`
    /// made by hand (the download ticket) and for the graph's own commit-time refusal.
    pub async fn refuse_if_erased(&self) -> Result<(), ApiError> {
        check_standing(&self.rt, &self.identity, None).await
    }
}

/// The one gate every credential passes (spec 0196): ONE point read of the person's marker
/// node on `main` (`Graph::person_standing`), no cache.
///
/// - erased: 403 `person_erased`, reads included;
/// - restored after `issued_at`: the credential is older than the restore, 401 (a bearer
///   token has no issue time, `None`, and is not refused for this);
/// - a store failure is a 500: the gate fails closed.
///
/// Never cached on purpose: the marker is read from the shared store on each request, so a
/// second process sees an erase as soon as the store does. The worst a stale session lives is
/// the request that was already past this line when the marker committed.
pub(crate) async fn check_standing(
    rt: &TenantRuntime,
    identity: &Identity,
    issued_at: Option<DateTime<Utc>>,
) -> Result<(), ApiError> {
    let system = rt.ctx(Actor::System);
    let standing = rt.graph.person_standing(&system, identity.person).await?;
    if standing.erased {
        return Err(ApiError::person_erased());
    }
    if let (Some(not_before), Some(issued)) = (standing.credentials_not_before, issued_at)
        && issued < not_before
    {
        return Err(ApiError::unauthorized());
    }
    Ok(())
}

impl FromRequestParts<ApiState> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &ApiState,
    ) -> Result<Self, Self::Rejection> {
        // An Authorization header means bearer authentication and nothing else: a bad
        // token is a 401, never a fall-back to a cookie.
        let (identity, token_digest, issued_at) = if parts.headers.contains_key(AUTHORIZATION) {
            // Spec 0217: bad tokens are limited per client, so the dev token (or anyone's) cannot
            // be guessed at speed; a client over the limit is refused before its token is read.
            let si = state.auth.sign_in();
            let client = si.map(|si| si.client_key(parts));
            if let (Some(si), Some(client)) = (si, client.as_deref()) {
                si.bearer_allowed(client)?;
            }
            let found = match bearer(parts) {
                Some(token) => match state.auth.authenticate(token).await {
                    Some(identity) => Some((identity, token)),
                    None => personal_token(parts, state, token)
                        .await?
                        .map(|identity| (identity, token)),
                },
                None => None,
            };
            let Some((identity, token)) = found else {
                if let (Some(si), Some(client)) = (si, client.as_deref()) {
                    si.bearer_failed(client);
                    si.audit_refusal(state, None, "bad_token").await;
                }
                return Err(ApiError::unauthorized());
            };
            (identity, digest(token), None)
        } else {
            let si = state.auth.sign_in().ok_or_else(ApiError::unauthorized)?;
            let (identity, digest, created) = si
                .authenticate_cookie(parts)
                .await?
                .ok_or_else(ApiError::unauthorized)?;
            (identity, digest, Some(created))
        };
        let rt = state.runtime.tenant(identity.tenant).await?;
        // Spec 0196: an erased person is refused here, on every route, reads included.
        check_standing(&rt, &identity, issued_at).await?;
        // Unknown person in this tenant is a 403.
        let ctx = rt.ctx(Actor::Person(identity.person));
        rt.graph.principal(&ctx, &Ref::main()).await?;
        Ok(Self {
            identity,
            rt,
            token_digest,
        })
    }
}

/// The routes a personal token opens: `/mcp` (spec 0217) and the shared entries (spec 0235).
/// Everything else, the routes that make and revoke tokens included, needs a session.
fn opens_to_personal_tokens(path: &str) -> bool {
    path == "/mcp" || path == "/v1/entries" || path.starts_with("/v1/entries/")
}

/// The person a personal token stands for (spec 0217). Such a token works on the routes of
/// [`opens_to_personal_tokens`] only, with that person's own rights, and only while its person is
/// an active member; anything else is `None` (a 401 for the caller).
async fn personal_token(
    parts: &Parts,
    state: &ApiState,
    raw: &str,
) -> Result<Option<Identity>, ApiError> {
    let Some(si) = state.auth.sign_in() else {
        return Ok(None);
    };
    let Some(token) = ko_auth::PersonalToken::parse(raw) else {
        return Ok(None);
    };
    if !opens_to_personal_tokens(parts.uri.path()) {
        return Ok(None);
    }
    let grant = si
        .personal_tokens
        .find(&token, si.now())
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "personal token store failure");
            ApiError::internal()
        })?;
    let Some(grant) = grant else {
        return Ok(None);
    };
    let user = si
        .directory()
        .get_user(grant.tenant, grant.person)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "member lookup failed for a personal token");
            ApiError::internal()
        })?;
    if !user.is_some_and(|u| u.active) {
        return Ok(None);
    }
    Ok(Some(Identity {
        tenant: grant.tenant,
        person: grant.person,
    }))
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
