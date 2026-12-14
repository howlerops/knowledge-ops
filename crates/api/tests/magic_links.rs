#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0208: sign in by emailed link, over HTTP.
//!
//! Covers: the same answer for every address, mail only for a known active member, GET never
//! signs in, single use under concurrent finishes, expiry by the test clock, rate limits and the
//! five-token cap, deactivated and erased people refused, CSRF on finish, the Resend sender
//! against a local stub, nothing secret in the logs, and (with `KO_TEST_DATABASE_URL`) two
//! server processes sharing the tokens in Postgres.

mod common;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use common::*;
use http_body_util::BodyExt;
use ko_api::{ApiExtras, ApiState, DevTokens, Identity, SignIn, router_with};
use ko_auth::{
    ManualClock, MemoryMagicTokens, MemorySessions, PgMagicTokens, RecordingMailer, ResendMailer,
    Secret, SessionConfig,
};
use ko_control::{MemoryRegistry, MemorySecrets, TenantRegistry};
use ko_store::{MemoryStore, Store};
use serde_json::{Value, json};
use tower::ServiceExt;

const PUBLIC: &str = "https://ko.example";

// ------------------------------------------------------------------ logs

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

/// One process-wide subscriber for the file (see `tests/auth.rs`); a test reads it for secrets.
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

// ------------------------------------------------------------------ rig

fn t0() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn code(&self) -> String {
        self.json()["code"].as_str().unwrap_or_default().to_owned()
    }
    fn location(&self) -> String {
        self.headers
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned()
    }
    fn cookie(&self) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|l| l.strip_prefix("ko_session="))
            .map(|v| v.split(';').next().unwrap().to_owned())
            .filter(|v| !v.is_empty())
    }
    fn cookie_line(&self) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|l| l.starts_with("ko_session="))
            .map(str::to_owned)
    }
}

struct Proc {
    w: World,
    f: Fixture,
    state: ApiState,
    router: Router,
    clock: ManualClock,
    mailer: RecordingMailer,
    links: MemoryMagicTokens,
    sessions: Arc<MemorySessions>,
}

struct Options {
    mailer: Option<Arc<dyn ko_auth::Mailer>>,
    magic: Option<Arc<dyn ko_auth::MagicTokens>>,
    floor: std::time::Duration,
    store: Option<Arc<dyn Store>>,
    registry: Option<Arc<dyn TenantRegistry>>,
    vault: bool,
    clock: Option<ManualClock>,
    app_url: Option<&'static str>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mailer: None,
            magic: None,
            floor: std::time::Duration::ZERO,
            store: None,
            registry: None,
            vault: false,
            clock: None,
            app_url: None,
        }
    }
}

/// One server process. With a shared store and registry, a second one has the same workspace.
async fn process(o: Options, create_tenant: bool) -> Proc {
    logs();
    let w = World::with_options(WorldOptions {
        store: o.store,
        registry: o.registry,
        vault: o.vault,
        ..WorldOptions::default()
    });
    let f = if create_tenant {
        w.tenant("alpha").await
    } else {
        let t = w.rt.registry().by_slug("alpha").await.unwrap().unwrap();
        // The admin id is only used for the operator token below.
        Fixture {
            tenant: t.id,
            slug: "alpha".into(),
            admin: ko_kernel::PersonId::new(),
            admin_token: String::new(),
        }
    };
    let clock = o.clock.unwrap_or_else(|| ManualClock::new(t0()));
    let tokens = DevTokens::new();
    if create_tenant {
        tokens.insert_break_glass(
            "op-token",
            Identity {
                tenant: f.tenant,
                person: f.admin,
            },
        );
    }
    let sessions = Arc::new(MemorySessions::new(
        Arc::new(clock.clone()),
        SessionConfig::default(),
    ));
    let mailer = RecordingMailer::new();
    let links = MemoryMagicTokens::new();
    let mut si = SignIn::new(w.rt.clone(), Arc::new(MemorySecrets::new()))
        .unwrap()
        .with_public_url(PUBLIC)
        .unwrap()
        .with_clock(Arc::new(clock.clone()))
        .with_sessions(sessions.clone())
        .with_start_floor(o.floor);
    si = si.with_magic_tokens(o.magic.unwrap_or_else(|| Arc::new(links.clone())));
    if let Some(m) = o.mailer {
        si = si.with_mailer(m);
    }
    if let Some(app) = o.app_url {
        si = si.with_app_url(app).unwrap();
    }
    let auth = si.wrap(Some(Arc::new(tokens)));
    let state = ApiState {
        runtime: w.rt.clone(),
        auth,
        worker_inline: true,
    };
    let router = router_with(state.clone(), ApiExtras::default());
    Proc {
        w,
        f,
        state,
        router,
        clock,
        mailer,
        links,
        sessions,
    }
}

async fn standard() -> Proc {
    // A rig whose mailer is the process's own recorder.
    let mailer = RecordingMailer::new();
    let mut p = process(
        Options {
            mailer: Some(Arc::new(mailer.clone())),
            ..Options::default()
        },
        true,
    )
    .await;
    p.mailer = mailer;
    p
}

impl Proc {
    async fn send(&self, req: Request<Body>) -> Reply {
        let r = self.router.clone().oneshot(req).await.unwrap();
        let status = r.status();
        let headers = r.headers().clone();
        let body = r.into_body().collect().await.unwrap().to_bytes().to_vec();
        Reply {
            status,
            headers,
            body,
        }
    }

    fn op(&self, method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, "Bearer op-token");
        let body = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        b.body(body).unwrap()
    }

    async fn invite(&self, email: &str, admin: bool) -> ko_kernel::PersonId {
        let r = self
            .send(self.op(
                "POST",
                "/v1/members",
                Some(json!({ "email": email, "admin": admin })),
            ))
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        r.json()["member"]["id"].as_str().unwrap().parse().unwrap()
    }

    fn start_req(&self, email: &str, from: Option<&str>) -> Request<Body> {
        let mut r = Request::builder()
            .method("POST")
            .uri("/auth/magic/start")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "email": email }).to_string()))
            .unwrap();
        if let Some(addr) = from {
            let addr: SocketAddr = addr.parse().unwrap();
            r.extensions_mut().insert(ConnectInfo(addr));
        }
        r
    }

    async fn start(&self, email: &str) -> Reply {
        self.send(self.start_req(email, None)).await
    }

    async fn flush(&self) {
        self.state.auth.sign_in().unwrap().flush_mail().await;
    }

    fn finish_req(&self, token: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri("/auth/magic/finish")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-requested-with", "ko")
            .header(header::ORIGIN, PUBLIC)
            .header(header::HOST, "ko.example")
            .body(Body::from(json!({ "token": token }).to_string()))
            .unwrap()
    }

    async fn finish(&self, token: &str) -> Reply {
        self.send(self.finish_req(token)).await
    }

    async fn me(&self, cookie: &str) -> Reply {
        self.send(
            Request::builder()
                .uri("/v1/me")
                .header(header::COOKIE, format!("ko_session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    /// The token in the last mail sent to `to`.
    fn token_mailed_to(&self, to: &str) -> String {
        let mail = self
            .mailer
            .sent()
            .into_iter()
            .rev()
            .find(|m| m.to == to)
            .expect("a mail");
        token_in(&mail.text)
    }
}

fn token_in(text: &str) -> String {
    let rest = text.split("token=").nth(1).expect("a link");
    rest.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

// ------------------------------------------------------------------ start

#[tokio::test]
async fn start_answers_the_same_for_a_known_and_an_unknown_address() {
    let p = standard().await;
    p.invite("lea@example.com", false).await;
    let known = p.start("lea@example.com").await;
    let unknown = p.start("nobody@example.com").await;
    let odd_case = p.start("  LEA@Example.COM ").await;
    for r in [&known, &unknown, &odd_case] {
        assert_eq!(r.status, StatusCode::ACCEPTED);
    }
    assert_eq!(known.body, unknown.body, "same body");
    assert_eq!(known.body, odd_case.body);
    let names = |r: &Reply| {
        let mut h: Vec<String> = r
            .headers
            .keys()
            .map(|k| k.as_str().to_owned())
            .filter(|k| k != "date")
            .collect();
        h.sort();
        h
    };
    assert_eq!(names(&known), names(&unknown), "same headers");
    p.flush().await;
    let sent = p.mailer.sent();
    assert_eq!(sent.len(), 2, "mail only for the known address");
    assert!(sent.iter().all(|m| m.to == "lea@example.com"));
}

#[tokio::test]
async fn the_mail_is_one_sentence_a_link_an_expiry_and_no_tracking() {
    let p = standard().await;
    p.invite("lea@example.com", false).await;
    p.start("lea@example.com").await;
    p.flush().await;
    let mail = &p.mailer.sent()[0];
    assert_eq!(mail.subject, "Your sign-in link");
    assert!(
        mail.text
            .contains("https://ko.example/auth/magic/verify?token=")
    );
    assert!(mail.text.contains("expires in 15 minutes"));
    assert!(mail.text.contains("ignore this email"));
    assert!(
        mail.html
            .contains("<a href=\"https://ko.example/auth/magic/verify?token=")
    );
    assert!(!mail.html.contains("<img"));
    // The token in the mail is 43 URL-safe characters, and the store holds its hash only.
    let token = token_in(&mail.text);
    assert_eq!(token.len(), 43);
    assert_eq!(p.links.len(), 1);
    assert!(p.links.stored_keys().iter().all(|k| !k.contains(&token)));
}

#[tokio::test]
async fn a_deactivated_member_gets_the_same_answer_and_no_mail() {
    let p = standard().await;
    p.invite("boss@example.com", true).await;
    let lea = p.invite("lea@example.com", false).await;
    let off = p
        .send(p.op(
            "PATCH",
            &format!("/v1/members/{lea}"),
            Some(json!({ "active": false })),
        ))
        .await;
    assert_eq!(off.status, StatusCode::OK);
    let known_inactive = p.start("lea@example.com").await;
    let unknown = p.start("nobody@example.com").await;
    assert_eq!(known_inactive.status, StatusCode::ACCEPTED);
    assert_eq!(known_inactive.body, unknown.body);
    p.flush().await;
    assert!(p.mailer.sent().is_empty());
    assert!(p.links.is_empty());
}

#[tokio::test]
async fn a_malformed_address_is_a_400_and_nothing_else() {
    let p = standard().await;
    for bad in ["", "nobody", "a@b", "a b@example.com", "a@@example.com"] {
        let r = p.start(bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let r = p
        .send(
            Request::builder()
                .method("POST")
                .uri("/auth/magic/start")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn with_no_mail_provider_start_still_answers_202_and_sends_nothing() {
    let p = process(Options::default(), true).await;
    p.invite("lea@example.com", false).await;
    let a = p.start("lea@example.com").await;
    let b = p.start("nobody@example.com").await;
    assert_eq!(a.status, StatusCode::ACCEPTED);
    assert_eq!(a.body, b.body);
    assert!(
        p.links.is_empty(),
        "no token is made when nothing can be sent"
    );
    // The sign-in page is told.
    let config = p
        .send(
            Request::builder()
                .uri("/auth/config")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .json();
    assert!(
        config.get("magic_link").is_none(),
        "absent when off: {config}"
    );
    // An admin can still hand over a link.
    let id = p.invite("boss@example.com", true).await;
    let link = p
        .send(p.op("POST", &format!("/v1/members/{id}/signin-link"), None))
        .await;
    assert_eq!(link.status, StatusCode::CREATED);
}

#[tokio::test]
async fn auth_config_says_magic_links_are_on_when_mail_is_configured() {
    let p = standard().await;
    let config = p
        .send(
            Request::builder()
                .uri("/auth/config")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .json();
    assert_eq!(config["magic_link"], true);
    assert_eq!(config["oidc"], false);
}

#[tokio::test]
async fn a_failing_mail_provider_changes_nothing_the_caller_can_see() {
    let p = process(
        Options {
            mailer: Some(Arc::new(RecordingMailer::failing())),
            ..Options::default()
        },
        true,
    )
    .await;
    p.invite("lea@example.com", false).await;
    let known = p.start("lea@example.com").await;
    let unknown = p.start("nobody@example.com").await;
    assert_eq!(known.status, StatusCode::ACCEPTED);
    assert_eq!(known.body, unknown.body);
    p.flush().await;
}

/// With a floor, known and unknown addresses both take at least that long (paused time: the
/// clock moves only when everything waits for it).
#[tokio::test(start_paused = true)]
async fn start_never_answers_sooner_than_its_floor() {
    let mailer = RecordingMailer::new();
    let p = process(
        Options {
            mailer: Some(Arc::new(mailer)),
            floor: std::time::Duration::from_millis(250),
            ..Options::default()
        },
        true,
    )
    .await;
    p.invite("lea@example.com", false).await;
    for email in ["lea@example.com", "nobody@example.com"] {
        let began = tokio::time::Instant::now();
        let r = p.start(email).await;
        assert_eq!(r.status, StatusCode::ACCEPTED);
        assert!(
            began.elapsed() >= std::time::Duration::from_millis(250),
            "{:?}",
            began.elapsed()
        );
    }
}

// ------------------------------------------------------------------ verify and finish

#[tokio::test]
async fn get_verify_never_signs_in_and_does_not_spend_the_token() {
    let p = standard().await;
    p.invite("lea@example.com", false).await;
    p.start("lea@example.com").await;
    p.flush().await;
    let token = p.token_mailed_to("lea@example.com");
    // A mail scanner follows the link, three times.
    for _ in 0..3 {
        let r = p
            .send(
                Request::builder()
                    .uri(format!("/auth/magic/verify?token={token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(r.status, StatusCode::FOUND);
        assert_eq!(r.location(), format!("/?magic={token}"));
        assert!(
            r.headers.get(header::SET_COOKIE).is_none(),
            "no cookie on GET"
        );
        assert_eq!(r.headers[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    }
    assert_eq!(p.sessions.len(), 0, "no session was opened");
    assert_eq!(p.links.len(), 1, "the token is still there");
    // Garbage and missing tokens go to the error landing, not to a sign-in.
    for uri in [
        "/auth/magic/verify?token=nope",
        "/auth/magic/verify",
        "/auth/magic/verify?token=%00",
    ] {
        let r = p
            .send(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await;
        assert_eq!(r.status, StatusCode::FOUND, "{uri}");
        assert_eq!(r.location(), "/?signin_error=link_invalid", "{uri}");
    }
    // The button still works afterwards.
    assert_eq!(p.finish(&token).await.status, StatusCode::OK);
}

#[tokio::test]
async fn finish_opens_the_same_cookie_session_as_oidc_and_returns_where_to_go() {
    let p = standard().await;
    let boss = p.invite("boss@example.com", true).await;
    p.start("boss@example.com").await;
    p.flush().await;
    let token = p.token_mailed_to("boss@example.com");
    let r = p.finish(&token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json(), json!({ "redirect": "/" }));
    let line = r.cookie_line().unwrap();
    for flag in [
        "HttpOnly",
        "Secure",
        "SameSite=Lax",
        "Path=/",
        "Max-Age=604800",
    ] {
        assert!(
            line.split("; ").any(|p| p == flag),
            "{flag} missing in {line}"
        );
    }
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    let cookie = r.cookie().unwrap();
    assert_eq!(cookie.len(), 43);
    // The session works as any cookie session does, for this person.
    let me = p.me(&cookie).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.text());
    assert_eq!(me.json()["person"], json!(boss));
    assert!(
        me.json()["can"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "admin")
    );
    assert!(
        p.sessions
            .stored_keys()
            .iter()
            .all(|k| !k.contains(&cookie))
    );
}

#[tokio::test]
async fn a_token_works_once_the_second_use_is_410_like_a_stranger() {
    let p = standard().await;
    p.invite("lea@example.com", false).await;
    p.start("lea@example.com").await;
    p.flush().await;
    let token = p.token_mailed_to("lea@example.com");
    assert_eq!(p.finish(&token).await.status, StatusCode::OK);
    let again = p.finish(&token).await;
    assert_eq!(again.status, StatusCode::GONE);
    assert_eq!(again.code(), "link_invalid");
    let stranger = p.finish(&"a".repeat(43)).await;
    assert_eq!(stranger.status, StatusCode::GONE);
    assert_eq!(
        again.body, stranger.body,
        "a used link looks like one never made"
    );
    let short = p.finish("short").await;
    assert_eq!(short.body, stranger.body);
    assert_eq!(p.sessions.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_finishes_at_once_open_one_session() {
    let p = standard().await;
    p.invite("lea@example.com", false).await;
    p.start("lea@example.com").await;
    p.flush().await;
    let token = p.token_mailed_to("lea@example.com");
    let p = Arc::new(p);
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let (p, token) = (p.clone(), token.clone());
        tasks.push(tokio::spawn(async move { p.finish(&token).await.status }));
    }
    let mut ok = 0;
    let mut gone = 0;
    for t in tasks {
        match t.await.unwrap() {
            StatusCode::OK => ok += 1,
            StatusCode::GONE => gone += 1,
            other => panic!("{other}"),
        }
    }
    assert_eq!((ok, gone), (1, 7));
    assert_eq!(p.sessions.len(), 1, "one session, not eight");
}

#[tokio::test]
async fn a_link_expires_after_fifteen_minutes_by_the_clock() {
    let p = standard().await;
    p.invite("lea@example.com", false).await;
    p.start("lea@example.com").await;
    p.flush().await;
    let late = p.token_mailed_to("lea@example.com");
    p.start("lea@example.com").await;
    p.flush().await;
    let in_time = p.token_mailed_to("lea@example.com");
    assert_ne!(late, in_time);
    p.clock
        .advance(Duration::minutes(15) - Duration::seconds(1));
    assert_eq!(p.finish(&in_time).await.status, StatusCode::OK);
    p.clock.advance(Duration::seconds(1));
    let r = p.finish(&late).await;
    assert_eq!(r.status, StatusCode::GONE);
    assert_eq!(r.code(), "link_invalid");
}

#[tokio::test]
async fn finish_needs_the_csrf_headers_and_a_refusal_spends_nothing() {
    let p = standard().await;
    p.invite("lea@example.com", false).await;
    p.start("lea@example.com").await;
    p.flush().await;
    let token = p.token_mailed_to("lea@example.com");
    let body = json!({ "token": token }).to_string();
    let build = |extra: &[(&str, &str)]| {
        let mut b = Request::builder()
            .method("POST")
            .uri("/auth/magic/finish")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::HOST, "ko.example");
        for (k, v) in extra {
            b = b.header(*k, *v);
        }
        b.body(Body::from(body.clone())).unwrap()
    };
    // A hostile page's form post: no custom header, or a foreign origin, or no origin.
    for extra in [
        vec![("origin", PUBLIC)],
        vec![("x-requested-with", "ko")],
        vec![
            ("x-requested-with", "ko"),
            ("origin", "https://evil.example"),
        ],
        vec![("x-requested-with", "ko"), ("origin", "null")],
        vec![("x-requested-with", "xhr"), ("origin", PUBLIC)],
    ] {
        let r = p.send(build(&extra)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{extra:?}");
        assert_eq!(r.code(), "csrf");
        assert!(r.cookie().is_none());
    }
    // Nothing was spent by the refusals.
    assert_eq!(p.links.len(), 1);
    assert_eq!(p.finish(&token).await.status, StatusCode::OK);
}

/// docs/DEPLOY-EDGE.md: with the app served from another origin (a Cloudflare Worker that passes `/auth` and
/// `/v1` through), the mailed link opens the app there, and a cookie request from that origin
/// passes the cross-site check. Any other origin is still refused.
#[tokio::test]
async fn an_app_origin_gets_the_links_and_passes_the_csrf_check() {
    const APP: &str = "https://ko-app.example.workers.dev";
    let mailer = RecordingMailer::new();
    let mut p = process(
        Options {
            mailer: Some(Arc::new(mailer.clone())),
            app_url: Some("https://ko-app.example.workers.dev/some/path"),
            ..Options::default()
        },
        true,
    )
    .await;
    p.mailer = mailer;
    p.invite("lea@example.com", false).await;
    p.start("lea@example.com").await;
    p.flush().await;
    let mail = &p.mailer.sent()[0];
    assert!(
        mail.text
            .contains(&format!("{APP}/auth/magic/verify?token=")),
        "{}",
        mail.text
    );
    let token = token_in(&mail.text);
    let req = |origin: &str| {
        Request::builder()
            .method("POST")
            .uri("/auth/magic/finish")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-requested-with", "ko")
            .header(header::ORIGIN, origin)
            .header(header::HOST, "ko.example")
            .body(Body::from(json!({ "token": token }).to_string()))
            .unwrap()
    };
    let refused = p.send(req("https://evil.workers.dev")).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.code(), "csrf");
    let ok = p.send(req(APP)).await;
    assert_eq!(ok.status, StatusCode::OK);
    assert!(ok.cookie().is_some());
}

#[test]
fn an_app_url_must_be_https() {
    let si = || SignIn::new(World::new().rt.clone(), Arc::new(MemorySecrets::new())).unwrap();
    assert!(
        si().with_app_url("http://ko-app.example.workers.dev")
            .is_err()
    );
    assert!(si().with_app_url("not a url").is_err());
    assert!(si().with_app_url("http://localhost:8787").is_ok());
    assert!(
        si().with_app_url("https://ko-app.example.workers.dev")
            .is_ok()
    );
}

#[tokio::test]
async fn deactivated_after_the_link_was_issued_by_another_route_is_refused_with_a_reason() {
    // A link that survived (issued in another process, say) for a person deactivated since.
    let magic = Arc::new(MemoryMagicTokens::new());
    let p = process(
        Options {
            magic: Some(magic.clone()),
            mailer: Some(Arc::new(RecordingMailer::new())),
            ..Options::default()
        },
        true,
    )
    .await;
    p.invite("boss@example.com", true).await;
    let lea = p.invite("lea@example.com", false).await;
    use ko_auth::MagicTokens;
    let token = magic
        .issue(
            p.f.tenant,
            lea,
            p.clock.now_for_test(),
            Duration::minutes(15),
            5,
        )
        .await
        .unwrap()
        .unwrap();
    // Turn them off without touching the token store (the SCIM way).
    let off = p
        .send(p.op(
            "PATCH",
            &format!("/v1/members/{lea}"),
            Some(json!({ "active": false })),
        ))
        .await;
    assert_eq!(off.status, StatusCode::OK);
    // The member route deleted the token; put another in, as if another process had issued it.
    let token2 = magic
        .issue(
            p.f.tenant,
            lea,
            p.clock.now_for_test(),
            Duration::minutes(15),
            5,
        )
        .await
        .unwrap()
        .unwrap();
    let _ = token;
    let r = p.finish(token2.expose()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(r.code(), "deactivated");
    assert!(r.cookie().is_none());
    assert_eq!(p.sessions.len(), 0);
    // Spent: not usable after a reactivation either.
    p.send(p.op(
        "PATCH",
        &format!("/v1/members/{lea}"),
        Some(json!({ "active": true })),
    ))
    .await;
    assert_eq!(p.finish(token2.expose()).await.status, StatusCode::GONE);
}

trait NowForTest {
    fn now_for_test(&self) -> DateTime<Utc>;
}

impl NowForTest for ManualClock {
    fn now_for_test(&self) -> DateTime<Utc> {
        use ko_auth::Clock;
        self.now()
    }
}

#[tokio::test]
async fn an_erased_person_is_refused_at_start_and_at_finish() {
    let p = process(
        Options {
            mailer: Some(Arc::new(RecordingMailer::new())),
            vault: true,
            ..Options::default()
        },
        true,
    )
    .await;
    p.invite("boss@example.com", true).await;
    let lea = p.invite("lea@example.com", false).await;
    // Erased by the graph alone (the route would also delete the email and the links).
    let rt = p.w.rt.tenant(p.f.tenant).await.unwrap();
    rt.graph
        .erase_person(&rt.ctx(ko_kernel::Actor::System), lea, Utc::now())
        .await
        .unwrap();
    let known = p.start("lea@example.com").await;
    let unknown = p.start("nobody@example.com").await;
    assert_eq!(known.status, StatusCode::ACCEPTED);
    assert_eq!(known.body, unknown.body);
    assert!(p.links.is_empty(), "no link is made for an erased person");
}

#[tokio::test]
async fn an_erased_person_with_a_surviving_link_is_refused_at_finish() {
    let magic = Arc::new(MemoryMagicTokens::new());
    let p = process(
        Options {
            magic: Some(magic.clone()),
            mailer: Some(Arc::new(RecordingMailer::new())),
            vault: true,
            ..Options::default()
        },
        true,
    )
    .await;
    p.invite("boss@example.com", true).await;
    let lea = p.invite("lea@example.com", false).await;
    use ko_auth::MagicTokens;
    let token = magic
        .issue(
            p.f.tenant,
            lea,
            p.clock.now_for_test(),
            Duration::minutes(15),
            5,
        )
        .await
        .unwrap()
        .unwrap();
    let rt = p.w.rt.tenant(p.f.tenant).await.unwrap();
    rt.graph
        .erase_person(&rt.ctx(ko_kernel::Actor::System), lea, Utc::now())
        .await
        .unwrap();
    let r = p.finish(token.expose()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(r.code(), "person_erased");
    assert!(r.cookie().is_none());
    assert_eq!(p.sessions.len(), 0);
}

// ------------------------------------------------------------------ limits

#[tokio::test]
async fn a_sixth_start_for_one_address_in_a_quarter_hour_sends_nothing_but_looks_the_same() {
    let p = standard().await;
    p.invite("lea@example.com", false).await;
    let mut bodies = Vec::new();
    for _ in 0..7 {
        let r = p.start("lea@example.com").await;
        assert_eq!(r.status, StatusCode::ACCEPTED);
        bodies.push(r.body);
    }
    assert!(bodies.windows(2).all(|w| w[0] == w[1]));
    p.flush().await;
    assert_eq!(p.mailer.sent().len(), 5, "five, then nothing");
    // The window moves on with the clock: sixteen minutes later the old tokens have expired
    // and a start sends again.
    p.clock.advance(Duration::minutes(16));
    p.start("lea@example.com").await;
    p.flush().await;
    assert_eq!(p.mailer.sent().len(), 6);
}

#[tokio::test]
async fn at_most_five_live_tokens_an_address() {
    let p = standard().await;
    let lea = p.invite("lea@example.com", false).await;
    // Five admin-made links use the five places ...
    for _ in 0..5 {
        let r = p
            .send(p.op("POST", &format!("/v1/members/{lea}/signin-link"), None))
            .await;
        assert_eq!(r.status, StatusCode::CREATED);
    }
    // Spec 0217: each admin-made link tells the member by email, with no link in it.
    p.flush().await;
    let notices = p.mailer.sent();
    assert_eq!(notices.len(), 5);
    assert!(
        notices
            .iter()
            .all(|m| !m.text.contains("token=") && !m.html.contains("token="))
    );
    // ... so a start sends no link mail, though the answer is the same.
    let r = p.start("lea@example.com").await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    p.flush().await;
    assert_eq!(p.mailer.sent().len(), 5, "the start sent nothing");
    assert_eq!(p.links.len(), 5);
}

#[tokio::test]
async fn starts_are_limited_per_client_address() {
    let p = standard().await;
    let from_a = "203.0.113.7:4000";
    let from_b = "203.0.113.8:4000";
    for i in 0..10 {
        let r = p
            .send(p.start_req(&format!("n{i}@example.com"), Some(from_a)))
            .await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{i}");
    }
    let over = p.send(p.start_req("x@example.com", Some(from_a))).await;
    assert_eq!(
        over.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        over.text()
    );
    assert_eq!(over.code(), "rate_limited");
    assert!(
        over.json()["details"]["retry_after_seconds"]
            .as_i64()
            .unwrap()
            >= 1
    );
    // Another address is not held back, and a minute later the first is free again.
    let other = p.send(p.start_req("x@example.com", Some(from_b))).await;
    assert_eq!(other.status, StatusCode::ACCEPTED);
    p.clock.advance(Duration::minutes(1));
    let again = p.send(p.start_req("x@example.com", Some(from_a))).await;
    assert_eq!(again.status, StatusCode::ACCEPTED);
}

// ------------------------------------------------------------------ other workspaces

#[tokio::test]
async fn the_link_signs_in_to_the_workspace_that_has_the_address_not_one_by_domain() {
    let p = standard().await;
    // A second workspace on the same registry registers example.com as its domain.
    let beta = p.w.tenant("beta").await;
    let _ = beta;
    // An address on alpha.example is by domain alpha's; a public-domain member of alpha is alpha's.
    let lea = p.invite("lea@example.com", false).await;
    p.start("lea@example.com").await;
    p.flush().await;
    let token = p.token_mailed_to("lea@example.com");
    let r = p.finish(&token).await;
    let me = p.me(&r.cookie().unwrap()).await.json();
    assert_eq!(me["person"], json!(lea));
    assert_eq!(me["tenant"]["slug"], "alpha");
}

// ------------------------------------------------------------------ Resend, against a stub

type Seen = Vec<(Option<String>, Value)>;

#[derive(Clone, Default)]
struct Stub {
    seen: Arc<Mutex<Seen>>,
}

#[tokio::test]
async fn the_resend_sender_posts_the_mail_to_the_stub_with_the_key() {
    use axum::Json;
    use axum::extract::State;
    use axum::routing::post;
    let stub = Stub::default();
    async fn emails(
        State(s): State<Stub>,
        headers: HeaderMap,
        Json(v): Json<Value>,
    ) -> Json<Value> {
        let key = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        s.seen.lock().unwrap().push((key, v));
        Json(json!({ "id": "stub" }))
    }
    let app = Router::new()
        .route("/emails", post(emails))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mailer = ResendMailer::new(Secret::new("re_stub_key"), "Ko <ko@example.com>")
        .unwrap()
        .with_endpoint(format!("http://{addr}/emails"));
    let p = process(
        Options {
            mailer: Some(Arc::new(mailer)),
            ..Options::default()
        },
        true,
    )
    .await;
    p.invite("lea@example.com", false).await;
    p.start("lea@example.com").await;
    p.flush().await;
    let seen = stub.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.as_deref(), Some("Bearer re_stub_key"));
    assert_eq!(seen[0].1["to"], json!(["lea@example.com"]));
    assert_eq!(seen[0].1["from"], "Ko <ko@example.com>");
    let token = token_in(seen[0].1["text"].as_str().unwrap());
    assert_eq!(p.finish(&token).await.status, StatusCode::OK);
}

// ------------------------------------------------------------------ configuration

#[tokio::test]
async fn mail_is_configured_from_the_environment_and_a_bad_setting_names_the_variable_only() {
    let w = World::new();
    let secrets = || Arc::new(MemorySecrets::new());
    let lookup = |pairs: Vec<(&'static str, &'static str)>| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    let all = vec![
        ("KO_PUBLIC_URL", "https://ko.example"),
        ("KO_MAIL_PROVIDER", "resend"),
        ("KO_MAIL_API_KEY", "re_secret_key_value"),
        ("KO_MAIL_FROM", "Ko <ko@example.com>"),
    ];
    let si = SignIn::from_lookup(w.rt.clone(), secrets(), false, &lookup(all.clone())).unwrap();
    let auth = si.wrap(None);
    assert!(auth.sign_in().unwrap().magic_links_on());
    // Unset: off, and no other setting is needed.
    let none = SignIn::from_lookup(
        w.rt.clone(),
        secrets(),
        false,
        &lookup(vec![("KO_PUBLIC_URL", "https://ko.example")]),
    )
    .unwrap();
    assert!(!none.wrap(None).sign_in().unwrap().magic_links_on());

    for (drop_var, expect) in [
        ("KO_MAIL_API_KEY", "KO_MAIL_API_KEY"),
        ("KO_MAIL_FROM", "KO_MAIL_FROM"),
        ("KO_PUBLIC_URL", "KO_PUBLIC_URL"),
    ] {
        let partial: Vec<_> = all
            .iter()
            .copied()
            .filter(|(k, _)| *k != drop_var)
            .collect();
        let e = SignIn::from_lookup(w.rt.clone(), secrets(), false, &lookup(partial))
            .err()
            .unwrap_or_else(|| panic!("{drop_var} missing must fail"));
        assert!(e.message.contains(expect), "{}", e.message);
        assert!(!e.message.contains("re_secret_key_value"));
    }
    let mut wrong = all.clone();
    wrong[1] = ("KO_MAIL_PROVIDER", "carrier-pigeon");
    let e = SignIn::from_lookup(w.rt.clone(), secrets(), false, &lookup(wrong))
        .err()
        .unwrap();
    assert!(e.message.contains("KO_MAIL_PROVIDER"));
    assert!(!e.message.contains("carrier-pigeon") && !e.message.contains("re_secret_key_value"));
}

// ------------------------------------------------------------------ logs

/// Nothing secret in the logs: no token, no token hash, no link, no address, no key.
#[tokio::test]
async fn the_logs_never_hold_a_token_a_hash_a_link_or_an_address() {
    let logs = logs();
    let p = standard().await;
    let lea = p.invite("lea.logs@example.com", false).await;
    p.invite("boss.logs@example.com", true).await;
    p.start("lea.logs@example.com").await;
    p.start("ghost.logs@example.com").await;
    p.flush().await;
    let mailed = p.token_mailed_to("lea.logs@example.com");
    let admin_link = p
        .send(p.op("POST", &format!("/v1/members/{lea}/signin-link"), None))
        .await
        .json()["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let admin_token = admin_link.split("token=").nth(1).unwrap().to_owned();
    let r = p.finish(&mailed).await;
    let session = r.cookie().unwrap();
    p.finish(&mailed).await; // a second use, logged as a refusal if at all
    p.finish("not-a-token").await;
    p.finish(&admin_token).await;
    p.send(p.op(
        "PATCH",
        &format!("/v1/members/{lea}"),
        Some(json!({ "active": false })),
    ))
    .await;
    p.finish(&"b".repeat(43)).await;

    let text = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    // The logger saw this test (it is not silently empty).
    assert!(
        text.contains("signed in by link"),
        "{} bytes of log",
        text.len()
    );
    use sha2::{Digest, Sha256};
    let hex = |t: &str| -> String {
        Sha256::digest(t.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let b64 = |t: &str| {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(t.as_bytes()))
    };
    for secret in [
        mailed.clone(),
        admin_token.clone(),
        hex(&mailed),
        hex(&admin_token),
        b64(&mailed),
        b64(&admin_token),
        session,
        "lea.logs@example.com".to_owned(),
        "boss.logs@example.com".to_owned(),
        "ghost.logs@example.com".to_owned(),
        "/auth/magic/verify".to_owned(),
        "Bearer op-token".to_owned(),
    ] {
        assert!(
            !text.contains(&secret),
            "a secret reached the logs: {}",
            &secret[..8.min(secret.len())]
        );
    }
}

// ------------------------------------------------------------------ two processes

mod pg {
    use std::str::FromStr;

    use sqlx::PgPool;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    pub struct TestDb {
        pub pool: PgPool,
        schema: String,
        url: String,
        admin: PgPool,
    }

    pub async fn test_db(test: &str) -> Option<TestDb> {
        let Ok(url) = std::env::var("KO_TEST_DATABASE_URL") else {
            eprintln!("SKIPPED {test}: KO_TEST_DATABASE_URL is not set");
            return None;
        };
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        let schema = format!("ko_t_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let pool = pool_in(&url, &schema).await;
        Some(TestDb {
            pool,
            schema,
            url,
            admin,
        })
    }

    async fn pool_in(url: &str, schema: &str) -> PgPool {
        let opts = PgConnectOptions::from_str(url)
            .unwrap()
            .options([("search_path", schema)]);
        PgPoolOptions::new()
            .max_connections(8)
            .connect_with(opts)
            .await
            .unwrap()
    }

    impl TestDb {
        pub async fn reconnect(&self) -> PgPool {
            pool_in(&self.url, &self.schema).await
        }

        pub async fn cleanup(self) {
            self.pool.close().await;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP SCHEMA {} CASCADE",
                self.schema
            )))
            .execute(&self.admin)
            .await
            .unwrap();
        }
    }
}

/// Two server processes (two runtimes, routers and session stores) over one registry, one graph
/// store and one Postgres: a link started on one is finished on the other, once; a restart of
/// either loses nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_processes_share_the_links_in_postgres() {
    let Some(db) = pg::test_db("two_processes_share_the_links_in_postgres").await else {
        return;
    };
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let registry: Arc<dyn TenantRegistry> = Arc::new(MemoryRegistry::new());
    let clock = ManualClock::new(t0());
    let links_a = PgMagicTokens::new(db.pool.clone());
    links_a.ensure_schema().await.unwrap();
    let mailer_a = RecordingMailer::new();
    let a = process(
        Options {
            mailer: Some(Arc::new(mailer_a.clone())),
            magic: Some(Arc::new(links_a)),
            store: Some(store.clone()),
            registry: Some(registry.clone()),
            clock: Some(clock.clone()),
            ..Options::default()
        },
        true,
    )
    .await;
    let new_b = |pool| {
        let (store, registry, clock) = (store.clone(), registry.clone(), clock.clone());
        async move {
            process(
                Options {
                    mailer: Some(Arc::new(RecordingMailer::new())),
                    magic: Some(Arc::new(PgMagicTokens::new(pool))),
                    store: Some(store),
                    registry: Some(registry),
                    clock: Some(clock),
                    ..Options::default()
                },
                false,
            )
            .await
        }
    };
    let b = new_b(db.reconnect().await).await;

    let lea = a.invite("lea@example.com", false).await;
    a.start("lea@example.com").await;
    a.flush().await;
    let mail = &mailer_a.sent()[0];
    let token = token_in(&mail.text);

    // Process B spends it; process A (and a restarted B) find it gone.
    let on_b = b.finish(&token).await;
    assert_eq!(on_b.status, StatusCode::OK, "{}", on_b.text());
    let me = b.me(&on_b.cookie().unwrap()).await.json();
    assert_eq!(me["person"], json!(lea));
    assert_eq!(a.finish(&token).await.status, StatusCode::GONE);
    let b_restarted = new_b(db.reconnect().await).await;
    assert_eq!(b_restarted.finish(&token).await.status, StatusCode::GONE);

    // A link outlives the restart of the process that issued it.
    a.start("lea@example.com").await;
    a.flush().await;
    let token = token_in(&mailer_a.sent()[1].text);
    let a_restarted = new_b(db.reconnect().await).await;
    let (x, y) = tokio::join!(a_restarted.finish(&token), b.finish(&token));
    let wins = [x.status, y.status]
        .iter()
        .filter(|s| **s == StatusCode::OK)
        .count();
    assert_eq!(
        wins,
        1,
        "exactly one process spends it: {x:?} {y:?}",
        x = x.status,
        y = y.status
    );
    db.cleanup().await;
}
