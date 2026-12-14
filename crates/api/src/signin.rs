//! Sign-in (spec 0040): OpenID Connect login, cookie sessions and their CSRF defence.
//!
//! - `GET /auth/login` starts the flow. `state`, `nonce`, the PKCE verifier and `return_to`
//!   stay on the server; the browser carries only a short-lived `ko_login` cookie holding an
//!   opaque id and its HMAC, so a callback can only complete in the browser that started it.
//! - `GET /auth/callback` validates the ID token, resolves the person (see `ko_auth`),
//!   opens a session and sets `ko_session` (`HttpOnly; Secure; SameSite=Lax; Path=/`). A
//!   refused sign-in redirects to `/?signin_error=<code>`.
//! - A request authenticates by bearer token or by that cookie. A cookie request that changes
//!   state must carry `X-Requested-With: ko` and a same-origin `Origin`.
//! - Nothing secret is logged: not the code, tokens, session ids or the client secret.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use axum::Json;
use axum::extract::{ConnectInfo, FromRequestParts, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use ko_auth::{
    AuthError, Clock, MagicTokens, Mailer, MemoryMagicTokens, MemoryPersonalTokens, MemorySessions,
    MemorySignInCounts, OidcClient, OidcProvider, PersonalTokens, ResendMailer, Scim, ScimConfig,
    Secret, SessionId, SessionStore, SignInCounts, SignInError, SystemClock, TokenError,
    random_token, resolve_sign_in,
};
use ko_control::SecretStore;
use ko_kernel::{Actor, PersonId, TenantId};
use ko_worker::Runtime;
use serde::Deserialize;
use serde_json::json;
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::ApiState;
use crate::auth::{Authenticator, Identity, Revoked};
use crate::directory::ApiDirectory;
use crate::error::ApiError;

/// The session cookie.
pub const SESSION_COOKIE: &str = "ko_session";
/// The cookie that ties a callback to the browser that started the login.
pub const LOGIN_COOKIE: &str = "ko_login";
/// A started login must finish within this.
const LOGIN_TTL: Duration = Duration::minutes(10);
const MAX_PENDING: usize = 10_000;
/// Requests per client address per window on `/auth/*`.
const RATE_LIMIT: u32 = 60;
const RATE_WINDOW: Duration = Duration::minutes(1);
const MAX_RETURN_TO: usize = 2048;
/// Link requests one address may make per UTC day (`KO_SIGNIN_LINKS_PER_ADDRESS_PER_DAY`).
const LINKS_PER_ADDRESS_PER_DAY: u32 = 10;
/// Link requests one client address may make per UTC day (`KO_SIGNIN_LINKS_PER_IP_PER_DAY`).
const LINKS_PER_IP_PER_DAY: u32 = 100;
/// Failed bearer tokens one client may present per window before every bearer try is refused.
const BEARER_FAILURES: u32 = 10;
const BEARER_WINDOW: Duration = Duration::minutes(10);
/// Refused sign-ins written to one tenant's ledger per window; the rest are counted.
const REFUSALS_AUDITED: u32 = 10;
const REFUSAL_WINDOW: Duration = Duration::minutes(10);
/// The header the edge Worker puts the client's address in, and its optional signature.
pub const EDGE_CLIENT_IP: &str = "x-ko-client-ip";
pub const EDGE_CLIENT_IP_SIG: &str = "x-ko-client-ip-sig";
/// The header Fly's proxy sets to the address it accepted the connection from.
pub const FLY_CLIENT_IP: &str = "fly-client-ip";

type HmacSha256 = Hmac<Sha256>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Oidc {
    client: OidcClient,
    name: String,
}

struct Pending {
    state: String,
    nonce: String,
    verifier: Secret,
    return_to: String,
    created: DateTime<Utc>,
}

/// A small fixed-window limiter per key (a client address, or the hash of an email).
#[derive(Default)]
pub(crate) struct RateLimiter {
    windows: Mutex<HashMap<String, (DateTime<Utc>, u32)>>,
}

impl RateLimiter {
    /// `Err(seconds to wait)` when `who` is over the limit.
    fn hit(&self, who: &str, now: DateTime<Utc>) -> Result<(), i64> {
        self.hit_in(who, now, RATE_LIMIT, RATE_WINDOW)
    }

    /// [`RateLimiter::hit`] with its own limit and window.
    pub(crate) fn hit_in(
        &self,
        who: &str,
        now: DateTime<Utc>,
        limit: u32,
        window: Duration,
    ) -> Result<(), i64> {
        let mut map = lock(&self.windows);
        if map.len() > 10_000 {
            map.retain(|_, (start, _)| now - *start < window);
        }
        let entry = map.entry(who.to_owned()).or_insert((now, 0));
        if now - entry.0 >= window {
            *entry = (now, 0);
        }
        entry.1 += 1;
        if entry.1 > limit {
            Err((window - (now - entry.0)).num_seconds().max(1))
        } else {
            Ok(())
        }
    }
}

/// Everything sign-in needs. Built by the host and attached to the router's authenticator
/// with [`SignIn::wrap`], so `ApiState` keeps its shape.
pub struct SignIn {
    oidc: Option<Oidc>,
    sessions: Arc<dyn SessionStore>,
    directory: Arc<ApiDirectory>,
    pub(crate) scim: Scim,
    pub(crate) secrets: Arc<dyn SecretStore>,
    dev_tokens: bool,
    secure_cookies: bool,
    public_origin: Option<String>,
    /// Where the app is served from when that is not the server itself (`KO_APP_URL`, docs/DEPLOY-EDGE.md:
    /// the static front end on a Cloudflare Worker). Cookie requests may come from it too, and
    /// links in mail point at it.
    app_origin: Option<String>,
    login_key: String,
    pending: Mutex<HashMap<String, Pending>>,
    limiter: RateLimiter,
    clock: Arc<dyn Clock>,
    /// Sign-in links (spec 0208): where tokens are kept, who sends the mail, and the limits.
    pub(crate) magic: Arc<dyn MagicTokens>,
    pub(crate) mailer: Option<Arc<dyn Mailer>>,
    pub(crate) mail_tasks: tokio::sync::Mutex<tokio::task::JoinSet<()>>,
    pub(crate) email_limiter: RateLimiter,
    pub(crate) start_limiter: RateLimiter,
    pub(crate) start_floor: std::time::Duration,
    /// Spec 0217: how the real client address is found (see [`SignIn::client_key`]).
    trust_fly: bool,
    edge_secret: Option<Secret>,
    /// Daily caps on link mail, kept where the sessions are (Postgres in production).
    pub(crate) counts: Arc<dyn SignInCounts>,
    pub(crate) link_caps: LinkCaps,
    /// Personal MCP tokens (spec 0217).
    pub(crate) personal_tokens: Arc<dyn PersonalTokens>,
    /// Failed bearer tokens per client.
    bearer_failures: Mutex<HashMap<String, (DateTime<Utc>, u32)>>,
    /// Where a refused sign-in that names no workspace is audited (the server's own workspace).
    audit_tenant: Option<TenantId>,
    /// Refusals audited per tenant per window, and how many were left out since the last entry.
    refusals: Mutex<HashMap<TenantId, RefusalWindow>>,
}

/// One tenant's refusal window: when it began, entries written, entries left out.
type RefusalWindow = (DateTime<Utc>, u32, u32);

/// Daily caps on sign-in link requests (spec 0217).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LinkCaps {
    pub per_address: u32,
    pub per_ip: u32,
}

impl Default for LinkCaps {
    fn default() -> Self {
        Self {
            per_address: LINKS_PER_ADDRESS_PER_DAY,
            per_ip: LINKS_PER_IP_PER_DAY,
        }
    }
}

impl SignIn {
    /// Sign-in without a provider yet (cookies, SCIM). `secrets` holds the SCIM tokens.
    pub fn new(runtime: Runtime, secrets: Arc<dyn SecretStore>) -> Result<Self, ApiError> {
        let sessions: Arc<dyn SessionStore> = Arc::new(MemorySessions::default());
        let magic: Arc<dyn MagicTokens> = sessions
            .magic_tokens()
            .unwrap_or_else(|| Arc::new(MemoryMagicTokens::new()));
        let directory = Arc::new(ApiDirectory::new(runtime, secrets.clone()));
        let scim = Scim::new(directory.clone(), sessions.clone(), ScimConfig::default());
        // No randomness means no safe cookies: refuse to build rather than sign with a
        // predictable key.
        let login_key = random_token(32).ok_or_else(|| {
            tracing::error!("no source of randomness for the login cookie key");
            ApiError::internal()
        })?;
        Ok(Self {
            oidc: None,
            sessions,
            directory,
            scim,
            secrets,
            dev_tokens: false,
            secure_cookies: true,
            public_origin: None,
            app_origin: None,
            login_key,
            pending: Mutex::default(),
            limiter: RateLimiter::default(),
            clock: Arc::new(SystemClock),
            magic,
            mailer: None,
            mail_tasks: tokio::sync::Mutex::default(),
            email_limiter: RateLimiter::default(),
            start_limiter: RateLimiter::default(),
            start_floor: crate::magic::START_FLOOR,
            trust_fly: false,
            edge_secret: None,
            counts: Arc::new(MemorySignInCounts::new()),
            link_caps: LinkCaps::default(),
            personal_tokens: Arc::new(MemoryPersonalTokens::new()),
            bearer_failures: Mutex::default(),
            audit_tenant: None,
            refusals: Mutex::default(),
        })
    }

    /// Configuration from the process environment: `KO_OIDC_ISSUER`, `KO_OIDC_CLIENT_ID`,
    /// `KO_OIDC_CLIENT_SECRET`, `KO_OIDC_NAME`, `KO_OIDC_ALLOWED_DOMAINS` (comma separated),
    /// `KO_PUBLIC_URL`, `KO_INSECURE_COOKIES=1`. `dev_tokens` says whether the host also
    /// accepts dev bearer tokens (it is only reported to the sign-in page).
    pub fn from_env(
        runtime: Runtime,
        secrets: Arc<dyn SecretStore>,
        dev_tokens: bool,
    ) -> Result<Self, ApiError> {
        Self::from_lookup(runtime, secrets, dev_tokens, &|name| {
            std::env::var(name).ok().filter(|v| !v.trim().is_empty())
        })
    }

    /// [`SignIn::from_env`] with the variable lookup injected.
    pub fn from_lookup(
        runtime: Runtime,
        secrets: Arc<dyn SecretStore>,
        dev_tokens: bool,
        get: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, ApiError> {
        let get = |name: &str| get(name).filter(|v| !v.trim().is_empty());
        let mut s = Self::new(runtime, secrets)?;
        // The dev token box (spec 0217): shown only when allowed. Unset, it is allowed only on a
        // server whose sole way in is the token (no mail, no OpenID Connect).
        let other_way_in = get("KO_MAIL_PROVIDER").is_some() || get("KO_OIDC_ISSUER").is_some();
        let token_box = match on_off(&get, "KO_DEV_TOKEN_SIGNIN")? {
            Some(on) => on,
            None => !other_way_in,
        };
        s = s.with_dev_tokens(dev_tokens && token_box);
        // Fly's header is trusted on Fly (Fly sets FLY_APP_NAME on every Machine) unless told.
        let trust_fly = match on_off(&get, "KO_TRUST_FLY_CLIENT_IP")? {
            Some(on) => on,
            None => get("FLY_APP_NAME").is_some(),
        };
        s = s.with_trust_fly(trust_fly);
        if let Some(secret) = get("KO_EDGE_SECRET") {
            if secret.trim().len() < 32 {
                return Err(ApiError::bad_request(
                    "KO_EDGE_SECRET is too short: use at least 32 random characters",
                ));
            }
            s = s.with_edge_secret(Secret::new(secret.trim()));
        }
        let mut caps = LinkCaps::default();
        if let Some(n) = count_setting(&get, "KO_SIGNIN_LINKS_PER_ADDRESS_PER_DAY")? {
            caps.per_address = n;
        }
        if let Some(n) = count_setting(&get, "KO_SIGNIN_LINKS_PER_IP_PER_DAY")? {
            caps.per_ip = n;
        }
        s.link_caps = caps;
        if let Some(url) = get("KO_PUBLIC_URL") {
            s = s.with_public_url(&url)?;
        }
        if let Some(url) = get("KO_APP_URL") {
            s = s.with_app_url(&url)?;
        }
        if get("KO_INSECURE_COOKIES").as_deref() == Some("1") {
            s = s.insecure_cookies();
        }
        if let Some(provider) = get("KO_MAIL_PROVIDER") {
            let mailer = mailer_from(&provider, &get, s.public_origin.as_deref())?;
            s = s.with_mailer(mailer);
        }
        if let Some(issuer) = get("KO_OIDC_ISSUER") {
            let client_id = get("KO_OIDC_CLIENT_ID").ok_or_else(|| {
                ApiError::bad_request(
                    "KO_OIDC_CLIENT_ID is not set: KO_OIDC_ISSUER needs a client id",
                )
            })?;
            let public = s.public_origin.clone().ok_or_else(|| {
                ApiError::bad_request(
                    "KO_PUBLIC_URL is not set: sign-in needs the server's public URL",
                )
            })?;
            let mut provider = OidcProvider::new(issuer, client_id);
            provider.name =
                get("KO_OIDC_NAME").unwrap_or_else(|| "your identity provider".to_owned());
            provider.client_secret = get("KO_OIDC_CLIENT_SECRET").map(Secret::new);
            if let Some(domains) = get("KO_OIDC_ALLOWED_DOMAINS") {
                provider.allowed_domains = domains
                    .split(',')
                    .map(|d| d.trim().to_ascii_lowercase())
                    .filter(|d| !d.is_empty())
                    .collect();
            }
            let client = OidcClient::new(
                provider,
                format!("{}/auth/callback", public.trim_end_matches('/')),
            )
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
            s = s.with_oidc(client);
        }
        Ok(s)
    }

    pub fn with_oidc(mut self, client: OidcClient) -> Self {
        let name = client.provider().name.clone();
        self.oidc = Some(Oidc { client, name });
        self
    }

    /// The server's public URL (`https://ko.example.com`): the origin cookie requests must
    /// come from. Without it the `Host` header of the request is the reference.
    pub fn with_public_url(mut self, url: &str) -> Result<Self, ApiError> {
        let parsed = url::Url::parse(url)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some())
            .ok_or_else(|| ApiError::bad_request("KO_PUBLIC_URL is not a valid http(s) URL"))?;
        self.public_origin = Some(parsed.origin().ascii_serialization());
        Ok(self)
    }

    /// Where the app's pages are served from when that is not this server (`https://app.example.com`,
    /// a static front end that passes `/v1` and `/auth` through to here). Cookie requests from it
    /// pass the cross-site check, and links in mail open it. Only `https` (or `http` for a
    /// loopback address) is taken.
    pub fn with_app_url(mut self, url: &str) -> Result<Self, ApiError> {
        let parsed = url::Url::parse(url)
            .ok()
            .filter(|u| {
                u.host().is_some()
                    && (u.scheme() == "https"
                        || (u.scheme() == "http"
                            && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))))
            })
            .ok_or_else(|| ApiError::bad_request("KO_APP_URL is not a valid https URL"))?;
        self.app_origin = Some(parsed.origin().ascii_serialization());
        Ok(self)
    }

    /// Turns on sign-in by emailed link, sending through `mailer`. Needs the public URL (the
    /// link's origin): [`SignIn::with_public_url`] first.
    pub fn with_mailer(mut self, mailer: Arc<dyn Mailer>) -> Self {
        self.mailer = Some(mailer);
        self
    }

    /// Where one-time links are kept. [`SignIn::with_sessions`] takes the session store's own
    /// when it has one (Postgres); otherwise they stay in memory.
    pub fn with_magic_tokens(mut self, magic: Arc<dyn MagicTokens>) -> Self {
        self.magic = magic;
        self
    }

    /// The least time `POST /auth/magic/start` takes to answer (default 250 ms), so a known and
    /// an unknown address cannot be told apart by the time. Tests set it to zero.
    pub fn with_start_floor(mut self, floor: std::time::Duration) -> Self {
        self.start_floor = floor;
        self
    }

    /// Whether `/auth/config` offers the dev token box (spec 0217: only where it is allowed;
    /// [`SignIn::from_lookup`] reads `KO_DEV_TOKEN_SIGNIN`). The token works as a bearer either way.
    pub fn with_dev_tokens(mut self, on: bool) -> Self {
        self.dev_tokens = on;
        self
    }

    /// Trust `Fly-Client-IP` as the client's address (the server runs behind Fly's proxy).
    pub fn with_trust_fly(mut self, on: bool) -> Self {
        self.trust_fly = on;
        self
    }

    /// The secret the edge Worker signs its client-address header with (`KO_EDGE_SECRET`). With
    /// it, the header is trusted only when its signature verifies.
    pub fn with_edge_secret(mut self, secret: Secret) -> Self {
        self.edge_secret = Some(secret);
        self
    }

    /// Where refused sign-ins that name no workspace are audited: the server's own workspace.
    pub fn with_audit_tenant(mut self, tenant: TenantId) -> Self {
        self.audit_tenant = Some(tenant);
        self
    }

    /// Where the daily link counts are kept. [`SignIn::with_sessions`] takes the session store's
    /// own when it has one (Postgres); otherwise they are in memory.
    pub fn with_sign_in_counts(mut self, counts: Arc<dyn SignInCounts>) -> Self {
        self.counts = counts;
        self
    }

    /// Where personal MCP tokens are kept (see [`SignIn::with_sign_in_counts`]).
    pub fn with_personal_tokens(mut self, tokens: Arc<dyn PersonalTokens>) -> Self {
        self.personal_tokens = tokens;
        self
    }

    /// The daily caps on link requests: per address and per client address.
    pub fn with_link_caps(mut self, per_address: u32, per_ip: u32) -> Self {
        self.link_caps = LinkCaps {
            per_address,
            per_ip,
        };
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Replaces the in-memory sessions (a persistent store, or one with a test clock).
    pub fn with_sessions(mut self, sessions: Arc<dyn SessionStore>) -> Self {
        self.scim = Scim::new(
            self.directory.clone(),
            sessions.clone(),
            ScimConfig::default(),
        );
        if let Some(magic) = sessions.magic_tokens() {
            self.magic = magic;
        }
        if let Some(counts) = sessions.sign_in_counts() {
            self.counts = counts;
        }
        if let Some(tokens) = sessions.personal_tokens() {
            self.personal_tokens = tokens;
        }
        self.sessions = sessions;
        self
    }

    /// Omits `Secure` from cookies, for local http development only. Logged loudly.
    pub fn insecure_cookies(mut self) -> Self {
        tracing::warn!(
            "KO_INSECURE_COOKIES=1: session cookies are sent WITHOUT the Secure flag. \
             Use this for local http development only, never in production."
        );
        self.secure_cookies = false;
        self
    }

    /// The authenticator to put in `ApiState`: bearer tokens go to `bearer` (or are all
    /// refused when `None`), and the router gains cookie sessions and SCIM.
    pub fn wrap(self, bearer: Option<Arc<dyn Authenticator>>) -> Arc<dyn Authenticator> {
        Arc::new(WithSignIn {
            bearer,
            sign_in: self,
        })
    }

    pub fn sessions(&self) -> &Arc<dyn SessionStore> {
        &self.sessions
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    pub(crate) fn directory(&self) -> &Arc<ApiDirectory> {
        &self.directory
    }

    /// The server's own origin, when configured (`KO_PUBLIC_URL`).
    pub(crate) fn public_origin(&self) -> Option<&str> {
        self.public_origin.as_deref()
    }

    /// The origin links in mail open: the app's (`KO_APP_URL`) when set, else the server's own.
    pub(crate) fn link_origin(&self) -> Option<&str> {
        self.app_origin.as_deref().or(self.public_origin.as_deref())
    }

    /// Whether sign-in by emailed link is on: a mail provider is configured.
    pub fn magic_links_on(&self) -> bool {
        self.mailer.is_some()
    }

    // ---- cookies ----

    pub(crate) fn cookie(&self, name: &str, value: &str, path: &str, max_age: i64) -> HeaderValue {
        let secure = if self.secure_cookies { "; Secure" } else { "" };
        let text = format!(
            "{name}={value}; HttpOnly{secure}; SameSite=Lax; Path={path}; Max-Age={max_age}"
        );
        HeaderValue::from_str(&text).unwrap_or_else(|_| HeaderValue::from_static(""))
    }

    fn mac(&self, id: &str) -> Option<String> {
        let mut mac = HmacSha256::new_from_slice(self.login_key.as_bytes()).ok()?;
        mac.update(id.as_bytes());
        Some(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
    }

    /// The pending-login id in a `ko_login` cookie value, if its MAC verifies.
    fn login_id<'a>(&self, value: &'a str) -> Option<&'a str> {
        let (id, tag) = value.split_once('.')?;
        let expected = self.mac(id)?;
        let same: bool = expected.as_bytes().ct_eq(tag.as_bytes()).into();
        same.then_some(id)
    }

    pub(crate) fn rate_limit(&self, who: &str) -> Result<(), ApiError> {
        self.limiter.hit(who, self.now()).map_err(|wait| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "too many sign-in requests; try again shortly",
            )
            .with_details(json!({ "retry_after_seconds": wait }))
        })
    }

    // ---- request authentication ----

    /// The identity of a request that carries a valid session cookie, or `None` without one.
    /// A state-changing request also has to pass the CSRF check.
    pub(crate) async fn authenticate_cookie(
        &self,
        parts: &Parts,
    ) -> Result<Option<(Identity, [u8; 32], DateTime<Utc>)>, ApiError> {
        let Some(id) = cookie_value(&parts.headers, SESSION_COOKIE).and_then(SessionId::parse)
        else {
            return Ok(None);
        };
        let session = self.sessions.get(&id).await.map_err(|e| {
            tracing::error!(error = %e, "session store failure");
            ApiError::internal()
        })?;
        let Some(session) = session else {
            return Ok(None);
        };
        if !matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS) {
            self.check_csrf(parts)?;
        }
        Ok(Some((
            Identity {
                tenant: session.tenant,
                person: session.person,
            },
            id.digest(),
            session.created_at,
        )))
    }

    /// CSRF defence without tokens: the custom header cannot be sent cross-site without a
    /// CORS preflight (which this server never approves), and `Origin` must be our own.
    pub(crate) fn check_csrf(&self, parts: &Parts) -> Result<(), ApiError> {
        let refuse = || ApiError::new(StatusCode::FORBIDDEN, "csrf", "cross-site request refused");
        let header_ok = parts
            .headers
            .get("x-requested-with")
            .and_then(|v| v.to_str().ok())
            == Some("ko");
        if !header_ok {
            return Err(refuse());
        }
        let origin = parts
            .headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(refuse)?;
        if self
            .app_origin
            .as_deref()
            .is_some_and(|app| origin.eq_ignore_ascii_case(app))
        {
            return Ok(());
        }
        let same = match &self.public_origin {
            Some(public) => origin.eq_ignore_ascii_case(public),
            None => {
                let host = parts
                    .headers
                    .get(header::HOST)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(refuse)?;
                origin
                    .strip_prefix("https://")
                    .or_else(|| origin.strip_prefix("http://"))
                    .is_some_and(|authority| authority.eq_ignore_ascii_case(host))
            }
        };
        if same { Ok(()) } else { Err(refuse()) }
    }
}

/// The value of cookie `name` among all `Cookie` headers.
pub(crate) fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(n, _)| *n == name)
        .map(|(_, v)| v)
}

/// A `return_to` that stays on this origin: an absolute path, not `//host`, not a backslash
/// form, no control characters.
pub(crate) fn safe_return_to(raw: &str) -> bool {
    raw.len() <= MAX_RETURN_TO
        && raw.starts_with('/')
        && !raw.starts_with("//")
        && !raw.contains('\\')
        && !raw.chars().any(|c| c.is_control() || c.is_whitespace())
}

struct WithSignIn {
    bearer: Option<Arc<dyn Authenticator>>,
    sign_in: SignIn,
}

#[async_trait]
impl Authenticator for WithSignIn {
    async fn authenticate(&self, bearer: &str) -> Option<Identity> {
        match &self.bearer {
            Some(a) => a.authenticate(bearer).await,
            None => None,
        }
    }

    /// Ends every browser session of the person held by this process's session store, then
    /// whatever the bearer authenticator holds for them (spec 0196).
    async fn revoke(&self, identity: &Identity) -> Result<Revoked, ApiError> {
        let sessions = self
            .sign_in
            .sessions
            .revoke_all_for(identity.person)
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "could not revoke the sessions of an erased person");
                ApiError::internal()
            })?;
        let mut revoked = match &self.bearer {
            Some(a) => a.revoke(identity).await?,
            None => Revoked::default(),
        };
        revoked.sessions += sessions;
        // The person's own MCP tokens end with them (spec 0217).
        revoked.tokens += self
            .sign_in
            .personal_tokens
            .revoke_person(identity.person)
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "could not revoke a person's MCP tokens");
                ApiError::internal()
            })?;
        Ok(revoked)
    }

    fn is_break_glass(&self, identity: &Identity) -> bool {
        self.bearer
            .as_ref()
            .is_some_and(|a| a.is_break_glass(identity))
    }

    fn sign_in(&self) -> Option<&SignIn> {
        Some(&self.sign_in)
    }
}

/// The caller's address for rate limits (spec 0217): see [`SignIn::client_key`]. Without
/// sign-in configured, the socket peer.
pub(crate) struct ClientAddr(pub String);

impl FromRequestParts<ApiState> for ClientAddr {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &ApiState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(match state.auth.sign_in() {
            Some(si) => si.client_key(parts),
            None => peer_key(parts),
        }))
    }
}

/// The socket peer, as a limiter key.
fn peer_key(parts: &Parts) -> String {
    parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| ip_key(c.0.ip()))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The limiter key of an address: an IPv4 address as it is, an IPv6 address by its /64 (one
/// home or one host usually holds a whole /64, so counting single addresses would let one
/// client take thousands of turns). An IPv4 address mapped into IPv6 counts as IPv4.
pub(crate) fn ip_key(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = v6.segments();
                let net = std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0);
                format!("{net}/64")
            }
        },
    }
}

fn header_ip(parts: &Parts, name: &str) -> Option<IpAddr> {
    let value = parts.headers.get(name)?.to_str().ok()?.trim();
    (value.len() <= 64).then_some(())?;
    value.parse().ok()
}

/// Cloudflare's published address ranges (https://www.cloudflare.com/ips-v4 and ips-v6, read
/// 2026-12-14). Requests the edge Worker passes to Fly come from these. Keep it in step with
/// Cloudflare's list: `tests/signin_limits.rs` checks it parses and holds known edge addresses.
pub const CLOUDFLARE_RANGES: &[&str] = &[
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

/// `ip` is inside the CIDR range `range` (`a.b.c.d/n` or `x::/n`); a malformed range holds nothing.
pub fn in_range(ip: IpAddr, range: &str) -> bool {
    let Some((net, bits)) = range.split_once('/') else {
        return false;
    };
    let (Ok(net), Ok(bits)) = (net.parse::<IpAddr>(), bits.parse::<u32>()) else {
        return false;
    };
    match (ip, net) {
        (IpAddr::V4(ip), IpAddr::V4(net)) if bits <= 32 => {
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            u32::from(ip) & mask == u32::from(net) & mask
        }
        (IpAddr::V6(ip), IpAddr::V6(net)) if bits <= 128 => {
            let mask = u128::MAX.checked_shl(128 - bits).unwrap_or(0);
            u128::from(ip) & mask == u128::from(net) & mask
        }
        _ => false,
    }
}

/// Whether `ip` is one of Cloudflare's.
pub fn is_cloudflare(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    };
    CLOUDFLARE_RANGES.iter().any(|r| in_range(ip, r))
}

/// The signature the edge Worker sends with the client's address when it holds the shared
/// secret: base64url (no padding) of HMAC-SHA256(secret, `ko-client-ip:<address>`). The Worker
/// (`deploy/cloudflare/src/client-ip.js`) computes the same.
pub fn edge_signature(secret: &str, ip: &str) -> Option<String> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(b"ko-client-ip:");
    mac.update(ip.as_bytes());
    Some(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

/// `on`/`off` (also `1`/`0`, `true`/`false`); anything else names the variable.
fn on_off(get: &dyn Fn(&str) -> Option<String>, name: &str) -> Result<Option<bool>, ApiError> {
    match get(name).map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        None => Ok(None),
        Some("on" | "1" | "true" | "yes") => Ok(Some(true)),
        Some("off" | "0" | "false" | "no") => Ok(Some(false)),
        Some(_) => Err(ApiError::bad_request(format!(
            "{name} must be `on` or `off`"
        ))),
    }
}

/// A count of at least 1.
fn count_setting(
    get: &dyn Fn(&str) -> Option<String>,
    name: &str,
) -> Result<Option<u32>, ApiError> {
    match get(name) {
        None => Ok(None),
        Some(v) => v
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| *n >= 1)
            .map(Some)
            .ok_or_else(|| {
                ApiError::bad_request(format!("{name} must be a whole number, 1 or more"))
            }),
    }
}

impl SignIn {
    /// The client a request counts against (spec 0217), as a limiter key:
    ///
    /// 1. The edge Worker's `X-KO-Client-IP` (from Cloudflare's `CF-Connecting-IP`), when the
    ///    request provably came through it: with `KO_EDGE_SECRET` set, its `X-KO-Client-IP-Sig`
    ///    verifies; without one, Fly's header is trusted and names a Cloudflare address.
    /// 2. Fly's `Fly-Client-IP`, when trusted (the server runs on Fly).
    /// 3. The socket peer (local runs).
    pub(crate) fn client_key(&self, parts: &Parts) -> String {
        let fly = if self.trust_fly {
            header_ip(parts, FLY_CLIENT_IP)
        } else {
            None
        };
        if let Some(edge) = header_ip(parts, EDGE_CLIENT_IP) {
            let trusted = match &self.edge_secret {
                Some(secret) => {
                    let raw = parts
                        .headers
                        .get(EDGE_CLIENT_IP)
                        .and_then(|v| v.to_str().ok())
                        .map(str::trim)
                        .unwrap_or_default();
                    let sent = parts
                        .headers
                        .get(EDGE_CLIENT_IP_SIG)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    edge_signature(secret.expose(), raw)
                        .is_some_and(|want| bool::from(want.as_bytes().ct_eq(sent.as_bytes())))
                }
                None => fly.is_some_and(is_cloudflare),
            };
            if trusted {
                return ip_key(edge);
            }
        }
        match fly {
            Some(ip) => ip_key(ip),
            None => peer_key(parts),
        }
    }

    /// `Err(429)` while `client` has presented too many bad bearer tokens.
    pub(crate) fn bearer_allowed(&self, client: &str) -> Result<(), ApiError> {
        let now = self.now();
        let map = lock(&self.bearer_failures);
        match map.get(client) {
            Some((start, n)) if *n >= BEARER_FAILURES && now - *start < BEARER_WINDOW => {
                let wait = (BEARER_WINDOW - (now - *start)).num_seconds().max(1);
                Err(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "rate_limited",
                    "too many sign-in attempts from here; try again later",
                )
                .with_details(json!({ "retry_after_seconds": wait })))
            }
            _ => Ok(()),
        }
    }

    /// Counts one bad bearer token from `client`.
    pub(crate) fn bearer_failed(&self, client: &str) {
        let now = self.now();
        let mut map = lock(&self.bearer_failures);
        if map.len() > 10_000 {
            map.retain(|_, (start, _)| now - *start < BEARER_WINDOW);
        }
        let entry = map.entry(client.to_owned()).or_insert((now, 0));
        if now - entry.0 >= BEARER_WINDOW {
            *entry = (now, 0);
        }
        entry.1 = entry.1.saturating_add(1);
    }

    /// Counts a link request against the daily caps (both counts are always taken, so a known and
    /// an unknown address cost the same). True when both are within their cap; a store that
    /// fails counts as over (nothing is sent).
    pub(crate) async fn within_link_caps(&self, email: &str, client: &str) -> bool {
        let day = self.now().date_naive();
        let by_address = self
            .counts
            .bump(
                "link_email",
                &ko_auth::count_key(&format!("email:{email}")),
                day,
            )
            .await;
        let by_client = self
            .counts
            .bump("link_ip", &ko_auth::count_key(&format!("ip:{client}")), day)
            .await;
        match (by_address, by_client) {
            (Ok(a), Ok(c)) => a <= self.link_caps.per_address && c <= self.link_caps.per_ip,
            _ => {
                tracing::error!("the sign-in count store failed; no link was sent");
                false
            }
        }
    }

    /// Audits a sign-in (`audit: signin (<method>)`), the person as actor. A failure is logged:
    /// the person is signed in either way.
    pub(crate) async fn audit_signin(
        &self,
        state: &ApiState,
        tenant: TenantId,
        person: PersonId,
        method: &str,
    ) {
        let rt = match state.runtime.tenant(tenant).await {
            Ok(rt) => rt,
            Err(e) => {
                tracing::warn!(error = %e, "could not audit a sign-in");
                return;
            }
        };
        if let Err(e) = crate::audit::record_by(
            &rt,
            Actor::Person(person),
            "signin",
            Some(method),
            json!({ "person": person, "method": method }),
        )
        .await
        {
            tracing::warn!(error = %e, "could not audit a sign-in");
        }
    }

    /// Audits a refused sign-in (`audit: signin_refused (<code>[, person <id>][; N more not
    /// recorded])`) in `tenant`, or the server's own workspace when the refusal names none. At most
    /// [`REFUSALS_AUDITED`] entries per tenant per window, so a flood of bad tries cannot flood
    /// the ledger; the next entry says how many were left out. Never an address or a token.
    pub(crate) async fn audit_refusal(
        &self,
        state: &ApiState,
        who: Option<(TenantId, Option<PersonId>)>,
        code: &str,
    ) {
        let Some(tenant) = who.map(|w| w.0).or(self.audit_tenant) else {
            return;
        };
        let person = who.and_then(|w| w.1);
        let now = self.now();
        let left_out = {
            let mut map = lock(&self.refusals);
            let entry = map.entry(tenant).or_insert((now, 0, 0));
            if now - entry.0 >= REFUSAL_WINDOW {
                entry.0 = now;
                entry.1 = 0;
            }
            if entry.1 >= REFUSALS_AUDITED {
                entry.2 = entry.2.saturating_add(1);
                return;
            }
            entry.1 += 1;
            std::mem::take(&mut entry.2)
        };
        let mut note = code.to_owned();
        if let Some(p) = person {
            note.push_str(&format!(", person {p}"));
        }
        if left_out > 0 {
            note.push_str(&format!("; {left_out} more not recorded"));
        }
        let rt = match state.runtime.tenant(tenant).await {
            Ok(rt) => rt,
            Err(e) => {
                tracing::warn!(error = %e, "could not audit a refused sign-in");
                return;
            }
        };
        if let Err(e) = crate::audit::record_by(
            &rt,
            Actor::System,
            "signin_refused",
            Some(&note),
            json!({ "code": code, "person": person, "not_recorded_before": left_out }),
        )
        .await
        {
            tracing::warn!(error = %e, "could not audit a refused sign-in");
        }
    }
}

/// The mailer `KO_MAIL_PROVIDER` names (`resend`), from `KO_MAIL_API_KEY` and `KO_MAIL_FROM`.
/// Links need the server's public URL, so that is required too. Messages name variables, never
/// their values.
fn mailer_from(
    provider: &str,
    get: &dyn Fn(&str) -> Option<String>,
    public_origin: Option<&str>,
) -> Result<Arc<dyn Mailer>, ApiError> {
    if !provider.trim().eq_ignore_ascii_case("resend") {
        return Err(ApiError::bad_request(
            "KO_MAIL_PROVIDER must be `resend` (or unset)",
        ));
    }
    let key = get("KO_MAIL_API_KEY").ok_or_else(|| {
        ApiError::bad_request("KO_MAIL_API_KEY is not set: KO_MAIL_PROVIDER needs it")
    })?;
    let from = get("KO_MAIL_FROM")
        .map(|f| f.trim().to_owned())
        .filter(|f| !f.is_empty() && f.len() <= 200 && !f.chars().any(char::is_control))
        .ok_or_else(|| {
            ApiError::bad_request("KO_MAIL_FROM is not set or is not a sender address")
        })?;
    if public_origin.is_none() {
        return Err(ApiError::bad_request(
            "KO_PUBLIC_URL is not set: links in mail need the server's public URL",
        ));
    }
    let mailer = ResendMailer::new(Secret::new(key.trim()), from)
        .map_err(|_| ApiError::bad_request("the mail sender could not be built"))?;
    Ok(Arc::new(mailer))
}

pub(crate) fn no_store(mut r: Response) -> Response {
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

pub(crate) fn redirect(to: &str, cookies: Vec<HeaderValue>) -> Response {
    let mut r = Response::new(axum::body::Body::empty());
    *r.status_mut() = StatusCode::FOUND;
    if let Ok(v) = HeaderValue::from_str(to) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    for c in cookies {
        r.headers_mut().append(header::SET_COOKIE, c);
    }
    no_store(r)
}

/// [`refused`], with the refusal audited (spec 0217).
async fn refuse(
    state: &ApiState,
    si: &SignIn,
    who: Option<(TenantId, Option<PersonId>)>,
    code: &str,
) -> Response {
    si.audit_refusal(state, who, code).await;
    refused(si, code)
}

fn refused(si: &SignIn, code: &str) -> Response {
    redirect(
        &format!("/?signin_error={code}"),
        vec![si.cookie(LOGIN_COOKIE, "", "/auth", 0)],
    )
}

pub(crate) fn not_configured() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "not_configured",
        "sign-in is not configured on this server",
    )
}

// ---------------------------------------------------------------- routes

/// `GET /auth/config`: what the sign-in page offers: `oidc`, `provider_name`, `dev_tokens`, and
/// `magic_link: true` when sign-in by emailed link is on. The key is absent, not false, when it is
/// off: `tests/auth.rs` pins the exact body of a server without it (spec 0208).
pub async fn config(State(state): State<ApiState>) -> Response {
    let mut body = match state.auth.sign_in() {
        Some(si) => json!({
            "oidc": si.oidc.is_some(),
            "provider_name": si.oidc.as_ref().map(|o| o.name.clone()),
            "dev_tokens": si.dev_tokens,
        }),
        // A bearer-only server (tests, dev): the token field is all there is.
        None => {
            json!({ "oidc": false, "provider_name": null, "dev_tokens": true })
        }
    };
    if state.auth.sign_in().is_some_and(SignIn::magic_links_on)
        && let Some(map) = body.as_object_mut()
    {
        map.insert("magic_link".to_owned(), json!(true));
    }
    no_store(Json(body).into_response())
}

#[derive(Deserialize)]
pub struct LoginQuery {
    return_to: Option<String>,
}

/// `GET /auth/login?return_to=/path`
pub async fn login(
    State(state): State<ApiState>,
    ClientAddr(addr): ClientAddr,
    Query(q): Query<LoginQuery>,
) -> Result<Response, ApiError> {
    let si = state.auth.sign_in().ok_or_else(not_configured)?;
    si.rate_limit(&addr)?;
    let oidc = si.oidc.as_ref().ok_or_else(not_configured)?;
    // No return_to, or an empty one, means the front page.
    let return_to = q
        .return_to
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| "/".to_owned());
    if !safe_return_to(&return_to) {
        return Err(ApiError::bad_request(
            "return_to must be a path on this site",
        ));
    }
    let request = oidc.client.begin().await.map_err(|e| {
        tracing::error!(error = %e, "could not start sign-in");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "sign_in_unavailable",
            "the identity provider is not reachable",
        )
    })?;
    let id = random_token(24).ok_or_else(ApiError::internal)?;
    let now = si.now();
    {
        let mut pending = lock(&si.pending);
        pending.retain(|_, p| now - p.created < LOGIN_TTL);
        if pending.len() >= MAX_PENDING {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "too many sign-in requests; try again shortly",
            ));
        }
        pending.insert(
            id.clone(),
            Pending {
                state: request.state.clone(),
                nonce: request.nonce.clone(),
                verifier: Secret::new(request.code_verifier.clone()),
                return_to,
                created: now,
            },
        );
    }
    let tag = si.mac(&id).ok_or_else(ApiError::internal)?;
    let cookie = si.cookie(
        LOGIN_COOKIE,
        &format!("{id}.{tag}"),
        "/auth",
        LOGIN_TTL.num_seconds(),
    );
    Ok(redirect(&request.url, vec![cookie]))
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

fn token_code(e: TokenError) -> &'static str {
    match e {
        TokenError::UnverifiedEmail => "email_unverified",
        TokenError::DomainNotAllowed => "domain_not_allowed",
        _ => "token_invalid",
    }
}

/// Whether `person` is marked erased in `tenant`'s graph (one point read).
pub(crate) async fn erased_at_sign_in(
    state: &ApiState,
    tenant: ko_kernel::TenantId,
    person: ko_kernel::PersonId,
) -> Result<bool, ApiError> {
    let rt = state.runtime.tenant(tenant).await?;
    let system = rt.ctx(ko_kernel::Actor::System);
    Ok(rt.graph.person_standing(&system, person).await?.erased)
}

/// `GET /auth/callback`
pub async fn callback(
    State(state): State<ApiState>,
    ClientAddr(addr): ClientAddr,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> Result<Response, ApiError> {
    let si = state.auth.sign_in().ok_or_else(not_configured)?;
    si.rate_limit(&addr)?;
    let oidc = si.oidc.as_ref().ok_or_else(not_configured)?;

    // The login this browser started, used up whatever happens next.
    let pending = cookie_value(&headers, LOGIN_COOKIE)
        .and_then(|v| si.login_id(v))
        .and_then(|id| lock(&si.pending).remove(id))
        .filter(|p| si.now() - p.created < LOGIN_TTL);
    let Some(pending) = pending else {
        return Ok(refuse(&state, si, None, "login_expired").await);
    };
    let state_ok: bool = q
        .state
        .as_deref()
        .map(|s| s.as_bytes().ct_eq(pending.state.as_bytes()).into())
        .unwrap_or(false);
    if !state_ok {
        tracing::warn!("sign-in callback with a state that does not match");
        return Ok(refuse(&state, si, None, "state_mismatch").await);
    }
    if q.error.is_some() {
        // The provider refused or the person cancelled; its text is not shown.
        return Ok(refuse(&state, si, None, "provider_denied").await);
    }
    let Some(code) = q
        .code
        .as_deref()
        .filter(|c| !c.is_empty() && c.len() <= 2048)
    else {
        return Ok(refuse(&state, si, None, "provider_error").await);
    };
    let claims = match oidc
        .client
        .complete(code, pending.verifier.expose(), &pending.nonce)
        .await
    {
        Ok(c) => c,
        Err(AuthError::Token(e)) => {
            tracing::warn!(reason = e.code(), "ID token refused");
            return Ok(refuse(&state, si, None, token_code(e)).await);
        }
        Err(e) => {
            tracing::warn!(error = %e, "sign-in failed at the provider");
            return Ok(refuse(&state, si, None, "provider_error").await);
        }
    };
    let signed_in = match resolve_sign_in(&*si.directory, &claims).await {
        Ok(s) => s,
        Err(SignInError::Refused(r)) => {
            tracing::info!(reason = r.code(), "sign-in refused");
            return Ok(refuse(&state, si, None, r.code()).await);
        }
        Err(SignInError::Directory(e)) => {
            tracing::error!(error = %e, "sign-in directory failure");
            return Ok(refuse(&state, si, None, "server_error").await);
        }
    };
    // A person `erase_person` erased does not get a session (spec 0189): the directory entry
    // stays, so the provider still knows them, but there is nothing for them to come back to.
    match erased_at_sign_in(&state, signed_in.tenant, signed_in.person).await {
        Ok(false) => {}
        Ok(true) => {
            tracing::info!(tenant = %signed_in.tenant, "sign-in refused: person erased");
            return Ok(refuse(
                &state,
                si,
                Some((signed_in.tenant, Some(signed_in.person))),
                "person_erased",
            )
            .await);
        }
        Err(e) => {
            tracing::error!(error = %e, "could not check whether the person was erased");
            return Ok(refuse(&state, si, None, "server_error").await);
        }
    }
    let id = si
        .sessions
        .create(signed_in.tenant, signed_in.person)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "could not create a session");
            ApiError::internal()
        })?;
    tracing::info!(tenant = %signed_in.tenant, person = %signed_in.person, "signed in");
    si.audit_signin(&state, signed_in.tenant, signed_in.person, "oidc")
        .await;
    if let Err(e) = si
        .directory
        .touch_sign_in(signed_in.tenant, signed_in.person, si.now())
        .await
    {
        tracing::warn!(error = %e, "could not record the sign-in time");
    }
    let max_age = ko_auth::ABSOLUTE_LIFETIME.num_seconds();
    let target = if safe_return_to(&pending.return_to) {
        pending.return_to
    } else {
        "/".to_owned()
    };
    Ok(redirect(
        &target,
        vec![
            si.cookie(SESSION_COOKIE, id.as_str(), "/", max_age),
            si.cookie(LOGIN_COOKIE, "", "/auth", 0),
        ],
    ))
}

/// `POST /auth/logout`: ends the session in the cookie and clears it.
pub async fn logout(
    State(state): State<ApiState>,
    ClientAddr(addr): ClientAddr,
    parts: Parts,
) -> Result<Response, ApiError> {
    let si = state.auth.sign_in().ok_or_else(not_configured)?;
    si.rate_limit(&addr)?;
    if let Some(id) = cookie_value(&parts.headers, SESSION_COOKIE).and_then(SessionId::parse) {
        si.check_csrf(&parts)?;
        si.sessions.revoke(&id).await.map_err(|e| {
            tracing::error!(error = %e, "could not revoke a session");
            ApiError::internal()
        })?;
    }
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut()
        .append(header::SET_COOKIE, si.cookie(SESSION_COOKIE, "", "/", 0));
    Ok(no_store(r))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod client_ip_tests {
    use super::*;

    #[test]
    fn cloudflare_ranges_parse_and_match() {
        // Every range in the checked-in list is well formed.
        for r in CLOUDFLARE_RANGES {
            let (net, bits) = r.split_once('/').unwrap();
            let net: IpAddr = net.parse().unwrap();
            let bits: u32 = bits.parse().unwrap();
            assert!(bits <= if net.is_ipv4() { 32 } else { 128 }, "{r}");
            assert!(in_range(net, r), "{r} holds its own address");
        }
        // Known edge addresses are in; ordinary ones are not.
        for ip in [
            "104.16.1.1",
            "172.64.0.10",
            "162.158.9.9",
            "2606:4700::1111",
            "::ffff:104.16.1.1",
        ] {
            assert!(is_cloudflare(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "198.51.100.1",
            "8.8.8.8",
            "104.32.0.1",
            "2001:db8::1",
            "10.0.0.1",
        ] {
            assert!(!is_cloudflare(ip.parse().unwrap()), "{ip}");
        }
        assert!(!in_range("1.2.3.4".parse().unwrap(), "nonsense"));
        assert!(!in_range("1.2.3.4".parse().unwrap(), "1.2.3.0/40"));
        assert!(in_range("1.2.3.4".parse().unwrap(), "0.0.0.0/0"));
    }

    #[test]
    fn ipv6_counts_per_64_and_mapped_ipv4_as_ipv4() {
        assert_eq!(
            ip_key("2001:db8:1:2::5".parse().unwrap()),
            "2001:db8:1:2::/64"
        );
        assert_eq!(
            ip_key("2001:db8:1:2:ffff::1".parse().unwrap()),
            ip_key("2001:db8:1:2::9".parse().unwrap())
        );
        assert_eq!(ip_key("::ffff:203.0.113.7".parse().unwrap()), "203.0.113.7");
        assert_eq!(ip_key("203.0.113.7".parse().unwrap()), "203.0.113.7");
    }

    #[test]
    fn the_edge_signature_matches_the_worker() {
        // The same vector as deploy/cloudflare/test/client-ip.test.mjs.
        assert_eq!(
            edge_signature("0217-edge-secret-for-tests-only-xxxxxxxx", "203.0.113.7").unwrap(),
            "_3nEVIpleAT6Cbzxr_J1xHRGxykykm08f5nHiampoPQ"
        );
    }
}
