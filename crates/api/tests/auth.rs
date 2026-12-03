#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sign-in (spec 0040) end to end: OpenID Connect against an in-process fake provider,
//! cookie sessions, CSRF, open-redirect and tenant-isolation checks, SCIM.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::{DateTime, Duration};
use http_body_util::BodyExt;
use ko_api::{ApiState, DevTokens, Identity, NoTokens, SESSION_COOKIE, SignIn, router};
use ko_auth::testkit::FakeOidc;
use ko_auth::{ManualClock, MemorySessions, OidcClient, SessionConfig};
use ko_control::MemorySecrets;
use ko_kernel::{PersonId, Region, TenantId};
use ko_models::{MockChat, ModelSet};
use ko_worker::{NewTenant, Runtime};
use serde_json::{Value, json};
use tower::ServiceExt;

const PUBLIC: &str = "https://ko.example";

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Logs {
    type Writer = Logs;

    fn make_writer(&'a self) -> Logs {
        self.clone()
    }
}

/// Every test of this file logs into one buffer through one process-wide subscriber (a
/// per-thread one would miss events whose callsites another thread already cached as
/// uninteresting). The last test reads it for secrets.
fn logs() -> &'static Logs {
    static LOGS: std::sync::OnceLock<Logs> = std::sync::OnceLock::new();
    LOGS.get_or_init(|| {
        let logs = Logs::default();
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_ansi(false)
                .with_writer(logs.clone())
                .finish(),
        );
        logs
    })
}

struct Tenantish {
    id: TenantId,
    admin: PersonId,
    token: String,
}

struct Rig {
    rt: Runtime,
    router: Router,
    fake: FakeOidc,
    clock: ManualClock,
    sessions: MemorySessions,
    alpha: Tenantish,
    beta: Tenantish,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&self.body)))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn location(&self) -> String {
        self.headers
            .get(header::LOCATION)
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default()
    }

    /// `(name, full Set-Cookie line)` of every cookie set.
    fn set_cookies(&self) -> Vec<(String, String)> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| {
                let line = v.to_str().unwrap().to_owned();
                (line.split('=').next().unwrap().to_owned(), line)
            })
            .collect()
    }

    fn cookie_line(&self, name: &str) -> Option<String> {
        self.set_cookies()
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, l)| l)
    }

    /// The value of a cookie that was set (not cleared).
    fn cookie(&self, name: &str) -> Option<String> {
        let line = self.cookie_line(name)?;
        let value = line.split(';').next()?.split_once('=')?.1.to_owned();
        (!value.is_empty()).then_some(value)
    }
}

struct Req {
    method: &'static str,
    uri: String,
    headers: BTreeMap<String, String>,
    body: Option<Value>,
}

fn req(method: &'static str, uri: &str) -> Req {
    Req {
        method,
        uri: uri.to_owned(),
        headers: BTreeMap::new(),
        body: None,
    }
}

impl Req {
    fn h(mut self, k: &str, v: &str) -> Self {
        self.headers.insert(k.to_owned(), v.to_owned());
        self
    }

    fn bearer(self, t: &str) -> Self {
        self.h("authorization", &format!("Bearer {t}"))
    }

    fn cookie(self, name: &str, v: &str) -> Self {
        self.h("cookie", &format!("{name}={v}"))
    }

    fn json(mut self, v: Value) -> Self {
        self.body = Some(v);
        self.h("content-type", "application/json")
    }

    /// What the UI sends on a state-changing call.
    fn ui(self) -> Self {
        self.h("x-requested-with", "ko").h("origin", PUBLIC)
    }
}

impl Rig {
    async fn send(&self, r: Req) -> Reply {
        let mut b = Request::builder().method(r.method).uri(&r.uri);
        for (k, v) in &r.headers {
            b = b.header(k, v);
        }
        let body = match r.body {
            Some(v) => Body::from(v.to_string()),
            None => Body::empty(),
        };
        let response = self
            .router
            .clone()
            .oneshot(b.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        Reply {
            status,
            headers,
            body,
        }
    }

    /// The browser's trip: `/auth/login`, the provider, `/auth/callback`. Returns the
    /// callback's reply (and the login cookie it was sent).
    async fn sign_in(&self, return_to: &str) -> Reply {
        let login = self
            .send(req(
                "GET",
                &format!("/auth/login?return_to={}", urlencode(return_to)),
            ))
            .await;
        assert_eq!(login.status, StatusCode::FOUND, "{}", login.text());
        let ko_login = login.cookie("ko_login").expect("login cookie");
        let code_url = self.visit_provider(&login.location()).await;
        self.send(req("GET", &code_url).cookie("ko_login", &ko_login))
            .await
    }

    /// Follows the redirect to the provider; returns the callback path and query it sends
    /// the browser back to.
    async fn visit_provider(&self, url: &str) -> String {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let r = http.get(url).send().await.unwrap();
        assert!(r.status().is_redirection(), "{}", r.status());
        let back = reqwest::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap();
        assert_eq!(back.path(), "/auth/callback");
        format!("{}?{}", back.path(), back.query().unwrap())
    }

    async fn session_cookie(&self) -> String {
        let r = self.sign_in("/").await;
        assert_eq!(r.status, StatusCode::FOUND, "{}", r.text());
        r.cookie(SESSION_COOKIE).expect("a session cookie")
    }

    async fn me(&self, cookie: &str) -> Reply {
        self.send(req("GET", "/v1/me").cookie(SESSION_COOKIE, cookie))
            .await
    }

    async fn set_scim_token(&self, bearer: &str) -> String {
        let r = self
            .send(req("PUT", "/v1/settings/scim/token").bearer(bearer))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()["token"].as_str().unwrap().to_owned()
    }

    async fn scim(
        &self,
        method: &'static str,
        uri: &str,
        token: &str,
        body: Option<Value>,
    ) -> Reply {
        let mut r = req(method, uri).bearer(token);
        if let Some(b) = body {
            r = r.json(b);
        }
        self.send(r).await
    }
}

fn urlencode(s: &str) -> String {
    url_encode(s)
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

async fn tenant(rt: &Runtime, slug: &str, tokens: &DevTokens) -> Tenantish {
    let admin = ko_kernel::Person {
        id: PersonId::new(),
        display_name: format!("Admin of {slug}"),
        email: Some(format!("admin@{slug}.example")),
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    let t = rt
        .provision(
            NewTenant {
                slug: slug.to_owned(),
                name: slug.to_owned(),
                region: Region::new("dev"),
                domains: vec![format!("{slug}.example")],
                regulated: false,
                admin,
            },
            DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        )
        .await
        .unwrap();
    let token = format!("{slug}-token");
    tokens.insert(
        &token,
        Identity {
            tenant: t.id,
            person: admin_id,
        },
    );
    Tenantish {
        id: t.id,
        admin: admin_id,
        token,
    }
}

async fn rig_with(configure: impl FnOnce(SignIn) -> SignIn) -> Rig {
    logs();
    let clock = ManualClock::new(DateTime::from_timestamp(1_800_000_000, 0).unwrap());
    let rt = Runtime::in_memory(ModelSet::offline(Arc::new(MockChat::new())));
    let tokens = DevTokens::new();
    let alpha = tenant(&rt, "alpha", &tokens).await;
    let beta = tenant(&rt, "beta", &tokens).await;
    let fake = FakeOidc::start(Arc::new(clock.clone())).await;
    fake.set_identity("admin@alpha.example", "Admin of alpha", true);
    let client = OidcClient::new(fake.provider(), format!("{PUBLIC}/auth/callback"))
        .unwrap()
        .with_clock(Arc::new(clock.clone()));
    let sessions = MemorySessions::new(Arc::new(clock.clone()), SessionConfig::default());
    let sign_in = SignIn::new(rt.clone(), Arc::new(MemorySecrets::new()))
        .unwrap()
        .with_oidc(client)
        .with_public_url(PUBLIC)
        .unwrap()
        .with_dev_tokens(true)
        .with_clock(Arc::new(clock.clone()))
        .with_sessions(Arc::new(sessions.clone()));
    let sign_in = configure(sign_in);
    let router = router(ApiState {
        runtime: rt.clone(),
        auth: sign_in.wrap(Some(Arc::new(tokens))),
        worker_inline: true,
    });
    Rig {
        rt,
        router,
        fake,
        clock,
        sessions,
        alpha,
        beta,
    }
}

async fn rig() -> Rig {
    rig_with(|s| s).await
}

fn error_of(location: &str) -> String {
    location
        .strip_prefix("/?signin_error=")
        .unwrap_or_else(|| panic!("not a refusal: {location}"))
        .to_owned()
}

// ------------------------------------------------------------------ the happy path

#[tokio::test]
async fn full_login_ends_with_a_working_cookie_session() {
    let r = rig().await;
    let done = r.sign_in("/").await;
    assert_eq!(done.status, StatusCode::FOUND, "{}", done.text());
    assert_eq!(done.location(), "/");
    let cookie = done.cookie(SESSION_COOKIE).expect("a session cookie");

    // The cookie alone is the credential on /v1/me.
    let me = r.me(&cookie).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.text());
    let me = me.json();
    assert_eq!(me["person"], json!(r.alpha.admin));
    assert_eq!(me["tenant"]["slug"], "alpha");
    assert!(me["roles"].as_array().unwrap().iter().any(|x| x == "admin"));
    assert!(me["can"].as_array().unwrap().iter().any(|x| x == "admin"));
    // No cookie, no access.
    assert_eq!(
        r.send(req("GET", "/v1/me")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn return_to_is_where_the_person_lands() {
    let r = rig().await;
    let done = r.sign_in("/threads/abc?tab=memory").await;
    assert_eq!(done.location(), "/threads/abc?tab=memory");
}

#[tokio::test]
async fn the_session_cookie_has_the_required_flags() {
    let r = rig().await;
    let done = r.sign_in("/").await;
    let line = done.cookie_line(SESSION_COOKIE).unwrap();
    for flag in ["HttpOnly", "Secure", "SameSite=Lax", "Path=/"] {
        assert!(
            line.split("; ").any(|p| p == flag),
            "{flag} missing in {line}"
        );
    }
    assert!(line.contains("Max-Age=604800"), "{line}");
    // The value is an opaque 256-bit id, not the person or tenant.
    let value = done.cookie(SESSION_COOKIE).unwrap();
    assert_eq!(value.len(), 43);
    assert!(!value.contains(&r.alpha.admin.to_string()));
    // The login cookie is cleared and was never the session.
    assert!(done.cookie_line("ko_login").unwrap().contains("Max-Age=0"));
    // The store holds only a hash of the id.
    assert!(r.sessions.stored_keys().iter().all(|k| !k.contains(&value)));
}

#[tokio::test]
async fn secure_is_dropped_only_when_explicitly_asked() {
    let r = rig_with(SignIn::insecure_cookies).await;
    let line = r.sign_in("/").await.cookie_line(SESSION_COOKIE).unwrap();
    assert!(!line.contains("Secure"), "{line}");
    assert!(line.contains("HttpOnly") && line.contains("SameSite=Lax"));
}

#[tokio::test]
async fn the_login_cookie_is_scoped_short_lived_and_http_only() {
    let r = rig().await;
    let login = r.send(req("GET", "/auth/login")).await;
    let line = login.cookie_line("ko_login").unwrap();
    for flag in [
        "HttpOnly",
        "Secure",
        "SameSite=Lax",
        "Path=/auth",
        "Max-Age=600",
    ] {
        assert!(
            line.split("; ").any(|p| p == flag),
            "{flag} missing in {line}"
        );
    }
    // The provider is sent PKCE, state and nonce; the secrets stay here.
    let loc = login.location();
    assert!(
        loc.contains("code_challenge_method=S256")
            && loc.contains("state=")
            && loc.contains("nonce=")
    );
    assert!(loc.contains("response_type=code"));
    assert!(!loc.contains("code_verifier"));
    assert!(!loc.contains("client_secret"));
}

// ------------------------------------------------------------------ redirects and state

#[tokio::test]
async fn open_redirects_through_return_to_are_refused() {
    let r = rig().await;
    for bad in [
        "https://evil.example/",
        "http://evil.example",
        "//evil.example",
        "///evil.example",
        "/\\evil.example",
        "\\\\evil.example",
        "\\/evil.example",
        "javascript:alert(1)",
        "evil.example",
        "",
        " /ok",
        "/ok\r\nSet-Cookie: a=b",
        "/a\tb",
        "/\u{0}x",
    ] {
        let uri = format!("/auth/login?return_to={}", url_encode(bad));
        let reply = r.send(req("GET", &uri)).await;
        // An empty return_to is "no return_to": the default (/) applies.
        if bad.is_empty() {
            assert_eq!(reply.status, StatusCode::FOUND);
            continue;
        }
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{bad:?}: {}",
            reply.text()
        );
        assert!(
            reply.cookie("ko_login").is_none(),
            "{bad:?} started a login"
        );
    }
    // Far too long.
    let long = format!("/{}", "a".repeat(5000));
    let reply = r
        .send(req("GET", &format!("/auth/login?return_to={long}")))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_state_that_does_not_match_is_refused() {
    let r = rig().await;
    let login = r.send(req("GET", "/auth/login")).await;
    let ko_login = login.cookie("ko_login").unwrap();
    let callback = r.visit_provider(&login.location()).await;
    let forged = callback
        .split('&')
        .map(|p| {
            if p.starts_with("state=") {
                "state=not-the-state"
            } else {
                p
            }
        })
        .collect::<Vec<_>>()
        .join("&");
    let reply = r
        .send(req("GET", &forged).cookie("ko_login", &ko_login))
        .await;
    assert_eq!(reply.status, StatusCode::FOUND);
    assert_eq!(error_of(&reply.location()), "state_mismatch");
    assert!(reply.cookie(SESSION_COOKIE).is_none());
    // The attempt is used up: even the right state no longer works.
    let again = r
        .send(req("GET", &callback).cookie("ko_login", &ko_login))
        .await;
    assert_eq!(error_of(&again.location()), "login_expired");
    assert!(again.cookie(SESSION_COOKIE).is_none());
    // And a missing state is a mismatch too.
    let login = r.send(req("GET", "/auth/login")).await;
    let ko_login = login.cookie("ko_login").unwrap();
    let callback = r.visit_provider(&login.location()).await;
    let no_state = callback
        .split('&')
        .filter(|p| !p.starts_with("state="))
        .collect::<Vec<_>>()
        .join("&");
    let reply = r
        .send(req("GET", &no_state).cookie("ko_login", &ko_login))
        .await;
    assert_eq!(error_of(&reply.location()), "state_mismatch");
}

#[tokio::test]
async fn a_callback_needs_the_browser_that_started_the_login() {
    let r = rig().await;
    let login = r.send(req("GET", "/auth/login")).await;
    let ko_login = login.cookie("ko_login").unwrap();
    let callback = r.visit_provider(&login.location()).await;

    // No cookie (another browser), a cookie with a forged tag, garbage.
    let (id, _tag) = ko_login.split_once('.').unwrap();
    for cookie in [
        None,
        Some(format!("{id}.AAAA")),
        Some("junk".to_owned()),
        Some(format!("{id}.")),
    ] {
        let mut q = req("GET", &callback);
        if let Some(c) = &cookie {
            q = q.cookie("ko_login", c);
        }
        let reply = r.send(q).await;
        assert_eq!(error_of(&reply.location()), "login_expired", "{cookie:?}");
        assert!(reply.cookie(SESSION_COOKIE).is_none());
    }
    // The genuine browser still can: the failed attempts did not use the login up.
    let ok = r
        .send(req("GET", &callback).cookie("ko_login", &ko_login))
        .await;
    assert!(ok.cookie(SESSION_COOKIE).is_some(), "{}", ok.location());
    // A code is single use.
    let replay = r
        .send(req("GET", &callback).cookie("ko_login", &ko_login))
        .await;
    assert_eq!(error_of(&replay.location()), "login_expired");
}

#[tokio::test]
async fn a_login_expires() {
    let r = rig().await;
    let login = r.send(req("GET", "/auth/login")).await;
    let ko_login = login.cookie("ko_login").unwrap();
    let callback = r.visit_provider(&login.location()).await;
    r.clock.advance(Duration::minutes(11));
    let reply = r
        .send(req("GET", &callback).cookie("ko_login", &ko_login))
        .await;
    assert_eq!(error_of(&reply.location()), "login_expired");
}

#[tokio::test]
async fn the_provider_saying_no_is_a_plain_refusal() {
    let r = rig().await;
    let login = r.send(req("GET", "/auth/login")).await;
    let ko_login = login.cookie("ko_login").unwrap();
    let state = reqwest::Url::parse(&login.location())
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .into_owned();
    let reply = r
        .send(
            req(
                "GET",
                &format!(
                    "/auth/callback?error=access_denied&error_description=hunter2&state={state}"
                ),
            )
            .cookie("ko_login", &ko_login),
        )
        .await;
    assert_eq!(error_of(&reply.location()), "provider_denied");
    assert!(!reply.location().contains("hunter2"));
}

// ------------------------------------------------------------------ who may sign in

#[tokio::test]
async fn refusals_are_specific_and_open_no_session() {
    let r = rig().await;
    // Unverified email at the provider.
    r.fake.set_identity("admin@alpha.example", "Admin", false);
    let reply = r.sign_in("/").await;
    assert_eq!(error_of(&reply.location()), "email_unverified");
    assert!(reply.cookie(SESSION_COOKIE).is_none());
    // A domain no workspace has registered.
    r.fake
        .set_identity("someone@nowhere.example", "Someone", true);
    assert_eq!(error_of(&r.sign_in("/").await.location()), "no_workspace");
    // A token the provider got wrong.
    r.fake.set_identity("admin@alpha.example", "Admin", true);
    r.fake.tamper_next(|spec| spec.aud = json!("another-app"));
    assert_eq!(error_of(&r.sign_in("/").await.location()), "token_invalid");
    r.fake
        .tamper_next(|spec| spec.signer = ko_auth::testkit::Signer::NoneAlg);
    assert_eq!(error_of(&r.sign_in("/").await.location()), "token_invalid");
    // After all that, the right person still gets in.
    assert!(r.sign_in("/").await.cookie(SESSION_COOKIE).is_some());
    assert_eq!(r.sessions.len(), 1);
}

#[tokio::test]
async fn an_allowed_domain_list_is_enforced() {
    let clock = ManualClock::new(DateTime::from_timestamp(1_800_000_000, 0).unwrap());
    let rt = Runtime::in_memory(ModelSet::offline(Arc::new(MockChat::new())));
    let tokens = DevTokens::new();
    tenant(&rt, "alpha", &tokens).await;
    let fake = FakeOidc::start(Arc::new(clock.clone())).await;
    let mut provider = fake.provider();
    provider.allowed_domains = vec!["elsewhere.example".to_owned()];
    let client = OidcClient::new(provider, format!("{PUBLIC}/auth/callback"))
        .unwrap()
        .with_clock(Arc::new(clock.clone()));
    let si = SignIn::new(rt.clone(), Arc::new(MemorySecrets::new()))
        .unwrap()
        .with_oidc(client)
        .with_public_url(PUBLIC)
        .unwrap()
        .with_clock(Arc::new(clock));
    let app = router(ApiState {
        runtime: rt,
        auth: si.wrap(None),
        worker_inline: true,
    });
    fake.set_identity("admin@alpha.example", "Admin", true);
    let login = app
        .clone()
        .oneshot(Request::get("/auth/login").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let ko_login = login.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let to_idp = login.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let back = http.get(&to_idp).send().await.unwrap();
    let back = reqwest::Url::parse(back.headers()["location"].to_str().unwrap()).unwrap();
    let uri = format!("{}?{}", back.path(), back.query().unwrap());
    let reply = app
        .oneshot(
            Request::get(uri)
                .header(header::COOKIE, ko_login)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        reply.headers()[header::LOCATION],
        "/?signin_error=domain_not_allowed"
    );
}

#[tokio::test]
async fn unknown_people_are_created_as_members_until_scim_is_configured() {
    let r = rig().await;
    r.fake
        .set_identity("newbie@alpha.example", "Nia Newbie", true);
    let cookie = r.session_cookie().await;
    let me = r.me(&cookie).await.json();
    assert_eq!(me["display_name"], "Nia Newbie");
    assert_eq!(me["roles"], json!(["member"]));
    assert_eq!(me["can"], json!([]));
    // The same person signing in again is the same person.
    let again = r.me(&r.session_cookie().await).await.json();
    assert_eq!(again["person"], me["person"]);

    // Once SCIM is configured for the tenant, nobody is created by signing in.
    r.set_scim_token(&r.alpha.token).await;
    r.fake
        .set_identity("stranger@alpha.example", "Sam Stranger", true);
    let reply = r.sign_in("/").await;
    assert_eq!(error_of(&reply.location()), "not_provisioned");
    // People who exist still get in.
    r.fake
        .set_identity("newbie@alpha.example", "Nia Newbie", true);
    assert!(r.sign_in("/").await.cookie(SESSION_COOKIE).is_some());
}

#[tokio::test]
async fn a_signed_in_person_belongs_to_their_domains_tenant_only() {
    let r = rig().await;
    r.fake
        .set_identity("admin@beta.example", "Admin of beta", true);
    let me = r.me(&r.session_cookie().await).await.json();
    assert_eq!(me["tenant"]["slug"], "beta");
    assert_eq!(me["person"], json!(r.beta.admin));
    assert_ne!(me["person"], json!(r.alpha.admin));
}

// ------------------------------------------------------------------ CSRF

#[tokio::test]
async fn cookie_requests_that_change_state_need_the_header_and_our_origin() {
    let r = rig().await;
    let c = r.session_cookie().await;
    let post = || {
        req("POST", "/v1/threads")
            .cookie(SESSION_COOKIE, &c)
            .json(json!({"title": "t"}))
    };

    // Neither header nor origin; the header alone; the origin alone: refused.
    for refused in [
        post(),
        post().h("x-requested-with", "ko"),
        post().h("origin", PUBLIC),
        post()
            .h("x-requested-with", "ko")
            .h("origin", "https://evil.example"),
        post()
            .h("x-requested-with", "ko")
            .h("origin", "http://ko.example"),
        post()
            .h("x-requested-with", "ko")
            .h("origin", "https://ko.example.evil.example"),
        post()
            .h("x-requested-with", "ko")
            .h("origin", "https://evil.example/https://ko.example"),
        post().h("x-requested-with", "ko").h("origin", "null"),
        post()
            .h("x-requested-with", "XMLHttpRequest")
            .h("origin", PUBLIC),
        post().h("x-requested-with", "KO").h("origin", PUBLIC),
    ] {
        let reply = r.send(refused).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text());
        assert_eq!(reply.json()["code"], "csrf");
    }
    // Nothing was created by any of them.
    let list = r
        .send(req("GET", "/v1/threads").cookie(SESSION_COOKIE, &c))
        .await;
    assert_eq!(
        list.json().as_array().map(Vec::len).unwrap_or(0),
        0,
        "{}",
        list.text()
    );

    // The UI's own request works.
    let ok = r.send(post().ui()).await;
    assert_eq!(ok.status, StatusCode::CREATED, "{}", ok.text());
    // Every other unsafe method is guarded the same way.
    let ghost = ko_kernel::NodeId::new();
    for (method, uri) in [
        ("PUT", "/v1/memory/settings".to_owned()),
        ("PATCH", format!("/v1/threads/{ghost}")),
        ("DELETE", format!("/v1/threads/{ghost}")),
    ] {
        let reply = r
            .send(req(method, &uri).cookie(SESSION_COOKIE, &c).json(json!({})))
            .await;
        assert_eq!(
            reply.status,
            StatusCode::FORBIDDEN,
            "{method} {uri}: {}",
            reply.text()
        );
        assert_eq!(reply.json()["code"], "csrf");
    }
    // Reads need neither.
    assert_eq!(r.me(&c).await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_bearer_post_needs_no_csrf_header() {
    let r = rig().await;
    let reply = r
        .send(
            req("POST", "/v1/threads")
                .bearer(&r.alpha.token)
                .json(json!({"title": "t"})),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    // Even with a foreign origin: a bearer token is not ambient authority.
    let reply = r
        .send(
            req("POST", "/v1/threads")
                .bearer(&r.alpha.token)
                .h("origin", "https://evil.example")
                .json(json!({"title": "u"})),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED);
}

#[tokio::test]
async fn a_bad_bearer_is_not_rescued_by_a_cookie() {
    let r = rig().await;
    let c = r.session_cookie().await;
    let reply = r
        .send(
            req("GET", "/v1/me")
                .cookie(SESSION_COOKIE, &c)
                .bearer("wrong"),
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn without_a_configured_public_url_the_host_header_is_the_reference() {
    let clock = ManualClock::new(DateTime::from_timestamp(1_800_000_000, 0).unwrap());
    let r = {
        // Same rig but no public url: build by hand.
        let rt = Runtime::in_memory(ModelSet::offline(Arc::new(MockChat::new())));
        let tokens = DevTokens::new();
        let alpha = tenant(&rt, "alpha", &tokens).await;
        let fake = FakeOidc::start(Arc::new(clock.clone())).await;
        let client = OidcClient::new(fake.provider(), "http://127.0.0.1:9/auth/callback")
            .unwrap()
            .with_clock(Arc::new(clock.clone()));
        let sessions = MemorySessions::new(Arc::new(clock.clone()), SessionConfig::default());
        let si = SignIn::new(rt.clone(), Arc::new(MemorySecrets::new()))
            .unwrap()
            .with_oidc(client)
            .with_clock(Arc::new(clock.clone()))
            .with_sessions(Arc::new(sessions.clone()));
        let sid = {
            use ko_auth::SessionStore;
            sessions.create(alpha.id, alpha.admin).await.unwrap()
        };
        let app = router(ApiState {
            runtime: rt,
            auth: si.wrap(None),
            worker_inline: true,
        });
        (app, sid)
    };
    let (app, sid) = r;
    let call = |origin: Option<&str>, header_ok: bool| {
        let mut b = Request::post("/v1/threads")
            .header(header::HOST, "localhost:8080")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={}", sid.as_str()))
            .header(header::CONTENT_TYPE, "application/json");
        if header_ok {
            b = b.header("x-requested-with", "ko");
        }
        if let Some(o) = origin {
            b = b.header(header::ORIGIN, o);
        }
        app.clone()
            .oneshot(b.body(Body::from("{\"title\":\"t\"}")).unwrap())
    };
    assert_eq!(
        call(Some("http://localhost:8080"), true)
            .await
            .unwrap()
            .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        call(Some("https://localhost:8080"), true)
            .await
            .unwrap()
            .status(),
        StatusCode::CREATED
    );
    for bad in [
        Some("http://localhost:9090"),
        Some("http://evil.example"),
        Some("http://localhost"),
        None,
    ] {
        assert_eq!(
            call(bad, true).await.unwrap().status(),
            StatusCode::FORBIDDEN,
            "{bad:?}"
        );
    }
}

// ------------------------------------------------------------------ logout, expiry, rate limit

#[tokio::test]
async fn logout_revokes_the_session_and_clears_the_cookie() {
    let r = rig().await;
    let c = r.session_cookie().await;
    assert_eq!(r.me(&c).await.status, StatusCode::OK);

    // Cross-site logout is refused and leaves the session alone.
    let refused = r
        .send(
            req("POST", "/auth/logout")
                .cookie(SESSION_COOKIE, &c)
                .h("origin", "https://evil.example")
                .h("x-requested-with", "ko"),
        )
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(r.me(&c).await.status, StatusCode::OK);

    let out = r
        .send(req("POST", "/auth/logout").cookie(SESSION_COOKIE, &c).ui())
        .await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    let line = out.cookie_line(SESSION_COOKIE).unwrap();
    assert!(
        line.contains("Max-Age=0") && line.contains("HttpOnly"),
        "{line}"
    );
    // The old cookie is dead server-side, whatever the browser does with it.
    assert_eq!(r.me(&c).await.status, StatusCode::UNAUTHORIZED);
    assert!(r.sessions.is_empty());
    // Logging out again, or with no cookie, is fine.
    let again = r
        .send(req("POST", "/auth/logout").cookie(SESSION_COOKIE, &c).ui())
        .await;
    assert_eq!(again.status, StatusCode::NO_CONTENT);
    assert_eq!(
        r.send(req("POST", "/auth/logout")).await.status,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn sessions_expire_when_idle_and_after_seven_days() {
    let r = rig().await;
    let c = r.session_cookie().await;
    r.clock.advance(Duration::hours(11));
    assert_eq!(r.me(&c).await.status, StatusCode::OK);
    r.clock.advance(Duration::hours(13));
    assert_eq!(r.me(&c).await.status, StatusCode::UNAUTHORIZED);

    let c = r.session_cookie().await;
    for _ in 0..7 {
        r.clock.advance(Duration::hours(11));
        assert_eq!(r.me(&c).await.status, StatusCode::OK);
    }
    // 77 hours in. Keep it busy past the 7 days (168 h): activity does not extend it.
    for _ in 0..9 {
        r.clock.advance(Duration::hours(11));
        let _ = r.me(&c).await;
    }
    assert_eq!(r.me(&c).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_garbled_or_foreign_cookie_is_just_unauthenticated() {
    let r = rig().await;
    for junk in [
        "",
        "x",
        &"a".repeat(43),
        &"a".repeat(200),
        "../../etc/passwd",
    ] {
        let reply = r
            .send(req("GET", "/v1/me").cookie(SESSION_COOKIE, junk))
            .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{junk}");
    }
    // The login cookie is not a session.
    let login = r.send(req("GET", "/auth/login")).await;
    let ko_login = login.cookie("ko_login").unwrap();
    let reply = r
        .send(req("GET", "/v1/me").cookie(SESSION_COOKIE, &ko_login))
        .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn auth_routes_are_rate_limited_per_client() {
    let r = rig().await;
    for _ in 0..60 {
        assert_eq!(
            r.send(req("GET", "/auth/login")).await.status,
            StatusCode::FOUND
        );
    }
    let blocked = r.send(req("GET", "/auth/login")).await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(blocked.json()["code"], "rate_limited");
    assert!(
        blocked.json()["details"]["retry_after_seconds"]
            .as_i64()
            .unwrap()
            > 0
    );
    // The callback shares the limit.
    assert_eq!(
        r.send(req("GET", "/auth/callback")).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // The API itself is not rate limited by this.
    assert_eq!(
        r.send(req("GET", "/v1/me").bearer(&r.alpha.token))
            .await
            .status,
        StatusCode::OK
    );
    r.clock.advance(Duration::seconds(61));
    assert_eq!(
        r.send(req("GET", "/auth/login")).await.status,
        StatusCode::FOUND
    );
}

// ------------------------------------------------------------------ config

#[tokio::test]
async fn config_says_what_the_sign_in_page_offers() {
    let r = rig().await;
    let c = r.send(req("GET", "/auth/config")).await;
    assert_eq!(c.status, StatusCode::OK);
    assert_eq!(
        c.json(),
        json!({"oidc": true, "provider_name": "Fake ID", "dev_tokens": true})
    );

    // A server with sign-in but no dev tokens, and one with dev tokens only.
    let rt = Runtime::in_memory(ModelSet::offline(Arc::new(MockChat::new())));
    let si = SignIn::new(rt.clone(), Arc::new(MemorySecrets::new())).unwrap();
    let app = router(ApiState {
        runtime: rt.clone(),
        auth: si.wrap(None),
        worker_inline: true,
    });
    let body = app
        .oneshot(Request::get("/auth/config").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let body: Value =
        serde_json::from_slice(&body.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        body,
        json!({"oidc": false, "provider_name": null, "dev_tokens": false})
    );

    let app = router(ApiState {
        runtime: rt,
        auth: Arc::new(DevTokens::new()),
        worker_inline: true,
    });
    let body = app
        .clone()
        .oneshot(Request::get("/auth/config").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let body: Value =
        serde_json::from_slice(&body.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        body,
        json!({"oidc": false, "provider_name": null, "dev_tokens": true})
    );
    // Without OIDC there is nothing to log in to.
    let login = app
        .oneshot(Request::get("/auth/login").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::NOT_FOUND);
    let _ = NoTokens;
}

// ------------------------------------------------------------------ SCIM

fn scim_user(name: &str) -> Value {
    json!({"schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"], "userName": name, "displayName": "Lea Ng"})
}

#[tokio::test]
async fn the_scim_token_is_admin_only_write_only_and_shown_once() {
    let r = rig().await;
    // A member may not see or set it.
    r.fake.set_identity("newbie@alpha.example", "Nia", true);
    let member = r.session_cookie().await;
    let denied = r
        .send(
            req("PUT", "/v1/settings/scim/token")
                .cookie(SESSION_COOKIE, &member)
                .ui(),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(
        r.send(req("GET", "/v1/settings/scim").cookie(SESSION_COOKIE, &member))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        r.send(req("GET", "/v1/settings/scim")).await.status,
        StatusCode::UNAUTHORIZED
    );

    let before = r
        .send(req("GET", "/v1/settings/scim").bearer(&r.alpha.token))
        .await
        .json();
    assert_eq!(before["configured"], false);
    assert_eq!(before["auto_provision"], true);

    let put = r
        .send(req("PUT", "/v1/settings/scim/token").bearer(&r.alpha.token))
        .await;
    assert_eq!(put.status, StatusCode::OK);
    assert_eq!(put.headers[header::CACHE_CONTROL], "no-store");
    let token = put.json()["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("kosc_") && token.len() > 40);

    // Nothing reads it back: not the settings, not the ledger, not any listing.
    let after = r
        .send(req("GET", "/v1/settings/scim").bearer(&r.alpha.token))
        .await;
    assert_eq!(after.json()["configured"], true);
    assert_eq!(after.json()["auto_provision"], false);
    assert!(!after.text().contains(&token));
    let ledger = r
        .send(req("GET", "/v1/ledger").bearer(&r.alpha.token))
        .await;
    assert!(!ledger.text().contains(&token), "{}", ledger.text());
    // Setting it again replaces it: the old token stops working.
    let second = r.set_scim_token(&r.alpha.token).await;
    assert_ne!(second, token);
    let old = r.scim("GET", "/scim/v2/Users", &token, None).await;
    assert_eq!(old.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        r.scim("GET", "/scim/v2/Users", &second, None).await.status,
        StatusCode::OK
    );
    // Removing it switches SCIM off.
    let del = r
        .send(req("DELETE", "/v1/settings/scim/token").bearer(&r.alpha.token))
        .await;
    assert_eq!(del.status, StatusCode::NO_CONTENT);
    assert_eq!(
        r.scim("GET", "/scim/v2/Users", &second, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    // A cookie session setting the token still needs the CSRF header.
    r.fake.set_identity("admin@alpha.example", "Admin", true);
    let admin = r.session_cookie().await;
    let no_header = r
        .send(req("PUT", "/v1/settings/scim/token").cookie(SESSION_COOKIE, &admin))
        .await;
    assert_eq!(no_header.status, StatusCode::FORBIDDEN);
    let ok = r
        .send(
            req("PUT", "/v1/settings/scim/token")
                .cookie(SESSION_COOKIE, &admin)
                .ui(),
        )
        .await;
    assert_eq!(ok.status, StatusCode::OK);
}

#[tokio::test]
async fn scim_rejects_missing_wrong_and_non_scim_credentials() {
    let r = rig().await;
    let token = r.set_scim_token(&r.alpha.token).await;
    let none = r.send(req("GET", "/scim/v2/Users")).await;
    assert_eq!(none.status, StatusCode::UNAUTHORIZED);
    assert_eq!(none.headers[header::WWW_AUTHENTICATE], "Bearer");
    assert_eq!(
        none.json()["schemas"][0],
        "urn:ietf:params:scim:api:messages:2.0:Error"
    );
    for bad in [
        "kosc_".to_owned(),
        "kosc_x_y".to_owned(),
        format!("{token}x"),
        token.to_uppercase(),
        r.alpha.token.clone(), // a dev token is not a SCIM token
    ] {
        assert_eq!(
            r.scim("GET", "/scim/v2/Users", &bad, None).await.status,
            StatusCode::UNAUTHORIZED,
            "{bad}"
        );
    }
    // A session cookie is not a SCIM credential either.
    let c = r.session_cookie().await;
    let reply = r
        .send(req("GET", "/scim/v2/Users").cookie(SESSION_COOKIE, &c))
        .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    // And the SCIM token is not an API token.
    assert_eq!(
        r.send(req("GET", "/v1/me").bearer(&token)).await.status,
        StatusCode::UNAUTHORIZED
    );
    let ok = r
        .scim("GET", "/scim/v2/ServiceProviderConfig", &token, None)
        .await;
    assert_eq!(ok.status, StatusCode::OK);
    assert_eq!(ok.headers[header::CONTENT_TYPE], "application/scim+json");
    assert_eq!(ok.json()["patch"]["supported"], true);
}

#[tokio::test]
async fn one_tenants_scim_token_cannot_touch_another_tenant() {
    let r = rig().await;
    let ta = r.set_scim_token(&r.alpha.token).await;
    let tb = r.set_scim_token(&r.beta.token).await;
    assert_ne!(ta, tb);

    let made = r
        .scim(
            "POST",
            "/scim/v2/Users",
            &ta,
            Some(scim_user("lea@alpha.example")),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    assert!(made.headers.contains_key(header::LOCATION));
    let lea = made.json()["id"].as_str().unwrap().to_owned();
    let spy = r
        .scim(
            "POST",
            "/scim/v2/Users",
            &tb,
            Some(scim_user("spy@beta.example")),
        )
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // B's token neither reads, changes nor deletes A's people, and lists only B's.
    let patch = json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
        "Operations": [{"op": "replace", "path": "active", "value": false}]});
    assert_eq!(
        r.scim("GET", &format!("/scim/v2/Users/{lea}"), &tb, None)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        r.scim(
            "PATCH",
            &format!("/scim/v2/Users/{lea}"),
            &tb,
            Some(patch.clone())
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        r.scim("DELETE", &format!("/scim/v2/Users/{lea}"), &tb, None)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let list_b = r.scim("GET", "/scim/v2/Users", &tb, None).await.json();
    let names: Vec<&str> = list_b["Resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["userName"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"spy@beta.example") && !names.contains(&"lea@alpha.example"),
        "{names:?}"
    );
    // An email of A's domain can still be created in B (B's own directory), as a different person.
    let dup = r
        .scim(
            "POST",
            "/scim/v2/Users",
            &tb,
            Some(scim_user("lea@alpha.example")),
        )
        .await;
    assert_eq!(dup.status, StatusCode::CREATED);
    assert_ne!(dup.json()["id"], json!(lea));
    // Groups cannot be pointed at the other tenant's people.
    let bad_group = r
        .scim(
            "POST",
            "/scim/v2/Groups",
            &tb,
            Some(json!({"displayName": "Admin", "members": [{"value": lea}]})),
        )
        .await;
    assert_eq!(bad_group.status, StatusCode::BAD_REQUEST);
    let _ = spy;
    // A token with B's tenant but A's random part, or vice versa, is nothing.
    let a_rand = ta.rsplit('_').next().unwrap();
    let b_prefix = tb.rsplit_once('_').unwrap().0;
    let forged = format!("{b_prefix}_{a_rand}");
    assert_eq!(
        r.scim("GET", "/scim/v2/Users", &forged, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    // A's person is untouched and A's token still sees them.
    let still = r
        .scim("GET", &format!("/scim/v2/Users/{lea}"), &ta, None)
        .await
        .json();
    assert_eq!(still["active"], true);
}

#[tokio::test]
async fn scim_deactivation_ends_sessions_and_blocks_sign_in() {
    let r = rig().await;
    let token = r.set_scim_token(&r.alpha.token).await;
    let made = r
        .scim(
            "POST",
            "/scim/v2/Users",
            &token,
            Some(scim_user("lea@alpha.example")),
        )
        .await;
    let lea = made.json()["id"].as_str().unwrap().to_owned();

    r.fake.set_identity("lea@alpha.example", "Lea Ng", true);
    let cookie = r.session_cookie().await;
    assert_eq!(r.me(&cookie).await.status, StatusCode::OK);

    let patch = json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
        "Operations": [{"op": "replace", "value": {"active": false}}]});
    let reply = r
        .scim(
            "PATCH",
            &format!("/scim/v2/Users/{lea}"),
            &token,
            Some(patch),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    assert_eq!(reply.json()["active"], false);
    // At once: the cookie is dead, and signing in again is refused.
    assert_eq!(r.me(&cookie).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(error_of(&r.sign_in("/").await.location()), "deactivated");

    // Reactivated, she can come back.
    let on = json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
        "Operations": [{"op": "replace", "path": "active", "value": "True"}]});
    r.scim("PATCH", &format!("/scim/v2/Users/{lea}"), &token, Some(on))
        .await;
    assert!(r.sign_in("/").await.cookie(SESSION_COOKIE).is_some());

    // Deleted: gone from SCIM, sessions ended, sign-in refused (SCIM is on, nobody is created).
    let cookie = r.session_cookie().await;
    let del = r
        .scim("DELETE", &format!("/scim/v2/Users/{lea}"), &token, None)
        .await;
    assert_eq!(del.status, StatusCode::NO_CONTENT);
    assert_eq!(r.me(&cookie).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        r.scim("GET", &format!("/scim/v2/Users/{lea}"), &token, None)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        error_of(&r.sign_in("/").await.location()),
        "not_provisioned"
    );
}

#[tokio::test]
async fn scim_groups_become_roles_and_teams() {
    let r = rig().await;
    let token = r.set_scim_token(&r.alpha.token).await;
    let made = r
        .scim(
            "POST",
            "/scim/v2/Users",
            &token,
            Some(scim_user("lea@alpha.example")),
        )
        .await;
    let lea = made.json()["id"].as_str().unwrap().to_owned();
    r.fake.set_identity("lea@alpha.example", "Lea Ng", true);

    let roles = |c: String| async move { c };
    let _ = roles;
    let cookie = r.session_cookie().await;
    let me = r.me(&cookie).await.json();
    assert_eq!(me["roles"], json!(["member"]));
    assert_eq!(me["can"], json!([]));

    // A group called like a role grants it; the person need not sign in again.
    let group = r
        .scim(
            "POST",
            "/scim/v2/Groups",
            &token,
            Some(json!({"displayName": "Lead", "members": [{"value": lea}]})),
        )
        .await;
    assert_eq!(group.status, StatusCode::CREATED, "{}", group.text());
    let gid = group.json()["id"].as_str().unwrap().to_owned();
    let me = r.me(&cookie).await.json();
    let mut got: Vec<&str> = me["roles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    got.sort();
    assert_eq!(got, ["lead", "member"]);
    assert!(me["can"].as_array().unwrap().iter().any(|x| x == "merge"));
    // Not admin: the group did not give more than its name.
    assert!(!me["can"].as_array().unwrap().iter().any(|x| x == "admin"));

    // Removing the member (PATCH) takes the role back.
    let patch = json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
        "Operations": [{"op": "remove", "path": format!("members[value eq \"{lea}\"]")}]});
    let reply = r
        .scim(
            "PATCH",
            &format!("/scim/v2/Groups/{gid}"),
            &token,
            Some(patch),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    assert_eq!(r.me(&cookie).await.json()["roles"], json!(["member"]));

    // Another name is a team (it is created); deleting the group leaves the team empty of her.
    let eng = r
        .scim(
            "POST",
            "/scim/v2/Groups",
            &token,
            Some(json!({"displayName": "Engineering", "members": [{"value": lea}]})),
        )
        .await;
    assert_eq!(eng.status, StatusCode::CREATED);
    let user = r
        .scim("GET", &format!("/scim/v2/Users/{lea}"), &token, None)
        .await
        .json();
    assert_eq!(user["groups"][0]["display"], "Engineering");
    let teams = r.me(&cookie).await;
    assert_eq!(teams.status, StatusCode::OK);
    // The bootstrap admin was never in a group, so group sync never touches their roles.
    let admin_me = r
        .send(req("GET", "/v1/me").bearer(&r.alpha.token))
        .await
        .json();
    assert!(
        admin_me["roles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "admin")
    );
    let del = r
        .scim(
            "DELETE",
            &format!("/scim/v2/Groups/{}", eng.json()["id"].as_str().unwrap()),
            &token,
            None,
        )
        .await;
    assert_eq!(del.status, StatusCode::NO_CONTENT);
    let listing = r
        .scim(
            "GET",
            "/scim/v2/Groups?filter=displayName%20eq%20%22engineering%22",
            &token,
            None,
        )
        .await
        .json();
    assert_eq!(listing["totalResults"], 0);
}

#[tokio::test]
async fn scim_bodies_and_filters_are_validated() {
    let r = rig().await;
    let token = r.set_scim_token(&r.alpha.token).await;
    let bad = r
        .send(
            req("POST", "/scim/v2/Users")
                .bearer(&token)
                .h("content-type", "application/scim+json"),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad.json()["scimType"], "invalidSyntax");
    let bad = r
        .scim(
            "POST",
            "/scim/v2/Users",
            &token,
            Some(json!({"userName": "x"})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let bad = r
        .scim(
            "GET",
            "/scim/v2/Users?filter=userName%20co%20%22a%22",
            &token,
            None,
        )
        .await;
    assert_eq!(bad.json()["scimType"], "invalidFilter");
    let bad = r
        .scim("GET", "/scim/v2/Users?startIndex=abc", &token, None)
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let made = r
        .scim(
            "POST",
            "/scim/v2/Users",
            &token,
            Some(scim_user("lea@alpha.example")),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED);
    let dup = r
        .scim(
            "POST",
            "/scim/v2/Users",
            &token,
            Some(scim_user("LEA@alpha.example")),
        )
        .await;
    assert_eq!(dup.status, StatusCode::CONFLICT);
    let found = r
        .scim(
            "GET",
            "/scim/v2/Users?filter=userName%20eq%20%22Lea%40Alpha.Example%22",
            &token,
            None,
        )
        .await
        .json();
    assert_eq!(found["totalResults"], 1);
    // The person is a real person of the tenant: an admin sees them in the people list.
    let people = r
        .send(req("GET", "/v1/people").bearer(&r.alpha.token))
        .await;
    assert!(people.text().contains("Lea Ng"), "{}", people.text());
}

#[tokio::test]
async fn unknown_auth_and_scim_paths_are_api_404s() {
    let r = rig().await;
    assert_eq!(
        r.send(req("GET", "/auth/nope")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        r.send(req("GET", "/scim/v2/Nope")).await.status,
        StatusCode::NOT_FOUND
    );
}

// ------------------------------------------------------------------ logs

#[tokio::test]
async fn nothing_secret_reaches_a_log_a_response_or_a_debug_print() {
    let logs = logs();
    let r = rig_with(SignIn::insecure_cookies).await;
    // A full sign-in, and several failures, each of which logs something.
    let login = r.send(req("GET", "/auth/login")).await;
    let ko_login = login.cookie("ko_login").unwrap();
    let state = reqwest::Url::parse(&login.location())
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .into_owned();
    let nonce = reqwest::Url::parse(&login.location())
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "nonce")
        .unwrap()
        .1
        .into_owned();
    let callback = r.visit_provider(&login.location()).await;
    let code = reqwest::Url::parse(&format!("http://x{callback}"))
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let done = r
        .send(req("GET", &callback).cookie("ko_login", &ko_login))
        .await;
    let session = done.cookie(SESSION_COOKIE).unwrap();
    r.fake
        .tamper_next(|s| s.iss = "https://evil.example".into());
    let failed = r.sign_in("/").await;
    assert_eq!(error_of(&failed.location()), "token_invalid");
    let _ = r
        .send(
            req("GET", &format!("/auth/callback?state=x&code={code}"))
                .cookie("ko_login", &ko_login),
        )
        .await;
    let scim_token = r.set_scim_token(&r.alpha.token).await;
    r.scim(
        "POST",
        "/scim/v2/Users",
        &scim_token,
        Some(scim_user("lea@alpha.example")),
    )
    .await;
    r.send(
        req("POST", "/auth/logout")
            .cookie(SESSION_COOKIE, &session)
            .ui(),
    )
    .await;

    let captured = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(
        captured.contains("signed in"),
        "the capture works: {captured}"
    );
    assert!(captured.contains("ID token refused"), "{captured}");
    let secrets = [
        ("client secret", ko_auth::testkit::CLIENT_SECRET.to_owned()),
        ("authorization code", code),
        ("state", state),
        ("nonce", nonce),
        ("session id", session.clone()),
        ("login cookie", ko_login.clone()),
        ("scim token", scim_token.clone()),
    ];
    for (what, value) in &secrets {
        assert!(
            !captured.contains(value.as_str()),
            "a log line carries the {what}: {captured}"
        );
    }
    // Nor does anything print them through Debug.
    let dbg = format!(
        "{:?} {:?}",
        r.sessions.stored_keys(),
        r.rt.registry().list().await.unwrap()
    );
    assert!(!dbg.contains(&session));
    let _ = r.sessions.len();
}
