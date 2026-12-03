//! OpenID Connect relying party: discovery, authorization request with PKCE, code exchange
//! and ID-token validation.
//!
//! Validation order for an ID token: header algorithm (RS256 and ES256 only; `none` and HS*
//! never), the signing key by `kid` from the provider's own JWKS (nothing in the token's
//! header is trusted: no embedded `jwk`, `jku` or `x5u`), the signature, then `iss`, `aud`
//! (and `azp` when several), `exp`, `iat`, `nbf`, `nonce`, `email_verified` and the allowed
//! domains. Time checks use the injected [`Clock`] with a 60 s skew.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use jsonwebtoken::jwk::{AlgorithmParameters, EllipticCurve, Jwk};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::clock::{Clock, SystemClock};
use crate::error::{AuthError, TokenError};
use crate::secret::{Secret, random_token};

/// Allowed clock skew for `exp`, `iat` and `nbf`.
const SKEW_SECS: i64 = 60;
/// A cached JWKS older than this is refreshed on next use.
const JWKS_MAX_AGE_SECS: i64 = 3600;
/// Largest discovery, JWKS or token response.
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// One configured identity provider.
#[derive(Debug, Clone)]
pub struct OidcProvider {
    /// What the sign-in button says ("Google").
    pub name: String,
    /// The issuer URL. Discovery is `<issuer>/.well-known/openid-configuration`, and the
    /// discovery document and every ID token must name exactly this issuer.
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<Secret>,
    pub scopes: Vec<String>,
    /// Email domains that may sign in through this provider. Empty: any (the tenant
    /// registry still decides which workspace, if any, the domain belongs to).
    pub allowed_domains: Vec<String>,
}

impl OidcProvider {
    pub fn new(issuer: impl Into<String>, client_id: impl Into<String>) -> Self {
        Self {
            name: "your identity provider".to_owned(),
            issuer: issuer.into(),
            client_id: client_id.into(),
            client_secret: None,
            scopes: vec!["openid".into(), "email".into(), "profile".into()],
            allowed_domains: Vec::new(),
        }
    }
}

/// The browser redirect to start a sign-in, and what must be kept server-side until the
/// provider sends the browser back.
#[derive(Debug, Clone)]
pub struct AuthRequest {
    pub url: String,
    pub state: String,
    pub nonce: String,
    pub code_verifier: String,
}

/// The verified identity in an ID token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdClaims {
    pub subject: String,
    /// Lower case; the provider has verified it.
    pub email: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone)]
struct Endpoints {
    authorization: Url,
    token: Url,
    jwks: Url,
}

#[derive(Default)]
struct JwksCache {
    keys: Vec<Jwk>,
    fetched_at: Option<DateTime<Utc>>,
}

pub struct OidcClient {
    provider: OidcProvider,
    redirect_uri: String,
    http: reqwest::Client,
    clock: Arc<dyn Clock>,
    endpoints: Mutex<Option<Endpoints>>,
    jwks: Mutex<JwksCache>,
    min_refresh: chrono::Duration,
}

impl std::fmt::Debug for OidcClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcClient")
            .field("provider", &self.provider)
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// https, or http to a loopback host (local development and tests); no credentials in it.
fn checked_url(raw: &str, what: &'static str) -> Result<Url, AuthError> {
    let url = Url::parse(raw).map_err(|_| AuthError::Config(what))?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(AuthError::Config(what));
    }
    let loopback = match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err(AuthError::Config(what)),
    };
    match url.scheme() {
        "https" => Ok(url),
        "http" if loopback => Ok(url),
        _ => Err(AuthError::Config(what)),
    }
}

fn domain_of(email: &str) -> Option<&str> {
    let (local, domain) = email.rsplit_once('@')?;
    (!local.is_empty() && !domain.is_empty() && !domain.contains('@')).then_some(domain)
}

impl OidcClient {
    /// `redirect_uri` is the absolute callback URL registered with the provider.
    pub fn new(provider: OidcProvider, redirect_uri: impl Into<String>) -> Result<Self, AuthError> {
        let redirect_uri = redirect_uri.into();
        checked_url(&provider.issuer, "the issuer must be an https URL")?;
        checked_url(&redirect_uri, "the redirect URI must be an https URL")?;
        if provider.client_id.trim().is_empty() {
            return Err(AuthError::Config("the client id is empty"));
        }
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| AuthError::Config("the HTTP client could not be built"))?;
        Ok(Self {
            provider,
            redirect_uri,
            http,
            clock: Arc::new(SystemClock),
            endpoints: Mutex::new(None),
            jwks: Mutex::new(JwksCache::default()),
            min_refresh: chrono::Duration::seconds(30),
        })
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The shortest time between two JWKS fetches. An unknown `kid` refreshes the cache only
    /// when this much time has passed since the last fetch, so a flood of forged tokens
    /// cannot make the server flood the provider. Default 30 s.
    pub fn with_jwks_min_refresh(mut self, every: Duration) -> Self {
        self.min_refresh = chrono::Duration::from_std(every).unwrap_or(chrono::Duration::zero());
        self
    }

    pub fn provider(&self) -> &OidcProvider {
        &self.provider
    }

    async fn get_json(&self, url: &Url) -> Result<Value, AuthError> {
        let response = self
            .http
            .get(url.clone())
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|_| AuthError::Provider("the request failed"))?;
        read_json(response).await
    }

    async fn endpoints(&self) -> Result<Endpoints, AuthError> {
        if let Some(e) = lock(&self.endpoints).clone() {
            return Ok(e);
        }
        self.fetch_endpoints().await
    }

    /// Fetches and checks the discovery document. Called lazily; call it at startup to fail
    /// early on a wrong issuer.
    pub async fn discover(&self) -> Result<(), AuthError> {
        self.fetch_endpoints().await.map(|_| ())
    }

    async fn fetch_endpoints(&self) -> Result<Endpoints, AuthError> {
        let base = self.provider.issuer.trim_end_matches('/');
        let url = checked_url(
            &format!("{base}/.well-known/openid-configuration"),
            "the issuer must be an https URL",
        )?;
        let doc = self.get_json(&url).await?;
        let field = |name: &str| doc.get(name).and_then(Value::as_str);
        if field("issuer") != Some(self.provider.issuer.as_str()) {
            return Err(AuthError::Provider(
                "the discovery document names a different issuer",
            ));
        }
        let url_of = |name: &str| {
            field(name)
                .ok_or(AuthError::Provider("the discovery document is incomplete"))
                .and_then(|u| checked_url(u, "the discovery document has an unusable URL"))
        };
        let found = Endpoints {
            authorization: url_of("authorization_endpoint")?,
            token: url_of("token_endpoint")?,
            jwks: url_of("jwks_uri")?,
        };
        *lock(&self.endpoints) = Some(found.clone());
        Ok(found)
    }

    /// Starts a sign-in: a fresh `state`, `nonce` and PKCE verifier (S256 challenge).
    pub async fn begin(&self) -> Result<AuthRequest, AuthError> {
        let endpoints = self.endpoints().await?;
        let state = random_token(32).ok_or(AuthError::Random)?;
        let nonce = random_token(32).ok_or(AuthError::Random)?;
        let code_verifier = random_token(32).ok_or(AuthError::Random)?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));
        let mut url = endpoints.authorization;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.provider.client_id)
            .append_pair("redirect_uri", &self.redirect_uri)
            .append_pair("scope", &self.provider.scopes.join(" "))
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(AuthRequest {
            url: url.into(),
            state,
            nonce,
            code_verifier,
        })
    }

    /// Exchanges the authorization code for the raw ID token. The verifier is required.
    pub async fn exchange_code(
        &self,
        code: &str,
        code_verifier: &str,
    ) -> Result<String, AuthError> {
        if code_verifier.len() < 43 {
            return Err(AuthError::MissingVerifier);
        }
        let endpoints = self.endpoints().await?;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("client_id", self.provider.client_id.as_str()),
            ("code_verifier", code_verifier),
        ];
        if let Some(secret) = &self.provider.client_secret {
            form.push(("client_secret", secret.expose()));
        }
        let response = self
            .http
            .post(endpoints.token)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&form)
            .send()
            .await
            .map_err(|_| AuthError::Provider("the token request failed"))?;
        let body = read_json(response).await?;
        body.get("id_token")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(AuthError::Provider("the token response has no ID token"))
    }

    /// Exchange and validate in one step.
    pub async fn complete(
        &self,
        code: &str,
        code_verifier: &str,
        nonce: &str,
    ) -> Result<IdClaims, AuthError> {
        let token = self.exchange_code(code, code_verifier).await?;
        self.validate_id_token(&token, nonce).await
    }

    async fn key_for(&self, kid: &str) -> Result<Jwk, AuthError> {
        let find = |cache: &JwksCache| {
            cache
                .keys
                .iter()
                .find(|k| k.common.key_id.as_deref() == Some(kid))
                .cloned()
        };
        let now = self.clock.now();
        let may_refresh = {
            let mut cache = lock(&self.jwks);
            let stale = cache
                .fetched_at
                .is_none_or(|at| now - at >= chrono::Duration::seconds(JWKS_MAX_AGE_SECS));
            if let Some(key) = find(&cache)
                && !stale
            {
                return Ok(key);
            }
            // Claim the refresh slot before fetching: failures back off too.
            let allowed = cache
                .fetched_at
                .is_none_or(|at| now - at >= self.min_refresh);
            if allowed {
                cache.fetched_at = Some(now);
            }
            allowed
        };
        if may_refresh {
            let url = self.endpoints().await?.jwks;
            match self.get_json(&url).await {
                Ok(doc) => {
                    let keys: Vec<Jwk> = doc
                        .get("keys")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|k| serde_json::from_value(k.clone()).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    lock(&self.jwks).keys = keys;
                }
                Err(e) => {
                    // A stale key that is still listed locally stays usable.
                    return find(&lock(&self.jwks)).ok_or(e);
                }
            }
        }
        find(&lock(&self.jwks)).ok_or(AuthError::Token(TokenError::UnknownKey))
    }

    /// Validates an ID token for the sign-in whose nonce is `expected_nonce`.
    pub async fn validate_id_token(
        &self,
        token: &str,
        expected_nonce: &str,
    ) -> Result<IdClaims, AuthError> {
        let t = |e: TokenError| AuthError::Token(e);
        if token.len() > 16 * 1024 {
            return Err(t(TokenError::Malformed));
        }
        // `alg: none` and anything this library does not know fails to parse here.
        let header = decode_header(token).map_err(|_| t(TokenError::UnsupportedAlgorithm))?;
        let alg = header.alg;
        if !matches!(alg, Algorithm::RS256 | Algorithm::ES256) {
            return Err(t(TokenError::UnsupportedAlgorithm));
        }
        let kid = header.kid.as_deref().ok_or(t(TokenError::UnknownKey))?;
        let jwk = self.key_for(kid).await?;
        let key_matches = match (&jwk.algorithm, alg) {
            (AlgorithmParameters::RSA(_), Algorithm::RS256) => true,
            (AlgorithmParameters::EllipticCurve(ec), Algorithm::ES256) => {
                ec.curve == EllipticCurve::P256
            }
            _ => false,
        };
        if !key_matches {
            return Err(t(TokenError::UnsupportedAlgorithm));
        }
        let key = DecodingKey::from_jwk(&jwk).map_err(|_| t(TokenError::UnknownKey))?;
        let mut validation = Validation::new(alg);
        validation.validate_exp = false;
        validation.validate_nbf = false;
        validation.validate_aud = false;
        validation.leeway = 0;
        validation.required_spec_claims.clear();
        let claims = decode::<Value>(token, &key, &validation)
            .map_err(|e| {
                use jsonwebtoken::errors::ErrorKind::*;
                match e.kind() {
                    InvalidSignature | InvalidAlgorithm | InvalidAlgorithmName
                    | InvalidKeyFormat => t(TokenError::BadSignature),
                    _ => t(TokenError::Malformed),
                }
            })?
            .claims;
        self.check_claims(&claims, expected_nonce, self.clock.now())
    }

    fn check_claims(
        &self,
        claims: &Value,
        expected_nonce: &str,
        now: DateTime<Utc>,
    ) -> Result<IdClaims, AuthError> {
        let t = |e: TokenError| AuthError::Token(e);
        let text = |name: &str| claims.get(name).and_then(Value::as_str);
        let seconds = |name: &str| {
            claims
                .get(name)
                .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        };

        if text("iss") != Some(self.provider.issuer.as_str()) {
            return Err(t(TokenError::WrongIssuer));
        }
        let audiences: Vec<&str> = match claims.get("aud") {
            Some(Value::String(a)) => vec![a.as_str()],
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
            _ => return Err(t(TokenError::WrongAudience)),
        };
        if !audiences.contains(&self.provider.client_id.as_str()) {
            return Err(t(TokenError::WrongAudience));
        }
        if audiences.len() > 1 && text("azp") != Some(self.provider.client_id.as_str()) {
            return Err(t(TokenError::WrongAudience));
        }
        let now = now.timestamp();
        let exp = seconds("exp").ok_or(t(TokenError::MissingClaim))?;
        if exp + SKEW_SECS <= now {
            return Err(t(TokenError::Expired));
        }
        let iat = seconds("iat").ok_or(t(TokenError::MissingClaim))?;
        if iat > now + SKEW_SECS {
            return Err(t(TokenError::IssuedInFuture));
        }
        if let Some(nbf) = seconds("nbf")
            && nbf > now + SKEW_SECS
        {
            return Err(t(TokenError::IssuedInFuture));
        }
        let nonce = text("nonce").ok_or(t(TokenError::NonceMismatch))?;
        let same: bool = nonce.as_bytes().ct_eq(expected_nonce.as_bytes()).into();
        if expected_nonce.is_empty() || !same {
            return Err(t(TokenError::NonceMismatch));
        }
        let subject = text("sub")
            .filter(|s| !s.is_empty())
            .ok_or(t(TokenError::MissingClaim))?;
        let email = text("email")
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| domain_of(e).is_some())
            .ok_or(t(TokenError::MissingClaim))?;
        let verified = match claims.get("email_verified") {
            Some(Value::Bool(b)) => *b,
            Some(Value::String(s)) => s == "true",
            _ => false,
        };
        if !verified {
            return Err(t(TokenError::UnverifiedEmail));
        }
        if !self.provider.allowed_domains.is_empty() {
            let domain = domain_of(&email).unwrap_or_default();
            if !self
                .provider
                .allowed_domains
                .iter()
                .any(|d| d.trim().eq_ignore_ascii_case(domain))
            {
                return Err(t(TokenError::DomainNotAllowed));
            }
        }
        Ok(IdClaims {
            subject: subject.to_owned(),
            email,
            name: text("name")
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned),
        })
    }
}

async fn read_json(response: reqwest::Response) -> Result<Value, AuthError> {
    if !response.status().is_success() {
        return Err(AuthError::Provider("the provider answered with an error"));
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_RESPONSE_BYTES as u64)
    {
        return Err(AuthError::Provider("the provider's answer is too large"));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| AuthError::Provider("the provider's answer could not be read"))?;
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err(AuthError::Provider("the provider's answer is too large"));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| AuthError::Provider("the provider's answer is not JSON"))
}
