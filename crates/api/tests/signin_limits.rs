#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0217: sign-in limits count the real client, link mail has daily caps, the dev token box
//! is off unless allowed, bad bearer tokens are limited, people have their own MCP tokens, and
//! sign-ins are in the audit ledger.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use common::*;
use http_body_util::BodyExt;
use ko_api::{ApiExtras, ApiState, DevTokens, Identity, SignIn, router_with};
use ko_auth::{
    FailingSignInCounts, ManualClock, MemoryPersonalTokens, MemorySessions, MemorySignInCounts,
    RecordingMailer, Secret, SessionConfig, SignInCounts,
};
use ko_control::MemorySecrets;
use ko_kernel::PersonId;
use serde_json::{Value, json};
use tower::ServiceExt;

const PUBLIC: &str = "https://ko.example";
const OP: &str = "op-token";
/// The secret and the signature `deploy/cloudflare/test/client-ip.test.mjs` pins too, so the
/// Worker and the server agree.
const EDGE_SECRET: &str = "0217-edge-secret-for-tests-only-xxxxxxxx";
const EDGE_VECTOR: &str = "_3nEVIpleAT6Cbzxr_J1xHRGxykykm08f5nHiampoPQ";
/// An address in Cloudflare's published ranges (104.16.0.0/13).
const CLOUDFLARE: &str = "104.16.1.1";

fn t0() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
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
    fn cookie(&self) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|l| l.strip_prefix("ko_session="))
            .map(|v| v.split(';').next().unwrap().to_owned())
            .filter(|v| !v.is_empty())
    }
}

#[derive(Default)]
struct Opts {
    trust_fly: bool,
    edge_secret: Option<&'static str>,
    caps: Option<(u32, u32)>,
    counts: Option<Arc<dyn SignInCounts>>,
    no_mail: bool,
}

struct Rig {
    _w: World,
    _f: Fixture,
    router: Router,
    clock: ManualClock,
    mailer: RecordingMailer,
}

/// A request's client: the socket peer and the proxy headers it carries.
#[derive(Clone, Copy, Default)]
struct Client {
    peer: Option<&'static str>,
    fly: Option<&'static str>,
    edge: Option<&'static str>,
    sig: Option<&'static str>,
}

impl Client {
    fn fly(ip: &'static str) -> Self {
        Self {
            fly: Some(ip),
            ..Self::default()
        }
    }
    fn edge(fly: &'static str, ip: &'static str) -> Self {
        Self {
            fly: Some(fly),
            edge: Some(ip),
            ..Self::default()
        }
    }
    fn apply(self, mut r: Request<Body>) -> Request<Body> {
        let h = r.headers_mut();
        if let Some(v) = self.fly {
            h.insert("fly-client-ip", v.parse().unwrap());
        }
        if let Some(v) = self.edge {
            h.insert("x-ko-client-ip", v.parse().unwrap());
        }
        if let Some(v) = self.sig {
            h.insert("x-ko-client-ip-sig", v.parse().unwrap());
        }
        let peer: SocketAddr = format!("{}:443", self.peer.unwrap_or("10.0.0.1"))
            .parse()
            .unwrap();
        r.extensions_mut().insert(ConnectInfo(peer));
        r
    }
}

async fn rig(o: Opts) -> Rig {
    let w = World::new();
    let f = w.tenant("alpha").await;
    let clock = ManualClock::new(t0());
    let tokens = DevTokens::new();
    tokens.insert_break_glass(
        OP,
        Identity {
            tenant: f.tenant,
            person: f.admin,
        },
    );
    let mailer = RecordingMailer::new();
    let mut si = SignIn::new(w.rt.clone(), Arc::new(MemorySecrets::new()))
        .unwrap()
        .with_public_url(PUBLIC)
        .unwrap()
        .with_clock(Arc::new(clock.clone()))
        .with_sessions(Arc::new(MemorySessions::new(
            Arc::new(clock.clone()),
            SessionConfig::default(),
        )))
        .with_start_floor(std::time::Duration::ZERO)
        .with_trust_fly(o.trust_fly)
        .with_audit_tenant(f.tenant)
        .with_personal_tokens(Arc::new(MemoryPersonalTokens::new()));
    if !o.no_mail {
        si = si.with_mailer(Arc::new(mailer.clone()));
    }
    if let Some(secret) = o.edge_secret {
        si = si.with_edge_secret(Secret::new(secret));
    }
    if let Some((a, i)) = o.caps {
        si = si.with_link_caps(a, i);
    }
    if let Some(c) = o.counts {
        si = si.with_sign_in_counts(c);
    }
    let state = ApiState {
        runtime: w.rt.clone(),
        auth: si.wrap(Some(Arc::new(tokens))),
        worker_inline: true,
    };
    let router = router_with(state, ApiExtras::default());
    Rig {
        _w: w,
        _f: f,
        router,
        clock,
        mailer,
    }
}

impl Rig {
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

    fn bearer(&self, token: &str, method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
        let b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json");
        b.body(body.map(|v| Body::from(v.to_string())).unwrap_or_default())
            .unwrap()
    }

    fn cookie_req(
        &self,
        cookie: &str,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, format!("ko_session={cookie}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-requested-with", "ko")
            .header(header::ORIGIN, PUBLIC)
            .header(header::HOST, "ko.example")
            .body(body.map(|v| Body::from(v.to_string())).unwrap_or_default())
            .unwrap()
    }

    async fn invite(&self, email: &str) -> PersonId {
        let r = self
            .send(self.bearer(
                OP,
                "POST",
                "/v1/members",
                Some(json!({ "email": email, "admin": false })),
            ))
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        r.json()["member"]["id"].as_str().unwrap().parse().unwrap()
    }

    async fn start(&self, email: &str, from: Client) -> Reply {
        let r = Request::builder()
            .method("POST")
            .uri("/auth/magic/start")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "email": email }).to_string()))
            .unwrap();
        self.send(from.apply(r)).await
    }

    async fn finish(&self, token: &str) -> Reply {
        self.send(
            Request::builder()
                .method("POST")
                .uri("/auth/magic/finish")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-requested-with", "ko")
                .header(header::ORIGIN, PUBLIC)
                .header(header::HOST, "ko.example")
                .body(Body::from(json!({ "token": token }).to_string()))
                .unwrap(),
        )
        .await
    }

    async fn mails_to(&self, to: &str) -> usize {
        // Mail goes out from background tasks; wait for them through the public flush.
        tokio::task::yield_now().await;
        self.flush().await;
        self.mailer.sent().iter().filter(|m| m.to == to).count()
    }

    async fn flush(&self) {
        // The router does not hand out its state; a short settle loop is enough for the
        // in-process mailer, which records synchronously inside the spawned task.
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    /// Signs `email` in by link and returns the session cookie.
    async fn sign_in(&self, email: &str) -> String {
        let before = self.mailer.sent().len();
        assert_eq!(
            self.start(email, Client::default()).await.status,
            StatusCode::ACCEPTED
        );
        let mut token = None;
        for _ in 0..200 {
            tokio::task::yield_now().await;
            let sent = self.mailer.sent();
            if sent.len() > before {
                token = sent
                    .iter()
                    .rev()
                    .find(|m| m.to == email)
                    .map(|m| token_in(&m.text));
                break;
            }
        }
        let r = self.finish(&token.expect("a sign-in mail")).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.cookie().unwrap()
    }

    async fn ledger(&self) -> String {
        self.send(self.bearer(OP, "GET", "/v1/audit?limit=1000", None))
            .await
            .text()
    }

    async fn mcp(&self, token: &str) -> Reply {
        self.send(self.bearer(
            token,
            "POST",
            "/mcp",
            Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })),
        ))
        .await
    }
}

fn token_in(text: &str) -> String {
    let rest = text.split("token=").nth(1).expect("a link");
    rest.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

/// Ten starts are allowed per client per minute; the eleventh is a 429.
async fn use_up_starts(r: &Rig, from: Client) {
    for i in 0..10 {
        let s = r.start(&format!("n{i}@example.com"), from).await;
        assert_eq!(s.status, StatusCode::ACCEPTED, "start {i}: {}", s.text());
    }
}

// ------------------------------------------------------------------ the real client

#[tokio::test]
async fn fly_client_ip_is_the_client_when_trusted() {
    let r = rig(Opts {
        trust_fly: true,
        ..Opts::default()
    })
    .await;
    // Every request comes from the same socket peer (Fly's proxy); the header tells them apart.
    use_up_starts(&r, Client::fly("198.51.100.1")).await;
    let over = r.start("x@example.com", Client::fly("198.51.100.1")).await;
    assert_eq!(over.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(over.code(), "rate_limited");
    let other = r.start("x@example.com", Client::fly("198.51.100.2")).await;
    assert_eq!(
        other.status,
        StatusCode::ACCEPTED,
        "another client is not blocked"
    );

    // Not trusted (not on Fly): the header is ignored and the socket peer counts.
    let r = rig(Opts::default()).await;
    use_up_starts(&r, Client::fly("198.51.100.1")).await;
    let shared = r.start("x@example.com", Client::fly("198.51.100.2")).await;
    assert_eq!(shared.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn one_client_over_the_limit_does_not_block_another() {
    let r = rig(Opts {
        trust_fly: true,
        ..Opts::default()
    })
    .await;
    // IPv6 clients count per /64: one host cannot rotate through its own block.
    for i in 0..10 {
        let ip: &'static str = Box::leak(format!("2001:db8:1:2::{i}").into_boxed_str());
        assert_eq!(
            r.start("a@example.com", Client::fly(ip)).await.status,
            StatusCode::ACCEPTED
        );
    }
    assert_eq!(
        r.start("a@example.com", Client::fly("2001:db8:1:2::ff"))
            .await
            .status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        r.start("a@example.com", Client::fly("2001:db8:1:3::1"))
            .await
            .status,
        StatusCode::ACCEPTED
    );
    // A person signing in from elsewhere is untouched.
    r.invite("lea@example.com").await;
    let cookie = r.sign_in("lea@example.com").await;
    assert!(!cookie.is_empty());
}

#[tokio::test]
async fn the_worker_header_counts_only_from_cloudflare() {
    let r = rig(Opts {
        trust_fly: true,
        ..Opts::default()
    })
    .await;
    // Through the Worker: Fly sees Cloudflare, the Worker names the client.
    use_up_starts(&r, Client::edge(CLOUDFLARE, "203.0.113.1")).await;
    assert_eq!(
        r.start("x@example.com", Client::edge(CLOUDFLARE, "203.0.113.1"))
            .await
            .status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        r.start("x@example.com", Client::edge(CLOUDFLARE, "203.0.113.2"))
            .await
            .status,
        StatusCode::ACCEPTED,
        "another person behind the same edge"
    );
    // Straight to Fly with a made-up header: the header is ignored, Fly's address counts, so
    // changing the header buys nothing.
    for i in 0..10 {
        let ip: &'static str = Box::leak(format!("192.0.2.{i}").into_boxed_str());
        assert_eq!(
            r.start("x@example.com", Client::edge("198.51.100.50", ip))
                .await
                .status,
            StatusCode::ACCEPTED
        );
    }
    assert_eq!(
        r.start("x@example.com", Client::edge("198.51.100.50", "192.0.2.99"))
            .await
            .status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn the_worker_header_with_a_secret_needs_the_signature() {
    let r = rig(Opts {
        trust_fly: true,
        edge_secret: Some(EDGE_SECRET),
        ..Opts::default()
    })
    .await;
    // Signed (the value the Worker's own test computes): trusted, from wherever it came.
    let signed = Client {
        fly: Some("198.51.100.60"),
        edge: Some("203.0.113.7"),
        sig: Some(EDGE_VECTOR),
        ..Client::default()
    };
    use_up_starts(&r, signed).await;
    assert_eq!(
        r.start("x@example.com", signed).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        r.start("x@example.com", Client::fly("198.51.100.60"))
            .await
            .status,
        StatusCode::ACCEPTED,
        "the signed header, not Fly's address, was counted"
    );
    // Unsigned or wrongly signed: not trusted even from Cloudflare; Cloudflare's address counts.
    let forged = Client {
        fly: Some(CLOUDFLARE),
        edge: Some("203.0.113.8"),
        sig: Some("forged"),
        ..Client::default()
    };
    use_up_starts(&r, forged).await;
    assert_eq!(
        r.start("x@example.com", Client::edge(CLOUDFLARE, "203.0.113.9"))
            .await
            .status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

// ------------------------------------------------------------------ daily caps

#[tokio::test]
async fn the_daily_address_cap_sends_nothing_and_looks_the_same() {
    let counts = MemorySignInCounts::new();
    let r = rig(Opts {
        caps: Some((2, 100)),
        counts: Some(Arc::new(counts.clone())),
        ..Opts::default()
    })
    .await;
    r.invite("lea@example.com").await;
    let first = r.start("lea@example.com", Client::default()).await;
    r.start("lea@example.com", Client::default()).await;
    let over = r.start("lea@example.com", Client::default()).await;
    assert_eq!(over.status, StatusCode::ACCEPTED);
    assert_eq!(over.body, first.body, "the same answer");
    assert_eq!(
        r.mails_to("lea@example.com").await,
        2,
        "the third sent nothing"
    );
    // The count store holds no address.
    assert!(counts.stored_keys().iter().all(|k| !k.contains('@')));
    // A process that starts after an idle stop shares the counts: still capped.
    let again = rig(Opts {
        caps: Some((2, 100)),
        counts: Some(Arc::new(counts.clone())),
        ..Opts::default()
    })
    .await;
    again.invite("lea@example.com").await;
    again.start("lea@example.com", Client::default()).await;
    assert_eq!(again.mails_to("lea@example.com").await, 0);
    // The next day the address may ask again (past the quarter-hour limit too).
    r.clock.advance(Duration::days(1));
    r.start("lea@example.com", Client::default()).await;
    assert_eq!(r.mails_to("lea@example.com").await, 3);
}

#[tokio::test]
async fn the_daily_ip_cap_sends_nothing_and_looks_the_same() {
    let r = rig(Opts {
        trust_fly: true,
        caps: Some((100, 2)),
        ..Opts::default()
    })
    .await;
    for who in ["a@example.com", "b@example.com", "c@example.com"] {
        r.invite(who).await;
    }
    let here = Client::fly("198.51.100.1");
    for who in ["a@example.com", "b@example.com", "c@example.com"] {
        assert_eq!(r.start(who, here).await.status, StatusCode::ACCEPTED);
    }
    assert_eq!(r.mails_to("a@example.com").await, 1);
    assert_eq!(r.mails_to("b@example.com").await, 1);
    assert_eq!(
        r.mails_to("c@example.com").await,
        0,
        "third from one client"
    );
    // Another client is not affected.
    r.start("c@example.com", Client::fly("198.51.100.2")).await;
    assert_eq!(r.mails_to("c@example.com").await, 1);
}

#[tokio::test]
async fn a_failing_count_store_sends_nothing() {
    let r = rig(Opts {
        counts: Some(Arc::new(FailingSignInCounts)),
        ..Opts::default()
    })
    .await;
    r.invite("lea@example.com").await;
    let s = r.start("lea@example.com", Client::default()).await;
    assert_eq!(s.status, StatusCode::ACCEPTED);
    assert_eq!(r.mails_to("lea@example.com").await, 0);
}

// ------------------------------------------------------------------ the token box

fn lookup(pairs: Vec<(&'static str, &'static str)>) -> impl Fn(&str) -> Option<String> {
    move |name: &str| {
        pairs
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| (*v).to_owned())
    }
}

async fn config_of(w: &World, pairs: Vec<(&'static str, &'static str)>) -> Value {
    let si = SignIn::from_lookup(
        w.rt.clone(),
        Arc::new(MemorySecrets::new()),
        true,
        &lookup(pairs),
    )
    .unwrap();
    let app = router_with(
        ApiState {
            runtime: w.rt.clone(),
            auth: si.wrap(Some(Arc::new(w.tokens.clone()))),
            worker_inline: true,
        },
        ApiExtras::default(),
    );
    let r = app
        .oneshot(Request::get("/auth/config").body(Body::empty()).unwrap())
        .await
        .unwrap();
    serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

#[tokio::test]
async fn the_token_box_is_advertised_only_when_allowed() {
    let w = World::new();
    let mail = vec![
        ("KO_MAIL_PROVIDER", "resend"),
        ("KO_MAIL_API_KEY", "re_test"),
        ("KO_MAIL_FROM", "Ko <ko@example.com>"),
        ("KO_PUBLIC_URL", PUBLIC),
    ];
    // Production: mail configured, nothing said: no box.
    let c = config_of(&w, mail.clone()).await;
    assert_eq!(c["dev_tokens"], false);
    assert_eq!(c["magic_link"], true);
    // Said on: the box.
    let mut on = mail.clone();
    on.push(("KO_DEV_TOKEN_SIGNIN", "on"));
    assert_eq!(config_of(&w, on).await["dev_tokens"], true);
    // A dev server with no other way in keeps it, unless said off.
    assert_eq!(config_of(&w, vec![]).await["dev_tokens"], true);
    assert_eq!(
        config_of(&w, vec![("KO_DEV_TOKEN_SIGNIN", "off")]).await["dev_tokens"],
        false
    );
    // Bad values name the variable and never echo the value.
    for (name, value) in [
        ("KO_DEV_TOKEN_SIGNIN", "maybe"),
        ("KO_TRUST_FLY_CLIENT_IP", "sometimes"),
        ("KO_EDGE_SECRET", "tiny"),
        ("KO_SIGNIN_LINKS_PER_ADDRESS_PER_DAY", "0"),
        ("KO_SIGNIN_LINKS_PER_IP_PER_DAY", "lots"),
    ] {
        let Err(e) = SignIn::from_lookup(
            w.rt.clone(),
            Arc::new(MemorySecrets::new()),
            true,
            &lookup(vec![(name, value)]),
        ) else {
            panic!("{name}={value} was accepted");
        };
        assert!(e.message.contains(name), "{}", e.message);
        assert!(!e.message.contains(value), "{}", e.message);
    }

    // With the box off the dev token still works for operators, as a bearer.
    let f = w.tenant("alpha").await;
    let si = SignIn::from_lookup(
        w.rt.clone(),
        Arc::new(MemorySecrets::new()),
        true,
        &lookup(mail),
    )
    .unwrap();
    let app = router_with(
        ApiState {
            runtime: w.rt.clone(),
            auth: si.wrap(Some(Arc::new(w.tokens.clone()))),
            worker_inline: true,
        },
        ApiExtras::default(),
    );
    let me = app
        .oneshot(
            Request::get("/v1/me")
                .header(header::AUTHORIZATION, format!("Bearer {}", f.admin_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me.status(), StatusCode::OK);
}

#[tokio::test]
async fn wrong_bearer_tokens_are_limited_per_client() {
    let r = rig(Opts {
        trust_fly: true,
        ..Opts::default()
    })
    .await;
    let me = |token: &str, ip: &'static str| {
        Client::fly(ip).apply(r.bearer(token, "GET", "/v1/me", None))
    };
    for i in 0..10 {
        let s = r.send(me(&format!("guess-{i}"), "198.51.100.1")).await;
        assert_eq!(s.status, StatusCode::UNAUTHORIZED);
    }
    // Over the limit: refused before the token is read, the right one included.
    let blocked = r.send(me(OP, "198.51.100.1")).await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(blocked.code(), "rate_limited");
    let guess = r.send(me("guess-x", "198.51.100.1")).await;
    assert_eq!(guess.status, StatusCode::TOO_MANY_REQUESTS);
    // Another client is not affected.
    assert_eq!(r.send(me(OP, "198.51.100.2")).await.status, StatusCode::OK);
    // A good token never counts.
    for _ in 0..20 {
        assert_eq!(r.send(me(OP, "198.51.100.3")).await.status, StatusCode::OK);
    }
    // The window ends.
    r.clock.advance(Duration::minutes(11));
    assert_eq!(r.send(me(OP, "198.51.100.1")).await.status, StatusCode::OK);
}

// ------------------------------------------------------------------ personal MCP tokens

#[tokio::test]
async fn mcp_accepts_a_personal_token_and_nothing_else_does() {
    let r = rig(Opts::default()).await;
    r.invite("lea@example.com").await;
    let cookie = r.sign_in("lea@example.com").await;
    let made = r
        .send(r.cookie_req(
            &cookie,
            "POST",
            "/v1/me/mcp-tokens",
            Some(json!({ "name": "Laptop", "days": 30 })),
        ))
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    assert_eq!(made.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    let body = made.json();
    let token = body["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("ko_mcp_"));
    assert_eq!(body["name"], "Laptop");
    assert_eq!(
        body["expires_at"],
        json!((t0() + Duration::days(30)).to_rfc3339())
    );

    let ok = r.mcp(&token).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    assert!(ok.json()["result"]["tools"].is_array());
    // Only /mcp takes it.
    let me = r.send(r.bearer(&token, "GET", "/v1/me", None)).await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);
    let make = r
        .send(r.bearer(
            &token,
            "POST",
            "/v1/me/mcp-tokens",
            Some(json!({ "name": "x" })),
        ))
        .await;
    assert_eq!(make.status, StatusCode::UNAUTHORIZED);
    // A made-up token of the right shape is nothing.
    let fake = format!("ko_mcp_{}", "A".repeat(43));
    assert_eq!(r.mcp(&fake).await.status, StatusCode::UNAUTHORIZED);
    // Bad names and lifetimes.
    for bad in [
        json!({ "name": "" }),
        json!({ "name": "x", "days": 0 }),
        json!({ "name": "x", "days": 400 }),
    ] {
        let s = r
            .send(r.cookie_req(&cookie, "POST", "/v1/me/mcp-tokens", Some(bad)))
            .await;
        assert_eq!(s.status, StatusCode::BAD_REQUEST);
    }
    // The ledger has the token's id, never the token.
    let ledger = r.ledger().await;
    assert!(ledger.contains("audit: mcp_token_created"));
    assert!(!ledger.contains(&token));
}

#[tokio::test]
async fn personal_tokens_are_listed_revoked_and_end_with_the_person() {
    let r = rig(Opts::default()).await;
    let lea = r.invite("lea@example.com").await;
    r.invite("ben@example.com").await;
    let cookie = r.sign_in("lea@example.com").await;
    let ben = r.sign_in("ben@example.com").await;
    let mut tokens = Vec::new();
    for name in ["One", "Two"] {
        let made = r
            .send(r.cookie_req(
                &cookie,
                "POST",
                "/v1/me/mcp-tokens",
                Some(json!({ "name": name })),
            ))
            .await
            .json();
        assert_eq!(
            made["expires_at"],
            json!((t0() + Duration::days(90)).to_rfc3339()),
            "90 days by default"
        );
        tokens.push((
            made["id"].as_str().unwrap().to_owned(),
            made["token"].as_str().unwrap().to_owned(),
        ));
    }
    let list = r
        .send(r.cookie_req(&cookie, "GET", "/v1/me/mcp-tokens", None))
        .await;
    assert_eq!(list.status, StatusCode::OK);
    let listed = list.json()["tokens"].as_array().unwrap().clone();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|t| t.get("token").is_none()));
    assert!(!list.text().contains(&tokens[0].1));
    // Another person sees none of them and cannot revoke them.
    let theirs = r
        .send(r.cookie_req(&ben, "GET", "/v1/me/mcp-tokens", None))
        .await
        .json();
    assert_eq!(theirs["tokens"], json!([]));
    let not_theirs = r
        .send(r.cookie_req(
            &ben,
            "DELETE",
            &format!("/v1/me/mcp-tokens/{}", tokens[0].0),
            None,
        ))
        .await;
    assert_eq!(not_theirs.status, StatusCode::NOT_FOUND);
    // Revoked: gone at once.
    let gone = r
        .send(r.cookie_req(
            &cookie,
            "DELETE",
            &format!("/v1/me/mcp-tokens/{}", tokens[0].0),
            None,
        ))
        .await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    assert_eq!(r.mcp(&tokens[0].1).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.mcp(&tokens[1].1).await.status, StatusCode::OK);
    assert!(r.ledger().await.contains("audit: mcp_token_revoked"));
    // Deactivated: every token ends with the person.
    let off = r
        .send(r.bearer(
            OP,
            "PATCH",
            &format!("/v1/members/{lea}"),
            Some(json!({ "active": false })),
        ))
        .await;
    assert_eq!(off.status, StatusCode::OK, "{}", off.text());
    assert_eq!(r.mcp(&tokens[1].1).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn at_most_ten_tokens_a_person() {
    let r = rig(Opts::default()).await;
    r.invite("lea@example.com").await;
    let cookie = r.sign_in("lea@example.com").await;
    for i in 0..10 {
        let s = r
            .send(r.cookie_req(
                &cookie,
                "POST",
                "/v1/me/mcp-tokens",
                Some(json!({ "name": format!("t{i}") })),
            ))
            .await;
        assert_eq!(s.status, StatusCode::CREATED);
    }
    let over = r
        .send(r.cookie_req(
            &cookie,
            "POST",
            "/v1/me/mcp-tokens",
            Some(json!({ "name": "t10" })),
        ))
        .await;
    assert_eq!(over.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(over.code(), "too_many_tokens");
}

// ------------------------------------------------------------------ audit

#[tokio::test]
async fn sign_ins_and_refusals_are_in_the_audit_ledger() {
    let r = rig(Opts::default()).await;
    let lea = r.invite("lea@example.com").await;
    let ben = r.invite("ben@example.com").await;
    r.sign_in("lea@example.com").await;
    // A link that is no link.
    assert_eq!(r.finish("not-a-token").await.status, StatusCode::GONE);
    // A person deactivated with a link in hand.
    r.start("ben@example.com", Client::default()).await;
    r.flush().await;
    let token = r
        .mailer
        .sent()
        .iter()
        .rev()
        .find(|m| m.to == "ben@example.com")
        .map(|m| token_in(&m.text))
        .unwrap();
    r.send(r.bearer(
        OP,
        "PATCH",
        &format!("/v1/members/{ben}"),
        Some(json!({ "active": false })),
    ))
    .await;
    // Deactivation revokes the person's open links (spec 0209), so the link is refused as spent.
    assert_eq!(r.finish(&token).await.status, StatusCode::GONE);
    // A bad bearer token.
    assert_eq!(
        r.send(r.bearer("guess", "GET", "/v1/me", None))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );

    let ledger = r.ledger().await;
    let signin = ledger
        .lines()
        .find(|l| l.contains("audit: signin (link)"))
        .expect("the sign-in");
    assert!(signin.contains(&lea.to_string()), "the person is the actor");
    assert_eq!(
        ledger
            .matches("audit: signin_refused (link_invalid)")
            .count(),
        2,
        "the bad link and the revoked one"
    );
    assert!(ledger.contains("audit: signin_refused (bad_token)"));
    for secret in ["lea@example.com", "ben@example.com", &token, "guess"] {
        assert!(!ledger.contains(secret), "{secret} in the ledger");
    }
}

#[tokio::test]
async fn refusals_in_the_ledger_are_throttled() {
    let r = rig(Opts::default()).await;
    for _ in 0..15 {
        assert_eq!(r.finish("bad").await.status, StatusCode::GONE);
    }
    let ledger = r.ledger().await;
    assert_eq!(ledger.matches("audit: signin_refused").count(), 10);
    r.clock.advance(Duration::minutes(11));
    r.finish("bad").await;
    let ledger = r.ledger().await;
    assert_eq!(ledger.matches("audit: signin_refused").count(), 11);
    assert!(ledger.contains("audit: signin_refused (link_invalid; 5 more not recorded)"));
}

#[tokio::test]
async fn an_admin_link_is_audited_and_the_member_is_told() {
    let r = rig(Opts::default()).await;
    let lea = r.invite("lea@example.com").await;
    let made = r
        .send(r.bearer(OP, "POST", &format!("/v1/members/{lea}/signin-link"), None))
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    r.flush().await;
    let notice: Vec<_> = r
        .mailer
        .sent()
        .into_iter()
        .filter(|m| m.to == "lea@example.com" && m.subject.contains("admin"))
        .collect();
    assert_eq!(notice.len(), 1, "the member is told");
    assert_eq!(notice[0].subject, "An admin made a sign-in link for you");
    assert!(
        !notice[0].text.contains("token="),
        "the notice carries no link"
    );
    assert!(notice[0].text.contains("30 minutes"));
    let ledger = r.ledger().await;
    assert!(ledger.contains(&format!(
        "audit: member_signin_link (person {lea}, told by email)"
    )));
    assert!(!ledger.contains("lea@example.com"));

    // Without mail nobody can be told, and the ledger says only whom it was for.
    let r = rig(Opts {
        no_mail: true,
        ..Opts::default()
    })
    .await;
    let lea = r.invite("lea@example.com").await;
    r.send(r.bearer(OP, "POST", &format!("/v1/members/{lea}/signin-link"), None))
        .await;
    assert!(r.mailer.sent().is_empty());
    assert!(
        r.ledger()
            .await
            .contains(&format!("audit: member_signin_link (person {lea})"))
    );
}

// ------------------------------------------------------------------ Postgres

mod pg {
    use super::*;
    use ko_control_pg::PgSignInCounts;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use std::str::FromStr;

    /// Two server processes (or one before and after an idle stop) on one database share the
    /// daily cap.
    #[tokio::test]
    async fn the_daily_cap_survives_a_restart_in_postgres() {
        let Ok(url) = std::env::var("KO_TEST_DATABASE_URL") else {
            eprintln!(
                "SKIPPED the_daily_cap_survives_a_restart_in_postgres: KO_TEST_DATABASE_URL is not set"
            );
            return;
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
        let pool = || async {
            PgPoolOptions::new()
                .max_connections(4)
                .connect_with(
                    PgConnectOptions::from_str(&url)
                        .unwrap()
                        .options([("search_path", schema.as_str())]),
                )
                .await
                .unwrap()
        };
        let first = pool().await;
        ko_control_pg::migrate(&first).await.unwrap();

        let a = rig(Opts {
            caps: Some((1, 100)),
            counts: Some(Arc::new(PgSignInCounts::new(first.clone()))),
            ..Opts::default()
        })
        .await;
        a.invite("lea@example.com").await;
        a.start("lea@example.com", Client::default()).await;
        assert_eq!(a.mails_to("lea@example.com").await, 1);
        // "After the Machine slept": a new process on a new pool.
        let second = pool().await;
        let b = rig(Opts {
            caps: Some((1, 100)),
            counts: Some(Arc::new(PgSignInCounts::new(second.clone()))),
            ..Opts::default()
        })
        .await;
        b.invite("lea@example.com").await;
        b.start("lea@example.com", Client::default()).await;
        assert_eq!(b.mails_to("lea@example.com").await, 0, "the cap held");

        first.close().await;
        second.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
    }
}
