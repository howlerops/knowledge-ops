#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Dev access and change requests (spec 0097, as changed by 0220): the operator's flag, the
//! request routes, the dispatch to CI against a local stub, the limits, and the audit entries.
//!
//! Since 0220 filing only saves a request with a plan (the shaping assistant is off here, so the
//! plan is the person's own words); nothing is dispatched until the person approves the plan.
//!
//! The test world's people have no emails, so this file adds its own people (with emails) to the
//! world's tenants and mounts its own router over the same runtime, with the dev settings it
//! needs. Nothing here edits `tests/common`.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine as _;
use chrono::{DateTime, Duration, TimeZone, Utc};
use common::{Fixture, Resp, World};
use http_body_util::BodyExt;
use ko_api::{
    ApiExtras, ApiState, ChangeDispatcher, DISPATCH_FAILED, DevAccess, DevLane, DevSettings,
    DispatchAction, DispatchError, DispatchRequest, GithubWorkflowDispatcher, Identity,
    NoDispatcher, dev_from, router_with,
};
use ko_auth::{ManualClock, Secret};
use ko_kernel::{Person, PersonId};
use serde_json::{Value, json};
use tower::ServiceExt;

const TOKEN: &str = "ghs_TOKEN-VALUE-0123456789";
const BODY_MARKER: &str = "RESPONSE-BODY-MARKER";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

fn start_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 5, 9, 0, 0).unwrap()
}

/// A dispatcher that records what it was given, and fails when told to.
#[derive(Default)]
struct Recorder {
    seen: Mutex<Vec<DispatchRequest>>,
    fail: Mutex<Option<DispatchError>>,
}

#[async_trait]
impl ChangeDispatcher for Recorder {
    async fn dispatch(&self, request: &DispatchRequest) -> Result<(), DispatchError> {
        self.seen.lock().unwrap().push(request.clone());
        match *self.fail.lock().unwrap() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

struct Env {
    w: World,
    router: Router,
    clock: ManualClock,
}

fn mount(w: &World, dev: DevSettings) -> Router {
    router_with(
        ApiState {
            runtime: w.rt.clone(),
            auth: Arc::new(w.tokens.clone()),
            worker_inline: true,
        },
        ApiExtras {
            dev,
            ..ApiExtras::default()
        },
    )
}

fn env(access: &str, dispatcher: Arc<dyn ChangeDispatcher>) -> Env {
    let w = World::new();
    let clock = ManualClock::new(start_time());
    let dev = DevSettings::new(DevAccess::parse(access).unwrap())
        .with_dispatcher(dispatcher)
        .with_clock(Arc::new(clock.clone()));
    let router = mount(&w, dev);
    Env { w, router, clock }
}

/// A member with an email (the world's own helper makes people without one).
async fn person(
    w: &World,
    f: &Fixture,
    name: &str,
    email: &str,
    roles: &[&str],
) -> (PersonId, String) {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let p = Person {
        id: PersonId::new(),
        display_name: name.to_owned(),
        email: Some(email.to_owned()),
        manager: Some(f.admin),
        locale: None,
    };
    let id = p.id;
    let admin_ctx = rt.ctx(ko_kernel::Actor::Person(f.admin));
    rt.graph
        .add_person(&admin_ctx, p, roles, &[])
        .await
        .unwrap();
    let token = format!("{}-{}", name.to_lowercase(), f.slug);
    w.tokens.insert(
        &token,
        Identity {
            tenant: f.tenant,
            person: id,
        },
    );
    (id, token)
}

async fn call(
    router: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Vec<u8>>,
    extra: &[(&str, String)],
) -> Resp {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    for (k, v) in extra {
        req = req.header(*k, v);
    }
    let req = match body {
        Some(b) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b))
            .unwrap(),
        None => req.body(Body::empty()).unwrap(),
    };
    let response = router.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    Resp {
        status,
        headers,
        body: bytes.to_vec(),
    }
}

impl Env {
    async fn get(&self, uri: &str, token: &str) -> Resp {
        call(&self.router, Method::GET, uri, Some(token), None, &[]).await
    }
    async fn post_raw(&self, uri: &str, token: &str, body: Vec<u8>) -> Resp {
        call(
            &self.router,
            Method::POST,
            uri,
            Some(token),
            Some(body),
            &[],
        )
        .await
    }
    async fn post(&self, uri: &str, token: &str, body: Value) -> Resp {
        self.post_raw(uri, token, body.to_string().into_bytes())
            .await
    }
    async fn file(&self, token: &str, title: &str, description: &str) -> Resp {
        self.post(
            "/v1/dev/requests",
            token,
            json!({ "title": title, "description": description }),
        )
        .await
    }
    /// Approves the plan of a filed request as it is (R7).
    async fn approve(&self, token: &str, id: &str) -> Resp {
        self.post(&format!("/v1/dev/requests/{id}/approve"), token, json!({}))
            .await
    }
    /// Files a request and approves its plan: the answer of the approval.
    async fn file_and_approve(&self, token: &str, title: &str, description: &str) -> Resp {
        let r = self.file(token, title, description).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        assert_eq!(r.json()["dispatch"], json!("not_yet"));
        let id = r.json()["id"].as_str().unwrap().to_owned();
        let a = self.approve(token, &id).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.text());
        a
    }
    /// The messages of the ledger entries this feature wrote, oldest first.
    async fn ledger(&self, f: &Fixture) -> Vec<(String, Value)> {
        let r = self.get("/v1/audit?limit=1000", &f.admin_token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let mut out: Vec<(String, Value)> = r
            .text()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter_map(|v| {
                let m = v["message"].as_str()?.strip_prefix("audit: dev_request.")?;
                Some((m.to_owned(), v["actor"].clone()))
            })
            .collect();
        out.reverse();
        out
    }
}

fn png_b64(total_len: usize) -> String {
    let mut bytes = PNG.to_vec();
    bytes.resize(total_len, 0);
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

// ---------------------------------------------------------------- the flag

#[tokio::test]
async fn only_listed_people_have_dev_access_and_everyone_else_gets_a_plain_404() {
    let rec = Arc::new(Recorder::default());
    let e = env("acme:dev@op.example", rec.clone());
    let f = e.w.tenant("acme").await;
    let (_, dev) = person(&e.w, &f, "Dev", "Dev@Op.Example", &["member"]).await;
    let (_, boss) = person(&e.w, &f, "Boss", "boss@acme.example", &["admin"]).await;
    let (_, plain) = person(&e.w, &f, "Plain", "plain@acme.example", &["member"]).await;

    for t in [&f.admin_token, &boss, &plain, &dev] {
        let me = e.get("/v1/me", t).await;
        assert_eq!(me.status, StatusCode::OK);
        assert_eq!(me.json()["dev_access"], json!(t == &dev), "{t}");
    }

    // The 404 of a path that does not exist, for comparison.
    let unknown = e.get("/v1/dev/nothing", &dev).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);

    let routes: [(Method, &str); 5] = [
        (Method::GET, "/v1/dev/requests"),
        (Method::POST, "/v1/dev/requests"),
        (Method::GET, "/v1/dev/requests/cr_x"),
        (Method::POST, "/v1/dev/requests/cr_x/cancel"),
        (Method::DELETE, "/v1/dev/requests"),
    ];
    let body = || {
        Some(
            json!({ "title": "t", "description": "d" })
                .to_string()
                .into_bytes(),
        )
    };
    // Not listed (a plain member, a tenant admin), a bad token and no token at all.
    for token in [
        Some(plain.as_str()),
        Some(boss.as_str()),
        Some(f.admin_token.as_str()),
        Some("nope"),
        None,
    ] {
        for (m, uri) in &routes {
            let r = call(&e.router, m.clone(), uri, token, body(), &[]).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{m} {uri} {token:?}");
            assert_eq!(
                r.body, unknown.body,
                "{m} {uri} differs from an unknown path"
            );
        }
    }
    // The listed person gets in, and a method the routes do not offer is still a 404.
    assert_eq!(e.get("/v1/dev/requests", &dev).await.status, StatusCode::OK);
    let r = call(
        &e.router,
        Method::DELETE,
        "/v1/dev/requests",
        Some(&dev),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(
        rec.seen.lock().unwrap().is_empty(),
        "nothing was dispatched"
    );
}

#[tokio::test]
async fn with_no_list_nobody_has_it_and_a_tenant_cannot_grant_it() {
    let w = World::new();
    let router = mount(&w, DevSettings::default());
    let f = w.tenant("acme").await;
    let (_, dev) = person(&w, &f, "Dev", "dev@op.example", &["admin"]).await;
    let me = call(&router, Method::GET, "/v1/me", Some(&dev), None, &[]).await;
    assert_eq!(me.json()["dev_access"], json!(false));
    for (m, uri) in [
        (Method::GET, "/v1/dev/requests"),
        (Method::POST, "/v1/dev/requests"),
    ] {
        let r = call(&router, m, uri, Some(&dev), Some(b"{}".to_vec()), &[]).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
    // Making oneself a person with a listed email in a tenant the list does not name: nothing.
    let e = env("globex:dev@op.example", Arc::new(NoDispatcher));
    let f = e.w.tenant("acme").await;
    let (_, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["admin"]).await;
    assert_eq!(
        e.get("/v1/me", &dev).await.json()["dev_access"],
        json!(false)
    );
}

#[tokio::test]
async fn the_same_email_listed_for_one_tenant_is_nothing_in_another() {
    let e = env("acme:dev@op.example", Arc::new(Recorder::default()));
    let acme = e.w.tenant("acme").await;
    let globex = e.w.tenant("globex").await;
    let (_, in_acme) = person(&e.w, &acme, "Dev", "dev@op.example", &["member"]).await;
    let (_, in_globex) = person(&e.w, &globex, "Dev", "dev@op.example", &["member"]).await;
    assert_eq!(
        e.get("/v1/me", &in_acme).await.json()["dev_access"],
        json!(true)
    );
    assert_eq!(
        e.get("/v1/me", &in_globex).await.json()["dev_access"],
        json!(false)
    );
    assert_eq!(
        e.get("/v1/dev/requests", &in_acme).await.status,
        StatusCode::OK
    );
    assert_eq!(
        e.get("/v1/dev/requests", &in_globex).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        e.file(&in_globex, "t", "d").await.status,
        StatusCode::NOT_FOUND
    );
}

// ---------------------------------------------------------------- the requests

#[tokio::test]
async fn file_list_get_cancel_and_nobody_else_can_see_them() {
    let rec = Arc::new(Recorder::default());
    let e = env("acme:dev@op.example,acme:other@op.example", rec.clone());
    let f = e.w.tenant("acme").await;
    let (dev_id, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["member"]).await;
    let (_, other) = person(&e.w, &f, "Other", "other@op.example", &["member"]).await;

    let first = e
        .post(
            "/v1/dev/requests",
            &dev,
            json!({
                "title": "Make the panel wider",
                "description": "The inbox panel is cramped.",
                "route": "/inbox?x=1",
                "screenshot_png_base64": png_b64(64),
            }),
        )
        .await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.text());
    let first_id = first.json()["id"].as_str().unwrap().to_owned();
    assert!(
        first_id.starts_with("cr_") && first_id.len() == 3 + 22,
        "{first_id}"
    );
    // Filing saves the request with a plan in the person's own words; nothing is sent yet.
    assert_eq!(first.json()["status"], json!("planned"));
    assert_eq!(first.json()["dispatch"], json!("not_yet"));
    assert!(rec.seen.lock().unwrap().is_empty());
    let approved = e.approve(&dev, &first_id).await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.text());
    assert_eq!(approved.json()["status"], json!("dispatched"));
    assert_eq!(approved.json()["dispatch"], json!("dispatched"));
    e.clock.advance(Duration::minutes(1));
    let second = e.file(&dev, "Second", "Another change").await;
    let second_id = second.json()["id"].as_str().unwrap().to_owned();
    assert_ne!(first_id, second_id);

    // What the dispatcher received: exactly the declared fields.
    let seen = rec.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "the second is not approved yet");
    assert_eq!(
        seen[0],
        DispatchRequest {
            request_id: first_id.clone(),
            title: "Make the panel wider".to_owned(),
            description: "The inbox panel is cramped.".to_owned(),
            route: Some("/inbox?x=1".to_owned()),
            requested_by: dev_id,
            action: DispatchAction::Build,
            lane: DevLane::Ui,
            iteration: 1,
            plan: "Summary: Make the panel wider\nWill change:\n- The inbox panel is cramped.\n\
                   Will not change:\nScreens: /inbox?x=1\n"
                .to_owned(),
            follow_up: String::new(),
            pointed: String::new(),
        }
    );

    // Newest first, with the optional fields present and empty; no screenshot bytes.
    let list = e.get("/v1/dev/requests", &dev).await.json();
    let rows = list["requests"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], json!(second_id));
    assert_eq!(rows[1]["id"], json!(first_id));
    assert_eq!(rows[1]["has_screenshot"], json!(true));
    for k in ["branch", "pull_request_url", "canary_id", "reason"] {
        assert!(rows[1].get(k).is_some_and(Value::is_null), "{k}");
    }
    let one = e.get(&format!("/v1/dev/requests/{first_id}"), &dev).await;
    assert_eq!(one.json()["title"], json!("Make the panel wider"));
    assert!(
        !one.text().contains("iVBOR"),
        "the screenshot is not returned"
    );

    // Another person listed in the server settings (same tenant) is an engineer since 0220:
    // their own list is empty, they may read the request (not theirs), and nothing more.
    assert_eq!(
        e.get("/v1/dev/requests", &other).await.json()["requests"],
        json!([])
    );
    let r = e.get(&format!("/v1/dev/requests/{first_id}"), &other).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["mine"], json!(false));
    let r = e
        .post(
            &format!("/v1/dev/requests/{first_id}/cancel"),
            &other,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        e.get(&format!("/v1/dev/requests/{first_id}"), &dev)
            .await
            .json()["status"],
        json!("dispatched"),
        "the other person's cancel did nothing"
    );

    // Cancelling is the owner's, once.
    let c = e
        .post(
            &format!("/v1/dev/requests/{first_id}/cancel"),
            &dev,
            json!({}),
        )
        .await;
    assert_eq!(c.status, StatusCode::OK);
    assert_eq!(c.json()["status"], json!("cancelled"));
    let c = e
        .post(
            &format!("/v1/dev/requests/{first_id}/cancel"),
            &dev,
            json!({}),
        )
        .await;
    assert_eq!(c.status, StatusCode::CONFLICT);
    assert_eq!(c.json()["code"], json!("not_cancellable"));
    let r = e
        .post("/v1/dev/requests/cr_unknown/cancel", &dev, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn without_ci_a_request_stays_queued_and_says_so() {
    let e = env("acme:dev@op.example", Arc::new(NoDispatcher));
    let f = e.w.tenant("acme").await;
    let (_, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["member"]).await;
    let r = e.file_and_approve(&dev, "T", "D").await;
    assert_eq!(r.json()["status"], json!("queued"));
    assert_eq!(r.json()["dispatch"], json!("not_configured"));
    assert_eq!(r.json()["message"], json!(ko_api::NOT_CONFIGURED_MESSAGE));
    let id = r.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(
        e.get(&format!("/v1/dev/requests/{id}"), &dev).await.json()["status"],
        json!("queued")
    );
    // A queued request can be cancelled.
    let c = e
        .post(&format!("/v1/dev/requests/{id}/cancel"), &dev, json!({}))
        .await;
    assert_eq!(c.json()["status"], json!("cancelled"));
    let kinds: Vec<String> = e.ledger(&f).await.into_iter().map(|(k, _)| k).collect();
    assert_eq!(kinds, ["filed", "approved", "cancelled"]);
}

#[tokio::test]
async fn a_failed_dispatch_is_failed_with_a_safe_reason() {
    let rec = Arc::new(Recorder::default());
    *rec.fail.lock().unwrap() = Some(DispatchError::Refused(403));
    let e = env("acme:dev@op.example", rec.clone());
    let f = e.w.tenant("acme").await;
    let (_, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["member"]).await;
    let r = e.file_and_approve(&dev, "T", "D").await;
    assert_eq!(r.json()["status"], json!("failed"));
    assert_eq!(r.json()["dispatch"], json!("failed"));
    // One plain sentence for the person (C3); the HTTP status is on the ledger only.
    let reason = DISPATCH_FAILED;
    assert_eq!(r.json()["reason"], json!(reason));
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let got = e.get(&format!("/v1/dev/requests/{id}"), &dev).await.json();
    assert_eq!(
        (got["status"].clone(), got["reason"].clone()),
        (json!("failed"), json!(reason))
    );
    // A failed request cannot be cancelled.
    let c = e
        .post(&format!("/v1/dev/requests/{id}/cancel"), &dev, json!({}))
        .await;
    assert_eq!(c.status, StatusCode::CONFLICT);
    let kinds: Vec<String> = e.ledger(&f).await.into_iter().map(|(k, _)| k).collect();
    assert_eq!(kinds, ["filed", "approved", "failed"]);
}

// ---------------------------------------------------------------- the GitHub dispatcher

#[derive(Debug, Clone)]
struct Hit {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

/// A GitHub stand-in on loopback: records each request and answers with a fixed status and a
/// body that echoes the Authorization header (so a leak of the body would leak the token).
struct Stub {
    base: String,
    hits: Arc<Mutex<Vec<Hit>>>,
}

type StubState = (Arc<Mutex<Vec<Hit>>>, StatusCode);

async fn stub_handler(
    State((hits, status)): State<StubState>,
    method: Method,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> (StatusCode, String) {
    let echoed = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    hits.lock().unwrap().push(Hit {
        method: method.to_string(),
        path: uri.path().to_owned(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_owned()))
            .collect(),
        body: body.to_vec(),
    });
    (status, format!("{BODY_MARKER} {echoed}"))
}

impl Stub {
    async fn start(status: StatusCode) -> Self {
        let hits = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .fallback(stub_handler)
            .with_state((hits.clone(), status));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { base, hits }
    }
}

fn github(api: &str) -> Arc<GithubWorkflowDispatcher> {
    // No proxy: the stub is on loopback whatever the environment says.
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    Arc::new(
        GithubWorkflowDispatcher::with_client(
            client,
            "acme/app",
            "dev-request.yml",
            "main",
            api,
            &Secret::new(TOKEN),
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn the_github_dispatcher_sends_the_declared_request_and_the_text_arrives_byte_for_byte() {
    let stub = Stub::start(StatusCode::NO_CONTENT).await;
    let e = env("acme:dev@op.example", github(&stub.base));
    let f = e.w.tenant("acme").await;
    let (_, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["member"]).await;

    let title = "x'; rm -rf / #\n$(id) `id` && ../../etc/passwd | \"q\" \\ {{ secrets.X }}";
    let description = "line one\n---\nkey: !!str value\n  - ${{ github.token }}\r\n'; DROP TABLE x;--\n../../x ünïcödé 🙂";
    let route = "/a/../b?c=d&e=f#g";
    let r = e
        .post(
            "/v1/dev/requests",
            &dev,
            json!({ "title": title, "description": description, "route": route }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_owned();
    assert!(stub.hits.lock().unwrap().is_empty(), "filing sends nothing");
    let plan = r.json()["request"]["shape"]["plan"].clone();
    let r = e.approve(&dev, &id).await;
    assert_eq!(r.json()["status"], json!("dispatched"), "{}", r.text());

    let hits = stub.hits.lock().unwrap().clone();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.method, "POST");
    assert_eq!(
        hit.path,
        "/repos/acme/app/actions/workflows/dev-request.yml/dispatches"
    );
    assert_eq!(hit.headers["authorization"], format!("Bearer {TOKEN}"));
    assert_eq!(hit.headers["accept"], "application/vnd.github+json");
    let sent: Value = serde_json::from_slice(&hit.body).unwrap();
    assert_eq!(
        sent,
        json!({
            "ref": "main",
            "inputs": {
                "request_id": id,
                "title": title,
                "description": description,
                "route": route,
                "action": "build",
                "lane": "ui",
                "iteration": "1",
                "plan": sent["inputs"]["plan"],
                "follow_up": "",
                "pointed": "",
            }
        })
    );
    // The plan sent is the approved plan, its hostile lines byte for byte.
    let plan_text = sent["inputs"]["plan"].as_str().unwrap();
    assert!(plan_text.starts_with("Summary: "), "{plan_text}");
    for line in plan["will_change"].as_array().unwrap() {
        assert!(plan_text.contains(line.as_str().unwrap()), "{plan_text}");
    }
    // Without a route the input is the empty string (workflow inputs are strings). The first
    // build is finished first: one runs at a time by default.
    e.post(&format!("/v1/dev/requests/{id}/cancel"), &dev, json!({}))
        .await;
    let r = e.file_and_approve(&dev, "T", "D").await;
    assert_eq!(r.json()["status"], json!("dispatched"), "{}", r.text());
    let hits = stub.hits.lock().unwrap().clone();
    let sent: Value = serde_json::from_slice(&hits[1].body).unwrap();
    assert_eq!(sent["inputs"]["route"], json!(""));
    assert_eq!(sent["inputs"].as_object().unwrap().len(), 10);
}

#[tokio::test]
async fn a_failed_github_dispatch_shows_neither_the_token_nor_the_response_body() {
    let stub = Stub::start(StatusCode::INTERNAL_SERVER_ERROR).await;
    let e = env("acme:dev@op.example", github(&stub.base));
    let f = e.w.tenant("acme").await;
    let (_, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["member"]).await;
    let r = e.file_and_approve(&dev, "T", "D").await;
    assert_eq!(r.json()["status"], json!("failed"));
    assert_eq!(r.json()["reason"], json!(DISPATCH_FAILED));
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let all = [
        r.text(),
        e.get(&format!("/v1/dev/requests/{id}"), &dev).await.text(),
        e.get("/v1/dev/requests", &dev).await.text(),
    ]
    .join("\n");
    assert!(!all.contains(TOKEN) && !all.contains(BODY_MARKER), "{all}");

    // Nothing listening: an unreachable CI is a fixed sentence, not a socket error.
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    let e = env("acme:dev@op.example", github(&closed));
    let f = e.w.tenant("acme").await;
    let (_, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["member"]).await;
    let r = e.file_and_approve(&dev, "T", "D").await;
    assert_eq!(r.json()["status"], json!("failed"));
    assert_eq!(r.json()["reason"], json!(DISPATCH_FAILED));
}

#[tokio::test]
async fn the_token_is_in_no_log_no_debug_print_no_error_and_not_the_ledger() {
    use std::io::Write;
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone, Default)]
    struct Logs(Arc<Mutex<Vec<u8>>>);
    impl Write for Logs {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> MakeWriter<'a> for Logs {
        type Writer = Logs;
        fn make_writer(&'a self) -> Logs {
            self.clone()
        }
    }
    let logs = Logs::default();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(logs.clone())
            .finish(),
    );

    let refusing = Stub::start(StatusCode::UNAUTHORIZED).await;
    let ok = Stub::start(StatusCode::NO_CONTENT).await;
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    let mut seen = Vec::new();
    for api in [&refusing.base, &ok.base, &closed] {
        let d = github(api);
        seen.push(format!("{d:?}"));
        let e = env("acme:dev@op.example", d.clone());
        seen.push(format!(
            "{:?}",
            DevSettings::new(DevAccess::none()).with_dispatcher(d)
        ));
        let f = e.w.tenant("acme").await;
        let (_, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["member"]).await;
        let r = e.file_and_approve(&dev, "T", "D").await;
        seen.push(r.text());
        let id = r.json()["id"].as_str().unwrap().to_owned();
        seen.push(e.get(&format!("/v1/dev/requests/{id}"), &dev).await.text());
        seen.push(e.get("/v1/audit?limit=1000", &f.admin_token).await.text());
        assert!(
            !e.w.history_contains(&f, TOKEN).await,
            "the ledger holds the token"
        );
    }
    for err in [
        DispatchError::NotConfigured,
        DispatchError::Refused(401),
        DispatchError::Unreachable,
        DispatchError::TimedOut,
        DispatchError::Failed,
    ] {
        seen.push(format!("{err} {err:?}"));
    }
    seen.push(format!("{:?}", Secret::new(TOKEN)));
    for s in &seen {
        assert!(!s.contains(TOKEN) && !s.contains("TOKEN-VALUE"), "{s}");
    }

    // A bad setting names the variable and never echoes the value.
    let bad = |pairs: Vec<(&'static str, &'static str)>| {
        dev_from(&move |n: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == n)
                .map(|(_, v)| (*v).to_owned())
        })
    };
    let e = bad(vec![
        ("KO_DEV_REPO", "acme/app"),
        ("KO_DEV_DISPATCH_TOKEN", "bad\ntoken"),
    ])
    .unwrap_err();
    assert!(
        e.0.contains("KO_DEV_DISPATCH_TOKEN") && !e.0.contains("bad"),
        "{e}"
    );

    let captured = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(
        captured.contains("change request dispatch"),
        "capture works: {captured}"
    );
    assert!(
        !captured.contains(TOKEN) && !captured.contains(BODY_MARKER),
        "{captured}"
    );
}

// ---------------------------------------------------------------- limits

#[tokio::test]
async fn size_limits_are_413_and_422() {
    let rec = Arc::new(Recorder::default());
    let e = env("acme:dev@op.example", rec.clone());
    let f = e.w.tenant("acme").await;
    let (_, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["member"]).await;
    let post = |v: Value| e.post("/v1/dev/requests", &dev, v);

    assert_eq!(
        post(json!({"title": "t".repeat(120), "description": "d"}))
            .await
            .status,
        StatusCode::CREATED
    );
    assert_eq!(
        post(json!({"title": "é".repeat(120), "description": "d"}))
            .await
            .status,
        StatusCode::CREATED
    );
    for v in [
        json!({"title": "t".repeat(121), "description": "d"}),
        json!({"title": "", "description": "d"}),
        json!({"title": "  ", "description": "d"}),
        json!({"title": "t", "description": ""}),
        json!({"title": "t", "description": "d".repeat(8001)}),
        json!({"title": "t", "description": "d", "route": "/".repeat(513)}),
        json!({"title": "t\u{0}", "description": "d"}),
        json!({"title": "t", "description": "d", "screenshot_png_base64": "!!not base64!!"}),
        json!({"title": "t", "description": "d", "screenshot_png_base64": base64::engine::general_purpose::STANDARD.encode(b"GIF89a....")}),
    ] {
        let r = post(v.clone()).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{v}: {}",
            r.text()
        );
    }
    assert_eq!(
        post(json!({"title": "t", "description": "d".repeat(8000)}))
            .await
            .status,
        StatusCode::CREATED
    );
    // Screenshot: exactly 2 MiB is accepted, one byte more is 413.
    let at = post(json!({"title": "t", "description": "d", "screenshot_png_base64": png_b64(2 * 1024 * 1024)})).await;
    assert_eq!(at.status, StatusCode::CREATED, "{}", at.text());
    let over = post(json!({"title": "t", "description": "d", "screenshot_png_base64": png_b64(2 * 1024 * 1024 + 1)})).await;
    assert_eq!(over.status, StatusCode::PAYLOAD_TOO_LARGE);
    // A body far past any valid one: 413 with a declared length, and without one.
    let huge = vec![b' '; 6 * 1024 * 1024];
    let r = call(
        &e.router,
        Method::POST,
        "/v1/dev/requests",
        Some(&dev),
        Some(huge.clone()),
        &[("content-length", huge.len().to_string())],
    )
    .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    let r = e.post_raw("/v1/dev/requests", &dev, huge.clone()).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    // Not JSON, an unknown field, a missing one: 400.
    for b in [
        &b"{nope"[..],
        br#"{"title":"t","description":"d","tenant":"x"}"#,
        br#"{"title":"t"}"#,
    ] {
        assert_eq!(
            e.post_raw("/v1/dev/requests", &dev, b.to_vec())
                .await
                .status,
            StatusCode::BAD_REQUEST
        );
    }
    // Someone without the flag is a 404 before any of the body is read.
    let (_, plain) = person(&e.w, &f, "Plain", "plain@acme.example", &["member"]).await;
    let r = e.post_raw("/v1/dev/requests", &plain, huge).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Refused requests were never stored: 2 + 1 + 1 filed, nothing else, and none of them is
    // dispatched before its plan is approved.
    assert_eq!(
        e.get("/v1/dev/requests", &dev).await.json()["requests"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(rec.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn twenty_requests_an_hour_per_person_then_429() {
    let rec = Arc::new(Recorder::default());
    let e = env("acme:dev@op.example,acme:other@op.example", rec.clone());
    let f = e.w.tenant("acme").await;
    let (_, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["member"]).await;
    let (_, other) = person(&e.w, &f, "Other", "other@op.example", &["member"]).await;

    // A refused request does not use up the allowance.
    assert_eq!(
        e.file(&dev, "", "d").await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    for i in 0..20 {
        let r = e.file(&dev, &format!("t{i}"), "d").await;
        assert_eq!(r.status, StatusCode::CREATED, "{i}: {}", r.text());
        e.clock.advance(Duration::seconds(10));
    }
    let r = e.file(&dev, "one too many", "d").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.json()["code"], json!("rate_limited"));
    // The first request was 200 s ago: it ages out 3400 s from now.
    assert_eq!(r.json()["details"]["retry_after_seconds"], json!(3400));
    assert!(
        rec.seen.lock().unwrap().is_empty(),
        "filing dispatches nothing"
    );
    assert_eq!(
        e.get("/v1/dev/requests", &dev).await.json()["requests"]
            .as_array()
            .unwrap()
            .len(),
        20
    );
    // It is per person.
    assert_eq!(
        e.file(&other, "mine", "d").await.status,
        StatusCode::CREATED
    );
    // Just before the oldest ages out: still refused. Then one slot opens, not twenty.
    e.clock.advance(Duration::seconds(3399));
    assert_eq!(
        e.file(&dev, "x", "d").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    e.clock.advance(Duration::seconds(1));
    assert_eq!(e.file(&dev, "x", "d").await.status, StatusCode::CREATED);
    assert_eq!(
        e.file(&dev, "y", "d").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // A cancelled request still counts.
    e.clock.advance(Duration::hours(2));
    let r = e.file(&dev, "z", "d").await;
    let id = r.json()["id"].as_str().unwrap().to_owned();
    e.post(&format!("/v1/dev/requests/{id}/cancel"), &dev, json!({}))
        .await;
}

#[test]
fn a_malformed_list_stops_the_server_naming_the_position_not_the_value() {
    let get = |value: &'static str| move |n: &str| (n == "KO_DEV_ACCESS").then(|| value.to_owned());
    assert!(dev_from(&get("")).unwrap().access.is_empty());
    assert!(
        !dev_from(&get("acme:a@x.io, globex:b@x.io"))
            .unwrap()
            .access
            .is_empty()
    );
    let e = dev_from(&get("acme:a@x.io,secret-person-name")).unwrap_err();
    assert!(e.0.contains("KO_DEV_ACCESS") && e.0.contains('2'), "{e}");
    assert!(!e.0.contains("secret-person-name"), "{e}");
    let e = dev_from(&get("acme:a@x.io,")).unwrap_err();
    assert!(e.0.contains('2'), "{e}");

    // CI settings: a repository needs its token, and a bad one names the variable only.
    let with = |pairs: Vec<(&'static str, &'static str)>| {
        move |n: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == n)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    let ok = dev_from(&with(vec![
        ("KO_DEV_ACCESS", "acme:a@x.io"),
        ("KO_DEV_REPO", "acme/app"),
        ("KO_DEV_DISPATCH_TOKEN", "t"),
    ]))
    .unwrap();
    assert!(format!("{ok:?}").contains("dispatching: true"));
    let e = dev_from(&with(vec![("KO_DEV_REPO", "acme/app")])).unwrap_err();
    assert!(e.0.contains("KO_DEV_DISPATCH_TOKEN"), "{e}");
    let e = dev_from(&with(vec![
        ("KO_DEV_REPO", "nonsense"),
        ("KO_DEV_DISPATCH_TOKEN", "t"),
    ]))
    .unwrap_err();
    assert!(
        e.0.contains("KO_DEV_REPO") && !e.0.contains("nonsense"),
        "{e}"
    );
    let e = dev_from(&with(vec![
        ("KO_DEV_REPO", "acme/app"),
        ("KO_DEV_DISPATCH_TOKEN", "t"),
        ("KO_DEV_GITHUB_API", "http://example.com"),
    ]))
    .unwrap_err();
    assert!(
        e.0.contains("KO_DEV_GITHUB_API") && !e.0.contains("example.com"),
        "{e}"
    );
    // Without a repository, requests are only recorded.
    let none = dev_from(&with(vec![("KO_DEV_ACCESS", "acme:a@x.io")])).unwrap();
    assert!(format!("{none:?}").contains("dispatching: false"));
}

#[tokio::test]
async fn assemble_refuses_to_start_on_a_malformed_list() {
    let backend = || ko_api::Backend {
        store: Arc::new(ko_store::MemoryStore::new()),
        registry: Arc::new(ko_control::MemoryRegistry::new()),
        persistent: false,
    };
    let models = || ko_models::ModelSet::offline(Arc::new(ko_models::MockChat::new()));
    let get = |n: &str| (n == "KO_DEV_ACCESS").then(|| "acme:fine@x.io,broken-entry".to_owned());
    let e = ko_api::assemble(&get, backend(), models(), true)
        .await
        .err()
        .expect("must not start");
    assert!(
        e.0.contains("KO_DEV_ACCESS") && !e.0.contains("broken-entry"),
        "{e}"
    );
    let ok = |n: &str| (n == "KO_DEV_ACCESS").then(|| "acme:fine@x.io".to_owned());
    let a = ko_api::assemble(&ok, backend(), models(), true)
        .await
        .unwrap();
    assert!(!a.extras.dev.access.is_empty());
}

// ---------------------------------------------------------------- the ledger

#[tokio::test]
async fn each_state_change_writes_one_ledger_entry_without_the_text() {
    let rec = Arc::new(Recorder::default());
    let e = env("acme:dev@op.example", rec.clone());
    let f = e.w.tenant("acme").await;
    let (dev_id, dev) = person(&e.w, &f, "Dev", "dev@op.example", &["member"]).await;
    let secret_text = "UNIQUE-DESCRIPTION-TEXT-7731";

    // Filed, approved and dispatched, then cancelled.
    let a = e
        .file_and_approve(&dev, "UNIQUE-TITLE-TEXT-5512", secret_text)
        .await;
    let a_id = a.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(
        e.ledger(&f)
            .await
            .iter()
            .map(|(k, _)| k.as_str())
            .collect::<Vec<_>>(),
        ["filed", "approved", "dispatched"]
    );
    e.post(&format!("/v1/dev/requests/{a_id}/cancel"), &dev, json!({}))
        .await;
    // Filed, approved and failed.
    *rec.fail.lock().unwrap() = Some(DispatchError::Unreachable);
    let b = e.file_and_approve(&dev, "t", secret_text).await;
    let b_id = b.json()["id"].as_str().unwrap().to_owned();
    // Refusals write nothing: unknown, someone else's, too long, already cancelled.
    e.post("/v1/dev/requests/cr_nope/cancel", &dev, json!({}))
        .await;
    e.post(&format!("/v1/dev/requests/{a_id}/cancel"), &dev, json!({}))
        .await;
    e.file(&dev, &"t".repeat(500), "d").await;

    let ledger = e.ledger(&f).await;
    let kinds: Vec<&str> = ledger.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "filed",
            "approved",
            "dispatched",
            "cancelled",
            "filed",
            "approved",
            "failed"
        ]
    );
    // What the person did is attributed to them; starting a build (and its failing) is the
    // server's own doing since 0220, so those entries are the system's.
    for (kind, actor) in &ledger {
        let theirs = actor.to_string().contains(&dev_id.to_string());
        assert_eq!(
            theirs,
            !matches!(kind.as_str(), "dispatched" | "failed"),
            "{kind}: {actor}"
        );
    }
    // The ids are in the ledger, the text is not.
    assert!(e.w.history_contains(&f, &a_id).await);
    assert!(e.w.history_contains(&f, &b_id).await);
    for text in [secret_text, "UNIQUE-TITLE-TEXT-5512"] {
        assert!(
            !e.w.history_contains(&f, text).await,
            "{text} reached the tenant's history"
        );
    }
}
