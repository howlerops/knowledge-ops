//! TEST ONLY. An in-process fake OpenID Connect provider on 127.0.0.1: discovery, JWKS,
//! authorize (redirects straight back with a code) and token endpoints, signing real JWTs.
//!
//! The signing keys are fixed fixtures (`testdata/*.pem`, generated once with `openssl`, used
//! nowhere else) so that tests are deterministic. Never configure a real deployment with them.
//! `ko-api` enables this module for its tests and for the scripted server.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::jwk::Jwk;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::clock::Clock;
use crate::oidc::OidcProvider;
use crate::secret::{Secret, random_token};

pub const CLIENT_ID: &str = "ko-test-client";
pub const CLIENT_SECRET: &str = "ko-test-client-secret";

const ES1: &str = include_str!("../testdata/es1.pem");
const ES1_PUB: &str = include_str!("../testdata/es1.pub.pem");
const ES2: &str = include_str!("../testdata/es2.pem");
const RS1: &str = include_str!("../testdata/rs1.pem");
const RS1_PUB: &str = include_str!("../testdata/rs1.pub.pem");

/// One of the fixture keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyId {
    Es1,
    Es2,
    Rs1,
}

impl KeyId {
    pub fn kid(self) -> &'static str {
        match self {
            Self::Es1 => "es-1",
            Self::Es2 => "es-2",
            Self::Rs1 => "rs-1",
        }
    }

    fn alg(self) -> Algorithm {
        match self {
            Self::Es1 | Self::Es2 => Algorithm::ES256,
            Self::Rs1 => Algorithm::RS256,
        }
    }

    fn private_pem(self) -> &'static str {
        match self {
            Self::Es1 => ES1,
            Self::Es2 => ES2,
            Self::Rs1 => RS1,
        }
    }

    /// The public key in PEM, as an attacker would use it as an HMAC secret.
    pub fn public_pem(self) -> &'static str {
        match self {
            Self::Es1 | Self::Es2 => ES1_PUB,
            Self::Rs1 => RS1_PUB,
        }
    }

    fn encoding_key(self) -> EncodingKey {
        let pem = self.private_pem().as_bytes();
        match self.alg() {
            Algorithm::RS256 => EncodingKey::from_rsa_pem(pem),
            _ => EncodingKey::from_ec_pem(pem),
        }
        .expect("fixture key")
    }

    fn jwk(self) -> Value {
        let mut jwk: Jwk = Jwk::from_encoding_key(&self.encoding_key(), self.alg()).expect("jwk");
        jwk.common.key_id = Some(self.kid().to_owned());
        serde_json::to_value(jwk).expect("jwk json")
    }
}

/// How a token is signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signer {
    /// The provider's current key, under its `kid`.
    Current,
    /// A given fixture key, under that key's own `kid`.
    Key(KeyId),
    /// A key the provider does not publish, under the current key's `kid`.
    ForeignKeyUnderCurrentKid,
    /// `alg: none`, empty signature.
    NoneAlg,
    /// HS256 keyed with the current public key's PEM (the classic confusion attack).
    Hs256WithPublicKey,
}

/// Every claim of an ID token, for tests to bend one at a time.
#[derive(Debug, Clone)]
pub struct TokenSpec {
    pub signer: Signer,
    pub iss: String,
    pub aud: Value,
    pub sub: String,
    pub email: Option<String>,
    pub email_verified: Option<Value>,
    pub name: Option<String>,
    pub nonce: Option<String>,
    pub iat: i64,
    pub exp: i64,
    /// An attacker-supplied `jwk` header (must be ignored).
    pub header_jwk: bool,
}

#[derive(Debug, Clone)]
pub struct Identity {
    pub email: String,
    pub name: String,
    pub verified: bool,
}

struct CodeRecord {
    challenge: String,
    redirect_uri: String,
    nonce: String,
    identity: Identity,
}

struct State_ {
    current: KeyId,
    published: Vec<KeyId>,
    identity: Identity,
    codes: HashMap<String, CodeRecord>,
    /// Applied to the next token the token endpoint mints.
    tamper: Option<Box<dyn Fn(&mut TokenSpec) + Send>>,
}

struct Inner {
    issuer: String,
    clock: Arc<dyn Clock>,
    state: Mutex<State_>,
    jwks_hits: AtomicUsize,
    token_hits: AtomicUsize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct FakeOidc {
    inner: Arc<Inner>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeOidc {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeOidc {
    /// Binds a free port on 127.0.0.1 and serves until dropped.
    pub async fn start(clock: Arc<dyn Clock>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let inner = Arc::new(Inner {
            issuer: format!("http://{addr}"),
            clock,
            state: Mutex::new(State_ {
                current: KeyId::Es1,
                published: vec![KeyId::Es1],
                identity: Identity {
                    email: "admin@dev.example".to_owned(),
                    name: "Ada Admin".to_owned(),
                    verified: true,
                },
                codes: HashMap::new(),
                tamper: None,
            }),
            jwks_hits: AtomicUsize::new(0),
            token_hits: AtomicUsize::new(0),
        });
        let app = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(jwks))
            .route("/authorize", get(authorize))
            .route("/token", post(token))
            .route("/fake/identity", get(set_identity_route))
            .with_state(inner.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { inner, task }
    }

    pub fn issuer(&self) -> &str {
        &self.inner.issuer
    }

    /// The provider configuration a relying party would use for this fake.
    pub fn provider(&self) -> OidcProvider {
        let mut p = OidcProvider::new(self.inner.issuer.clone(), CLIENT_ID);
        p.name = "Fake ID".to_owned();
        p.client_secret = Some(Secret::new(CLIENT_SECRET));
        p
    }

    /// Who the next sign-in is.
    pub fn set_identity(&self, email: &str, name: &str, verified: bool) {
        lock(&self.inner.state).identity = Identity {
            email: email.to_owned(),
            name: name.to_owned(),
            verified,
        };
    }

    /// Changes the next ID token the token endpoint issues (one shot).
    pub fn tamper_next(&self, f: impl Fn(&mut TokenSpec) + Send + 'static) {
        lock(&self.inner.state).tamper = Some(Box::new(f));
    }

    /// Switches to a new signing key and stops publishing the old one.
    pub fn rotate(&self) {
        let mut s = lock(&self.inner.state);
        s.current = KeyId::Es2;
        s.published = vec![KeyId::Es2];
    }

    /// Signs with the RSA fixture (RS256) from now on, publishing it next to the others.
    pub fn use_rsa(&self) {
        let mut s = lock(&self.inner.state);
        s.current = KeyId::Rs1;
        if !s.published.contains(&KeyId::Rs1) {
            s.published.push(KeyId::Rs1);
        }
    }

    pub fn current_key(&self) -> KeyId {
        lock(&self.inner.state).current
    }

    pub fn jwks_hits(&self) -> usize {
        self.inner.jwks_hits.load(Ordering::SeqCst)
    }

    pub fn token_hits(&self) -> usize {
        self.inner.token_hits.load(Ordering::SeqCst)
    }

    /// A valid token for the current identity, answering `nonce`.
    pub fn spec(&self, nonce: &str) -> TokenSpec {
        let identity = lock(&self.inner.state).identity.clone();
        base_spec(&self.inner, &identity, nonce)
    }

    pub fn mint(&self, spec: &TokenSpec) -> String {
        let current = lock(&self.inner.state).current;
        sign(current, spec)
    }
}

fn base_spec(inner: &Inner, identity: &Identity, nonce: &str) -> TokenSpec {
    let now = inner.clock.now().timestamp();
    TokenSpec {
        signer: Signer::Current,
        iss: inner.issuer.clone(),
        aud: json!(CLIENT_ID),
        sub: format!("sub-{}", identity.email),
        email: Some(identity.email.clone()),
        email_verified: Some(json!(identity.verified)),
        name: Some(identity.name.clone()),
        nonce: Some(nonce.to_owned()),
        iat: now,
        exp: now + 300,
        header_jwk: false,
    }
}

fn b64(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).expect("json"))
}

fn sign(current: KeyId, spec: &TokenSpec) -> String {
    let mut claims = json!({
        "iss": spec.iss, "aud": spec.aud, "sub": spec.sub, "iat": spec.iat, "exp": spec.exp,
    });
    let map = claims.as_object_mut().expect("object");
    if let Some(v) = &spec.email {
        map.insert("email".into(), json!(v));
    }
    if let Some(v) = &spec.email_verified {
        map.insert("email_verified".into(), v.clone());
    }
    if let Some(v) = &spec.name {
        map.insert("name".into(), json!(v));
    }
    if let Some(v) = &spec.nonce {
        map.insert("nonce".into(), json!(v));
    }
    let attacker_jwk = || {
        let jwk = KeyId::Es2.jwk();
        jwk
    };
    match spec.signer {
        Signer::NoneAlg => {
            let header = json!({"alg": "none", "typ": "JWT", "kid": current.kid()});
            format!("{}.{}.", b64(&header), b64(&claims))
        }
        Signer::Hs256WithPublicKey => {
            let mut header = Header::new(Algorithm::HS256);
            header.kid = Some(current.kid().to_owned());
            let key = EncodingKey::from_secret(current.public_pem().as_bytes()).expect("secret");
            jsonwebtoken::encode(&header, &claims, &key).expect("hs256")
        }
        signer => {
            let (key, kid) = match signer {
                Signer::Current => (current, current),
                Signer::Key(k) => (k, k),
                // A key that is never published, claiming the current key's id.
                _ => (
                    if current == KeyId::Es2 {
                        KeyId::Es1
                    } else {
                        KeyId::Es2
                    },
                    current,
                ),
            };
            let mut header = Header::new(key.alg());
            header.kid = Some(kid.kid().to_owned());
            if spec.header_jwk {
                header.jwk = serde_json::from_value(attacker_jwk()).ok();
            }
            jsonwebtoken::encode(&header, &claims, &key.encoding_key()).expect("sign")
        }
    }
}

async fn discovery(State(s): State<Arc<Inner>>) -> axum::Json<Value> {
    axum::Json(json!({
        "issuer": s.issuer,
        "authorization_endpoint": format!("{}/authorize", s.issuer),
        "token_endpoint": format!("{}/token", s.issuer),
        "jwks_uri": format!("{}/jwks", s.issuer),
        "response_types_supported": ["code"],
        "id_token_signing_alg_values_supported": ["RS256", "ES256"],
        "code_challenge_methods_supported": ["S256"],
    }))
}

async fn jwks(State(s): State<Arc<Inner>>) -> axum::Json<Value> {
    s.jwks_hits.fetch_add(1, Ordering::SeqCst);
    let keys: Vec<Value> = lock(&s.state).published.iter().map(|k| k.jwk()).collect();
    axum::Json(json!({"keys": keys}))
}

async fn authorize(
    State(s): State<Arc<Inner>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let bad = |why: &str| (StatusCode::BAD_REQUEST, why.to_owned()).into_response();
    if q.get("client_id").map(String::as_str) != Some(CLIENT_ID) {
        return bad("unknown client");
    }
    let (Some(redirect), Some(state), Some(nonce)) =
        (q.get("redirect_uri"), q.get("state"), q.get("nonce"))
    else {
        return bad("missing parameter");
    };
    if q.get("response_type").map(String::as_str) != Some("code")
        || q.get("code_challenge_method").map(String::as_str) != Some("S256")
    {
        return bad("PKCE with S256 is required");
    }
    let Some(challenge) = q.get("code_challenge").filter(|c| c.len() >= 43) else {
        return bad("PKCE with S256 is required");
    };
    let code = random_token(24).expect("random");
    {
        let mut st = lock(&s.state);
        let mut identity = st.identity.clone();
        if let Some(hint) = q.get("login_hint") {
            identity.email = hint.clone();
        }
        st.codes.insert(
            code.clone(),
            CodeRecord {
                challenge: challenge.clone(),
                redirect_uri: redirect.clone(),
                nonce: nonce.clone(),
                identity,
            },
        );
    }
    let Ok(mut target) = reqwest::Url::parse(redirect) else {
        return bad("bad redirect_uri");
    };
    target
        .query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", state);
    Redirect::to(target.as_str()).into_response()
}

async fn token(State(s): State<Arc<Inner>>, Form(f): Form<HashMap<String, String>>) -> Response {
    s.token_hits.fetch_add(1, Ordering::SeqCst);
    let fail = |why: &str| {
        (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "application/json")],
            json!({"error": why}).to_string(),
        )
            .into_response()
    };
    let get = |k: &str| f.get(k).map(String::as_str).unwrap_or_default();
    if get("grant_type") != "authorization_code"
        || get("client_id") != CLIENT_ID
        || get("client_secret") != CLIENT_SECRET
    {
        return fail("invalid_client");
    }
    let record = lock(&s.state).codes.remove(get("code"));
    let Some(record) = record else {
        return fail("invalid_grant");
    };
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(get("code_verifier").as_bytes()));
    if get("code_verifier").is_empty()
        || challenge != record.challenge
        || get("redirect_uri") != record.redirect_uri
    {
        return fail("invalid_grant");
    }
    let (current, tamper) = {
        let mut st = lock(&s.state);
        (st.current, st.tamper.take())
    };
    let mut spec = base_spec(&s, &record.identity, &record.nonce);
    if let Some(f) = tamper {
        f(&mut spec);
    }
    axum::Json(json!({
        "access_token": "fake-access-token",
        "token_type": "Bearer",
        "id_token": sign(current, &spec),
    }))
    .into_response()
}

/// `GET /fake/identity?email=&name=&verified=`: lets a browser test choose who signs in next.
async fn set_identity_route(
    State(s): State<Arc<Inner>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let mut st = lock(&s.state);
    if let Some(e) = q.get("email") {
        st.identity.email = e.clone();
    }
    if let Some(n) = q.get("name") {
        st.identity.name = n.clone();
    }
    if let Some(v) = q.get("verified") {
        st.identity.verified = v != "false";
    }
    (StatusCode::OK, "ok").into_response()
}
