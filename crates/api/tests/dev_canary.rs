#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 0100: what CI reports for a change request (the signed callback) and the canary UI
//! bundles a person with dev access can switch their own session to.
//!
//! Since 0220 a request is built only once its plan is approved, so `Env::file` files and
//! approves; up to five builds run at once here so that several requests can wait for results.
//! Since 0222 a result may name only a bundle that is stored, so results with a canary make it
//! on disk first.
//!
//! The test world's people have no emails, so this file adds its own (with emails) and mounts its
//! own router, with a normal UI directory and a canary directory on disk, over the world's
//! runtime. Nothing here edits `tests/common`. The signature is computed here with the `hmac`
//! crate from the scheme documented in `dev/callback.rs`, not with the server's own code.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{DateTime, Duration, TimeZone, Utc};
use common::{Fixture, Resp, World};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use ko_api::{
    ApiExtras, ApiState, CallbackConfig, CanaryDir, ChangeDispatcher, DevAccess, DevLimits,
    DevSettings, DispatchError, DispatchRequest, Identity, MemoryRequests, dev_from,
    router_with_ui_and,
};
use ko_auth::{ManualClock, Secret};
use ko_kernel::{Person, PersonId};
use serde_json::{Value, json};
use sha2::Sha256;
use tower::ServiceExt;

const SECRET: &str = "ci-callback-SECRET-0123456789-abcdefghijklmnop";
const REPO: &str = "acme/app";
const ACCESS: &str = "acme:dev@op.example,acme:dev2@op.example";

fn start_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 5, 9, 0, 0).unwrap()
}

// ---------------------------------------------------------------- scratch directories

/// A scratch directory that removes itself.
struct Dir(PathBuf);

impl Dir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ko-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(std::fs::canonicalize(&dir).unwrap())
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The normal UI.
fn normal_ui() -> Dir {
    let d = Dir::new("ui");
    std::fs::write(d.path().join("index.html"), "<title>NORMAL-UI</title>").unwrap();
    std::fs::write(d.path().join("app.js"), "normal-js").unwrap();
    d
}

/// A canary bundle `id` under `root`.
fn bundle(root: &Path, id: &str) {
    let dir = root.join(id);
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(
        dir.join("index.html"),
        format!("<title>CANARY-{id}</title>"),
    )
    .unwrap();
    std::fs::write(dir.join("assets").join("app.js"), format!("canary-js-{id}")).unwrap();
}

// ---------------------------------------------------------------- the environment

#[derive(Default)]
struct Recorder {
    seen: Mutex<Vec<DispatchRequest>>,
}

#[async_trait]
impl ChangeDispatcher for Recorder {
    async fn dispatch(&self, request: &DispatchRequest) -> Result<(), DispatchError> {
        self.seen.lock().unwrap().push(request.clone());
        Ok(())
    }
}

struct Env {
    w: World,
    requests: Arc<MemoryRequests>,
    clock: ManualClock,
    ui: Dir,
    canaries: Dir,
    router: Router,
    f: Fixture,
    dev: (PersonId, String),
    dev2: (PersonId, String),
    plain: (PersonId, String),
}

fn settings(env_parts: &EnvParts, access: &str, callback: bool) -> DevSettings {
    let mut s = DevSettings::new(DevAccess::parse(access).unwrap())
        .with_requests(env_parts.requests.clone())
        .with_clock(Arc::new(env_parts.clock.clone()))
        .with_dispatcher(Arc::new(Recorder::default()))
        .with_limits(DevLimits {
            max_running: 5,
            runs_per_person: 1000,
            runs_per_month: 10_000,
            ..DevLimits::default()
        })
        .with_canary_dir(CanaryDir::open(env_parts.canaries).unwrap());
    if callback {
        s = s.with_callback(CallbackConfig::new(Secret::new(SECRET), REPO).unwrap());
    }
    s
}

struct EnvParts<'a> {
    requests: Arc<MemoryRequests>,
    clock: ManualClock,
    canaries: &'a Path,
}

fn mount(w: &World, ui: &Path, dev: DevSettings) -> Router {
    router_with_ui_and(
        ApiState {
            runtime: w.rt.clone(),
            auth: Arc::new(w.tokens.clone()),
            worker_inline: true,
        },
        ui,
        ApiExtras {
            dev,
            ..ApiExtras::default()
        },
    )
    .unwrap()
}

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

async fn env_with(callback: bool) -> Env {
    let w = World::new();
    let clock = ManualClock::new(start_time());
    let requests = Arc::new(MemoryRequests::new());
    let ui = normal_ui();
    let canaries = Dir::new("canaries");
    let parts = EnvParts {
        requests: requests.clone(),
        clock: clock.clone(),
        canaries: canaries.path(),
    };
    let router = mount(&w, ui.path(), settings(&parts, ACCESS, callback));
    let f = w.tenant("acme").await;
    let dev = person(&w, &f, "Dev", "dev@op.example", &["member"]).await;
    let dev2 = person(&w, &f, "Dev2", "dev2@op.example", &["member"]).await;
    let plain = person(&w, &f, "Plain", "plain@acme.example", &["member"]).await;
    Env {
        w,
        requests,
        clock,
        ui,
        canaries,
        router,
        f,
        dev,
        dev2,
        plain,
    }
}

async fn env() -> Env {
    env_with(true).await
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

fn header_of(r: &Resp, name: &str) -> String {
    r.headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

fn cookie(id: &str) -> (&'static str, String) {
    ("cookie", format!("ko_canary={id}"))
}

fn sign(secret: &str, t: i64, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(t.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    let hex: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("t={t},v1={hex}")
}

impl Env {
    fn now(&self) -> i64 {
        use ko_auth::Clock;
        self.clock.now().timestamp()
    }

    async fn get(&self, uri: &str, token: &str) -> Resp {
        call(&self.router, Method::GET, uri, Some(token), None, &[]).await
    }

    async fn get_with(&self, uri: &str, token: Option<&str>, extra: &[(&str, String)]) -> Resp {
        call(&self.router, Method::GET, uri, token, None, extra).await
    }

    async fn post(&self, uri: &str, token: &str, body: Value) -> Resp {
        call(
            &self.router,
            Method::POST,
            uri,
            Some(token),
            Some(body.to_string().into_bytes()),
            &[],
        )
        .await
    }

    /// A change request filed by `token`'s person, its plan approved and its build started;
    /// returns its id.
    async fn file(&self, token: &str) -> String {
        let r = self
            .post(
                "/v1/dev/requests",
                token,
                json!({ "title": "t", "description": "d" }),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        let id = r.json()["id"].as_str().unwrap().to_owned();
        let a = self
            .post(&format!("/v1/dev/requests/{id}/approve"), token, json!({}))
            .await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.text());
        assert_eq!(a.json()["status"], json!("dispatched"), "{}", a.text());
        id
    }

    /// Sends `body` to the callback with the given header (or none).
    async fn raw_result(&self, id: &str, body: &[u8], signature: Option<String>) -> Resp {
        let extra: Vec<(&str, String)> = signature
            .map(|s| vec![("x-ko-signature", s)])
            .unwrap_or_default();
        call(
            &self.router,
            Method::POST,
            &format!("/v1/dev/requests/{id}/result"),
            None,
            Some(body.to_vec()),
            &extra,
        )
        .await
    }

    /// Signs with the right secret at the clock's time.
    async fn result(&self, id: &str, body: &Value) -> Resp {
        let bytes = body.to_string().into_bytes();
        let sig = sign(SECRET, self.now(), &bytes);
        self.raw_result(id, &bytes, Some(sig)).await
    }

    async fn request(&self, token: &str, id: &str) -> Value {
        let r = self.get(&format!("/v1/dev/requests/{id}"), token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()
    }

    /// The ledger entries of this feature, oldest first: (message after `audit: `, actor).
    async fn ledger(&self) -> Vec<(String, Value)> {
        let r = self.get("/v1/audit?limit=1000", &self.f.admin_token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let mut out: Vec<(String, Value)> = r
            .text()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter_map(|v| {
                let m = v["message"].as_str()?.strip_prefix("audit: dev_")?;
                Some((m.to_owned(), v["actor"].clone()))
            })
            .collect();
        out.reverse();
        out
    }

    /// Files a request as `token` and records it opened with `canary` as its canary straight in
    /// the store, whatever is on disk: a bundle that went bad after it was stored. (A result
    /// naming a bundle that is not stored is refused since 0222.)
    async fn owns_unchecked(&self, token: &str, canary: &str) -> String {
        use ko_api::{ChangeRequests, DevEffects, RequestStatus};
        let id = self.file(token).await;
        let mut set = |r: &mut ko_api::ChangeRequest| {
            r.status = RequestStatus::Opened;
            r.canary_id = Some(canary.to_owned());
            Ok(Some(DevEffects::default()))
        };
        self.requests
            .update(&id, None, start_time(), &mut set)
            .await
            .unwrap();
        id
    }

    /// Files a request as `token` and has CI report it opened with `canary` as its canary; makes
    /// the bundle on disk.
    async fn with_canary(&self, token: &str, canary: &str) -> String {
        let id = self.file(token).await;
        bundle(self.canaries.path(), canary);
        let r = self.result(&id, &opened(&id, Some(canary))).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        id
    }
}

/// The shape of `scripts/dev/write_result.py`'s `result.json` for an opened request.
fn opened(id: &str, canary: Option<&str>) -> Value {
    json!({
        "request_id": id,
        "outcome": "opened",
        "branch": format!("dev/{id}"),
        "pull_request_url": "https://github.com/acme/app/pull/17",
        "check": "passed",
        "reason": null,
        "canary_id": canary,
    })
}

/// The shape for a failed run.
fn failed(id: &str, reason: &str) -> Value {
    json!({
        "request_id": id,
        "outcome": "failed",
        "branch": null,
        "pull_request_url": null,
        "check": "not_run",
        "reason": reason,
        "canary_id": null,
    })
}

// ================================================================ the callback

#[tokio::test]
async fn a_good_signature_moves_the_request_and_fills_its_fields_and_the_ledger_says_so() {
    let e = env().await;
    let id = e.file(&e.dev.1).await;
    assert_eq!(e.request(&e.dev.1, &id).await["status"], "dispatched");

    // A canary id that names no stored bundle is refused (0222), and changes nothing.
    let r = e.result(&id, &opened(&id, Some("canarya1b2c3"))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    assert_eq!(e.request(&e.dev.1, &id).await["status"], "dispatched");
    bundle(e.canaries.path(), "canarya1b2c3");
    let r = e.result(&id, &opened(&id, Some("canarya1b2c3"))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        r.json(),
        json!({ "id": id, "status": "opened", "changed": true })
    );
    let v = e.request(&e.dev.1, &id).await;
    assert_eq!(v["status"], "opened");
    assert_eq!(v["branch"], format!("dev/{id}"));
    assert_eq!(v["pull_request_url"], "https://github.com/acme/app/pull/17");
    assert_eq!(v["canary_id"], "canarya1b2c3");
    assert_eq!(v["reason"], Value::Null);

    // One ledger entry for it, written by the system, not by the person.
    let ledger = e.ledger().await;
    let kinds: Vec<&str> = ledger.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "request.filed",
            "request.approved",
            "request.dispatched",
            "request.opened"
        ]
    );
    assert_eq!(ledger[3].1, json!("system"));
    assert!(e.w.history_contains(&e.f, &id).await);
}

#[tokio::test]
async fn every_outcome_of_write_result_maps_to_its_state() {
    let e = env().await;

    // A check that failed on an opened pull request.
    let a = e.file(&e.dev.1).await;
    let mut body = opened(&a, None);
    body["check"] = json!("failed");
    assert_eq!(e.result(&a, &body).await.json()["status"], "check_failed");
    assert_eq!(e.request(&e.dev.1, &a).await["status"], "check_failed");

    // The server's own words too.
    let b = e.file(&e.dev.1).await;
    let mut body = opened(&b, None);
    body["outcome"] = json!("check_failed");
    body["check"] = json!(null);
    assert_eq!(e.result(&b, &body).await.json()["status"], "check_failed");

    // Failed and refused carry a reason, shown as fixed text, never the code's raw input.
    let c = e.file(&e.dev.1).await;
    let r = e.result(&c, &failed(&c, "agent_failed")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let v = e.request(&e.dev.1, &c).await;
    assert_eq!(v["status"], "failed");
    assert_eq!(
        v["reason"],
        "The assistant stopped before it finished. Try asking again, with more detail."
    );
    assert_eq!(v["branch"], Value::Null);
    assert_eq!(v["pull_request_url"], Value::Null);

    let d = e.file(&e.dev.1).await;
    let mut body = failed(&d, "no_changes");
    body["outcome"] = json!("refused");
    assert_eq!(e.result(&d, &body).await.json()["status"], "refused");
    assert_eq!(
        e.request(&e.dev.1, &d).await["reason"],
        "Nothing was changed. The request may need more detail."
    );

    let kinds: Vec<String> = e.ledger().await.into_iter().map(|(k, _)| k).collect();
    for want in ["request.check_failed", "request.failed", "request.refused"] {
        assert!(kinds.iter().any(|k| k == want), "{want} in {kinds:?}");
    }
}

#[tokio::test]
async fn a_bad_signature_a_stale_or_future_timestamp_and_a_missing_header_are_refused_alike() {
    let e = env().await;
    let id = e.file(&e.dev.1).await;
    let body = opened(&id, None).to_string().into_bytes();
    let now = e.now();
    let good = sign(SECRET, now, &body);

    let mut refused: Vec<(&str, Option<String>)> = vec![
        ("no header", None),
        (
            "wrong secret",
            Some(sign("another-secret-0123456789-0123456789ab", now, &body)),
        ),
        ("garbage", Some("hello".to_owned())),
        ("no timestamp", Some(good.replacen("t=", "x=", 1))),
        ("empty signature", Some(format!("t={now},v1="))),
        ("non-hex", Some(format!("t={now},v1={}", "zz".repeat(32)))),
        ("short", Some(format!("t={now},v1=00"))),
        // Signed for another time than the header says.
        (
            "moved time",
            Some(format!(
                "t={},{}",
                now + 1,
                &good[good.find("v1=").unwrap()..]
            )),
        ),
        // Another body.
        ("other body", Some(sign(SECRET, now, b"{}"))),
        // Eleven minutes old, one second ahead of the allowance.
        ("stale", Some(sign(SECRET, now - 601, &body))),
        ("future", Some(sign(SECRET, now + 61, &body))),
    ];
    refused.push(("uppercased prefix", Some(good.to_uppercase())));
    let mut texts = Vec::new();
    for (what, sig) in refused {
        let r = e.raw_result(&id, &body, sig).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{what}: {}", r.text());
        assert_eq!(r.json()["code"], "invalid_signature", "{what}");
        texts.push(r.text());
    }
    // Every refusal says the same thing.
    assert!(texts.windows(2).all(|w| w[0] == w[1]), "{texts:?}");
    assert_eq!(e.request(&e.dev.1, &id).await["status"], "dispatched");

    // The window's edges are inside it.
    for t in [now - 600, now + 60, now] {
        let id = e.file(&e.dev.1).await;
        let body = opened(&id, None).to_string().into_bytes();
        let r = e.raw_result(&id, &body, Some(sign(SECRET, t, &body))).await;
        assert_eq!(r.status, StatusCode::OK, "t={}: {}", t - now, r.text());
    }

    // The injectable clock decides: the same signature is refused once ten minutes have passed.
    let id = e.file(&e.dev.1).await;
    let body = opened(&id, None).to_string().into_bytes();
    let sig = sign(SECRET, e.now(), &body);
    e.clock.advance(Duration::seconds(601));
    let r = e.raw_result(&id, &body, Some(sig)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_signature_is_checked_before_anything_is_looked_up() {
    let e = env().await;
    let known = e.file(&e.dev.1).await;
    let unknown = "cr_AAAAAAAAAAAAAAAAAAAAAA";
    let body = opened(unknown, None).to_string().into_bytes();
    // Unsigned: the same 401 for a known and an unknown id, so the route is no oracle.
    let a = e.raw_result(&known, &body, None).await;
    let b = e.raw_result(unknown, &body, None).await;
    assert_eq!((a.status, &a.body), (StatusCode::UNAUTHORIZED, &b.body));
    assert_eq!(b.status, StatusCode::UNAUTHORIZED);
    // Signed: an unknown id (or one that cannot be an id) is a plain 404.
    for id in [unknown, "cr_short", "nonsense", "dev%2Fcr_x"] {
        let r = e.result(id, &opened(id, None)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}: {}", r.text());
    }
    // A method the route does not offer is a 404.
    let r = call(
        &e.router,
        Method::GET,
        &format!("/v1/dev/requests/{known}/result"),
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn with_no_secret_set_the_route_is_a_404_even_for_a_valid_signature() {
    let e = env_with(false).await;
    let id = e.file(&e.dev.1).await;
    let unknown_path = e.get_with("/v1/dev/nothing", Some(&e.dev.1), &[]).await;
    let body = opened(&id, None).to_string().into_bytes();
    let sig = sign(SECRET, e.now(), &body);
    for sig in [Some(sig), None] {
        let r = e.raw_result(&id, &body, sig).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        assert_eq!(r.body, unknown_path.body, "same as an unknown path");
    }
    assert_eq!(e.request(&e.dev.1, &id).await["status"], "dispatched");
}

#[tokio::test]
async fn pull_requests_must_be_on_the_configured_repository() {
    let e = env().await;
    let id = e.file(&e.dev.1).await;
    for url in [
        "https://github.com/acme/other/pull/17",
        "https://github.com/evil/app/pull/17",
        "https://github.com.evil.example/acme/app/pull/17",
        "https://evil.example/acme/app/pull/17",
        "http://github.com/acme/app/pull/17",
        "https://github.com/acme/app/pull/17/files",
        "https://github.com/acme/app/pull/17?x=1",
        "https://github.com/acme/app/issues/17",
        "https://user@github.com/acme/app/pull/17",
        "https://github.com/acme/app/pull/0",
        "javascript:alert(1)",
        "",
    ] {
        let mut body = opened(&id, None);
        body["pull_request_url"] = json!(url);
        let r = e.result(&id, &body).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{url}: {}",
            r.text()
        );
        assert_eq!(r.json()["code"], "invalid_result");
        assert!(!r.text().contains("evil"), "no echo: {}", r.text());
    }
    assert_eq!(e.request(&e.dev.1, &id).await["status"], "dispatched");
    // The repository's own name in another spelling is its pull request, stored as configured.
    let mut body = opened(&id, None);
    body["pull_request_url"] = json!("https://github.com/ACME/App/pull/18");
    assert_eq!(e.result(&id, &body).await.status, StatusCode::OK);
    assert_eq!(
        e.request(&e.dev.1, &id).await["pull_request_url"],
        "https://github.com/acme/app/pull/18"
    );
}

#[tokio::test]
async fn a_body_that_does_not_fit_the_request_is_refused_and_changes_nothing() {
    let e = env().await;
    let id = e.file(&e.dev.1).await;
    let other = e.file(&e.dev.1).await;
    let mut cases: Vec<(&str, Value)> = Vec::new();
    cases.push(("another request's id", opened(&other, None)));
    let mut b = opened(&id, None);
    b["request_id"] = Value::Null;
    cases.push(("no id", b));
    let mut b = opened(&id, None);
    b["branch"] = json!("dev/cr_BBBBBBBBBBBBBBBBBBBBBB");
    cases.push(("another branch", b));
    let mut b = opened(&id, None);
    b["branch"] = json!(null);
    cases.push(("opened without a branch", b));
    let mut b = opened(&id, None);
    b["pull_request_url"] = json!(null);
    cases.push(("opened without a link", b));
    let mut b = opened(&id, None);
    b["outcome"] = json!("merged");
    cases.push(("unknown outcome", b));
    let mut b = opened(&id, None);
    b["check"] = json!("maybe");
    cases.push(("unknown check", b));
    let mut b = opened(&id, None);
    b["reason"] = json!("agent_failed");
    cases.push(("a reason on an opened request", b));
    let mut b = failed(&id, "<script>alert(1)</script>");
    b["reason"] = json!("<script>alert(1)</script>");
    cases.push(("a reason that is not a code", b));
    let mut b = failed(&id, "agent_failed");
    b["canary_id"] = json!("canarya1b2c3");
    cases.push(("a canary on a failure", b));
    for bad in ["../x", "ABCDEFGH1", "short", "has-dash-1", &"a".repeat(41)] {
        cases.push(("a bad canary id", opened(&id, Some(bad))));
    }
    for (what, body) in cases {
        let r = e.result(&id, &body).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{what}: {}",
            r.text()
        );
    }
    // An extra field, and a body that is not JSON, signed as they are.
    let mut b = opened(&id, None);
    b["extra"] = json!(1);
    assert_eq!(e.result(&id, &b).await.status, StatusCode::BAD_REQUEST);
    let junk = b"not json".to_vec();
    let sig = sign(SECRET, e.now(), &junk);
    assert_eq!(
        e.raw_result(&id, &junk, Some(sig)).await.status,
        StatusCode::BAD_REQUEST
    );
    // A body over the limit is refused before the signature is even looked at.
    let huge = vec![b' '; 20_000];
    let r = e.raw_result(&id, &huge, None).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(e.request(&e.dev.1, &id).await["status"], "dispatched");
    assert_eq!(e.request(&e.dev.1, &other).await["status"], "dispatched");
}

#[tokio::test]
async fn a_replay_changes_nothing_and_a_different_result_is_a_conflict() {
    let e = env().await;
    let id = e.file(&e.dev.1).await;
    let body = opened(&id, None);
    assert_eq!(e.result(&id, &body).await.json()["changed"], true);
    let before = e.request(&e.dev.1, &id).await;
    let ledger_before = e.ledger().await;

    // The same body again (later, with a fresh signature, and with the old one still in time).
    let bytes = body.to_string().into_bytes();
    let old = sign(SECRET, e.now(), &bytes);
    e.clock.advance(Duration::seconds(30));
    for sig in [old, sign(SECRET, e.now(), &bytes)] {
        let r = e.raw_result(&id, &bytes, Some(sig)).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        assert_eq!(
            r.json(),
            json!({ "id": id, "status": "opened", "changed": false })
        );
    }
    assert_eq!(e.request(&e.dev.1, &id).await, before, "updated_at too");
    assert_eq!(e.ledger().await, ledger_before, "no second entry");

    // Another result for the same request is refused.
    let r = e.result(&id, &failed(&id, "agent_failed")).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    assert_eq!(r.json()["code"], "already_reported");
    let mut other = opened(&id, None);
    other["pull_request_url"] = json!("https://github.com/acme/app/pull/99");
    assert_eq!(e.result(&id, &other).await.status, StatusCode::CONFLICT);
    assert_eq!(e.request(&e.dev.1, &id).await, before);

    // A canary id may be added later by an otherwise identical report, once.
    bundle(e.canaries.path(), "canarya1b2c3");
    bundle(e.canaries.path(), "canaryzzzzzz");
    let r = e.result(&id, &opened(&id, Some("canarya1b2c3"))).await;
    assert_eq!(r.json()["changed"], true, "{}", r.text());
    assert_eq!(e.request(&e.dev.1, &id).await["canary_id"], "canarya1b2c3");
    let r = e.result(&id, &opened(&id, Some("canarya1b2c3"))).await;
    assert_eq!(r.json()["changed"], false);
    let r = e.result(&id, &opened(&id, Some("canaryzzzzzz"))).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_cancelled_request_stays_cancelled_and_a_canary_id_has_one_owner() {
    let e = env().await;
    let id = e.file(&e.dev.1).await;
    let r = e
        .post(
            &format!("/v1/dev/requests/{id}/cancel"),
            &e.dev.1,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = e.result(&id, &opened(&id, None)).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    assert_eq!(e.request(&e.dev.1, &id).await["status"], "cancelled");

    // Two requests cannot hold the same canary id, whoever filed them.
    bundle(e.canaries.path(), "canarya1b2c3");
    let first = e.file(&e.dev.1).await;
    assert_eq!(
        e.result(&first, &opened(&first, Some("canarya1b2c3")))
            .await
            .status,
        StatusCode::OK
    );
    let second = e.file(&e.dev2.1).await;
    let r = e
        .result(&second, &opened(&second, Some("canarya1b2c3")))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    assert_eq!(r.json()["code"], "canary_taken");
    assert_eq!(e.request(&e.dev2.1, &second).await["status"], "dispatched");
}

#[tokio::test]
async fn the_secret_is_in_no_log_no_error_no_debug_print_no_response_and_not_the_ledger() {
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

    let e = env().await;
    let id = e.file(&e.dev.1).await;
    let mut seen: Vec<String> = Vec::new();
    let body = opened(&id, None).to_string().into_bytes();
    let attempts = [
        None,
        Some("t=1,v1=00".to_owned()),
        Some(sign(
            "wrong-secret-0123456789-0123456789abcdef",
            e.now(),
            &body,
        )),
        Some(sign(SECRET, e.now(), &body)),
        Some(sign(SECRET, e.now(), &body)),
    ];
    for sig in attempts {
        let r = e.raw_result(&id, &body, sig).await;
        seen.push(format!("{:?} {}", r.headers, r.text()));
    }
    seen.push(e.get("/v1/audit?limit=1000", &e.f.admin_token).await.text());
    seen.push(
        e.get(&format!("/v1/dev/requests/{id}"), &e.dev.1)
            .await
            .text(),
    );
    let cfg = CallbackConfig::new(Secret::new(SECRET), REPO).unwrap();
    seen.push(format!("{cfg:?}"));
    seen.push(format!(
        "{:?}",
        DevSettings::new(DevAccess::none()).with_callback(cfg)
    ));
    assert!(
        !e.w.history_contains(&e.f, SECRET).await
            && !e.w.history_contains(&e.f, "SECRET-0123").await,
        "the ledger holds the secret"
    );

    // A bad setting names the variable and never the value.
    let get = |pairs: Vec<(&'static str, &'static str)>| {
        dev_from(&move |n: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == n)
                .map(|(_, v)| (*v).to_owned())
        })
    };
    let short = get(vec![
        ("KO_DEV_REPO", REPO),
        ("KO_DEV_DISPATCH_TOKEN", "ghs_token"),
        ("KO_DEV_CALLBACK_SECRET", "too-short-secret"),
    ])
    .unwrap_err();
    assert!(
        short.0.contains("KO_DEV_CALLBACK_SECRET") && !short.0.contains("too-short"),
        "{short}"
    );
    seen.push(short.0);
    let no_repo = get(vec![("KO_DEV_CALLBACK_SECRET", SECRET)]).unwrap_err();
    assert!(no_repo.0.contains("KO_DEV_REPO"), "{no_repo}");
    seen.push(no_repo.0);
    let dir_missing =
        get(vec![("KO_UI_CANARY_DIR", "/definitely/not/a/dir-PATHMARK")]).unwrap_err();
    assert!(
        dir_missing.0.contains("KO_UI_CANARY_DIR") && !dir_missing.0.contains("PATHMARK"),
        "{dir_missing}"
    );
    let ok = get(vec![
        ("KO_DEV_REPO", REPO),
        ("KO_DEV_DISPATCH_TOKEN", "ghs_token"),
        ("KO_DEV_CALLBACK_SECRET", SECRET),
    ])
    .unwrap();
    seen.push(format!("{ok:?}"));
    assert!(ok.callback.is_some());

    for s in &seen {
        assert!(!s.contains(SECRET) && !s.contains("SECRET-0123"), "{s}");
    }
    let captured = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(
        !captured.contains(SECRET) && !captured.contains("SECRET-0123"),
        "{captured}"
    );
}

// ================================================================ canary bundles

#[tokio::test]
async fn a_dev_person_switches_to_their_canary_and_gets_its_files_with_the_headers() {
    let e = env().await;
    let canary = "canarya1b2c3";
    let id = e.with_canary(&e.dev.1, canary).await;
    let c = cookie(canary);

    // Before the switch: the normal UI and no canary in /v1/me.
    let r = e.get_with("/", Some(&e.dev.1), &[]).await;
    assert_eq!(r.text(), "<title>NORMAL-UI</title>");
    assert!(r.headers.get("x-ko-canary").is_none());
    assert_eq!(
        e.get("/v1/me", &e.dev.1).await.json()["canary"],
        Value::Null
    );

    // The switch.
    let r = e
        .post("/v1/dev/canary", &e.dev.1, json!({ "canary_id": canary }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json(), json!({ "canary_id": canary, "request_id": id }));
    let set = header_of(&r, "set-cookie");
    assert!(
        set.starts_with(&format!("ko_canary={canary};"))
            && set.contains("HttpOnly")
            && set.contains("SameSite=Lax")
            && set.contains("Max-Age=28800")
            && set.contains("Path=/")
            && !set.contains("Secure"),
        "{set}"
    );
    assert_eq!(header_of(&r, "cache-control"), "no-store");
    // Over https the cookie is Secure.
    let r = call(
        &e.router,
        Method::POST,
        "/v1/dev/canary",
        Some(&e.dev.1),
        Some(json!({ "canary_id": canary }).to_string().into_bytes()),
        &[("x-forwarded-proto", "https".to_owned())],
    )
    .await;
    assert!(header_of(&r, "set-cookie").contains("; Secure"));
    // And the ledger knows who switched to what.
    let ledger = e.ledger().await;
    assert!(
        ledger.iter().any(|(k, _)| k == "canary.selected"),
        "{ledger:?}"
    );
    assert!(e.w.history_contains(&e.f, canary).await);

    // The canary's index (also for a deep link), its assets, and its 404s: never the normal UI.
    for path in [
        "/",
        "/index.html",
        "/ask",
        "/t/2f6c0c1e-0000-4000-8000-000000000000",
    ] {
        let r = e
            .get_with(path, Some(&e.dev.1), std::slice::from_ref(&c))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{path}");
        assert_eq!(
            r.text(),
            format!("<title>CANARY-{canary}</title>"),
            "{path}"
        );
        assert_eq!(header_of(&r, "x-ko-canary"), canary);
        assert_eq!(header_of(&r, "cache-control"), "no-store");
        assert!(header_of(&r, "content-security-policy").contains("default-src 'none'"));
        assert_eq!(header_of(&r, "x-content-type-options"), "nosniff");
    }
    let r = e
        .get_with("/assets/app.js", Some(&e.dev.1), std::slice::from_ref(&c))
        .await;
    assert_eq!(r.text(), format!("canary-js-{canary}"));
    assert_eq!(header_of(&r, "x-ko-canary"), canary);
    assert_eq!(header_of(&r, "cache-control"), "no-store");
    assert!(header_of(&r, "content-type").starts_with("text/javascript"));
    // The normal UI's own file is not in the bundle.
    let r = e
        .get_with("/app.js", Some(&e.dev.1), std::slice::from_ref(&c))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(!r.text().contains("normal-js"));
    assert_eq!(header_of(&r, "x-ko-canary"), canary);

    // /v1/me names it.
    let me = call(
        &e.router,
        Method::GET,
        "/v1/me",
        Some(&e.dev.1),
        None,
        std::slice::from_ref(&c),
    )
    .await;
    assert_eq!(me.json()["canary"], json!(canary));
    assert_eq!(me.json()["dev_access"], json!(true));

    // The same person without the cookie is on the normal UI; so is the cookie without a session.
    let r = e.get_with("/", Some(&e.dev.1), &[]).await;
    assert_eq!(r.text(), "<title>NORMAL-UI</title>");
    let r = e.get_with("/", None, std::slice::from_ref(&c)).await;
    assert_eq!(r.text(), "<title>NORMAL-UI</title>");
    let r = e
        .get_with("/", Some("not-a-token"), std::slice::from_ref(&c))
        .await;
    assert_eq!(r.text(), "<title>NORMAL-UI</title>");

    // Switching back clears the cookie.
    let r = call(
        &e.router,
        Method::DELETE,
        "/v1/dev/canary",
        Some(&e.dev.1),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let set = header_of(&r, "set-cookie");
    assert!(
        set.starts_with("ko_canary=;") && set.contains("Max-Age=0"),
        "{set}"
    );
}

#[tokio::test]
async fn the_api_is_never_served_from_a_bundle() {
    let e = env().await;
    let canary = "canarya1b2c3";
    e.with_canary(&e.dev.1, canary).await;
    // A file at a path under /v1 inside the bundle must not be reachable either.
    std::fs::create_dir_all(e.canaries.path().join(canary).join("v1")).unwrap();
    std::fs::write(
        e.canaries.path().join(canary).join("v1").join("me"),
        "BUNDLE-V1",
    )
    .unwrap();
    std::fs::write(e.canaries.path().join(canary).join("healthz"), "BUNDLE-HZ").unwrap();
    let c = cookie(canary);
    for path in [
        "/v1/me",
        "/v1/dev/requests",
        "/v1/nothing-here",
        "/v1/%2e%2e/index.html",
        "/v1/",
        "/healthz",
        "/auth/config",
        "/mcp/x",
        "/scim/v2/Users",
    ] {
        let r = e
            .get_with(path, Some(&e.dev.1), std::slice::from_ref(&c))
            .await;
        assert!(
            r.headers.get("x-ko-canary").is_none(),
            "{path} carries the canary header"
        );
        let text = r.text();
        assert!(
            !text.contains("CANARY-") && !text.contains("BUNDLE-"),
            "{path}: {text}"
        );
        assert!(
            r.status != StatusCode::OK
                || header_of(&r, "content-type").starts_with("application/json"),
            "{path}"
        );
    }
    // A route that exists answers as without the cookie.
    let with = e
        .get_with("/v1/me", Some(&e.dev.1), std::slice::from_ref(&c))
        .await;
    let without = e.get_with("/v1/me", Some(&e.dev.1), &[]).await;
    assert_eq!(with.status, StatusCode::OK);
    assert_eq!(with.json()["display_name"], without.json()["display_name"]);
    // And an unknown path under /v1 is the API's JSON 404.
    let r = e
        .get_with("/v1/nothing-here", Some(&e.dev.1), std::slice::from_ref(&c))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.json()["code"], "not_found");
}

#[tokio::test]
async fn a_person_without_dev_access_with_the_same_cookie_gets_the_normal_ui() {
    let e = env().await;
    let canary = "canarya1b2c3";
    e.with_canary(&e.dev.1, canary).await;
    let c = cookie(canary);
    for token in [&e.plain.1, &e.f.admin_token] {
        let r = e.get_with("/", Some(token), std::slice::from_ref(&c)).await;
        assert_eq!(r.text(), "<title>NORMAL-UI</title>");
        assert!(r.headers.get("x-ko-canary").is_none());
        assert_ne!(header_of(&r, "cache-control"), "no-store");
        assert!(r.headers.get("set-cookie").is_none(), "ignored silently");
        let r = e
            .get_with("/app.js", Some(token), std::slice::from_ref(&c))
            .await;
        assert_eq!(r.text(), "normal-js");
        let me = call(
            &e.router,
            Method::GET,
            "/v1/me",
            Some(token),
            None,
            std::slice::from_ref(&c),
        )
        .await;
        assert_eq!(me.json()["canary"], Value::Null);
        assert_eq!(me.json()["dev_access"], json!(false));
    }
    // And they cannot switch: the same 404 as an unknown path.
    let unknown = e.get_with("/v1/dev/nothing", Some(&e.plain.1), &[]).await;
    for token in [
        Some(e.plain.1.as_str()),
        Some(e.f.admin_token.as_str()),
        Some("nope"),
        None,
    ] {
        for method in [Method::POST, Method::DELETE, Method::GET] {
            let r = call(
                &e.router,
                method.clone(),
                "/v1/dev/canary",
                token,
                Some(json!({ "canary_id": canary }).to_string().into_bytes()),
                &[],
            )
            .await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{method} {token:?}");
            assert_eq!(r.body, unknown.body);
            assert!(r.headers.get("set-cookie").is_none());
        }
    }
}

#[tokio::test]
async fn losing_dev_access_ends_the_canary_at_the_next_request() {
    let e = env().await;
    let canary = "canarya1b2c3";
    e.with_canary(&e.dev.1, canary).await;
    let c = cookie(canary);
    let r = e
        .get_with("/", Some(&e.dev.1), std::slice::from_ref(&c))
        .await;
    assert_eq!(header_of(&r, "x-ko-canary"), canary);

    // The operator rebuilds the settings without this person (the request store is the same).
    let parts = EnvParts {
        requests: e.requests.clone(),
        clock: e.clock.clone(),
        canaries: e.canaries.path(),
    };
    let without = mount(
        &e.w,
        e.ui.path(),
        settings(&parts, "acme:dev2@op.example", true),
    );
    let r = call(
        &without,
        Method::GET,
        "/",
        Some(&e.dev.1),
        None,
        std::slice::from_ref(&c),
    )
    .await;
    assert_eq!(r.text(), "<title>NORMAL-UI</title>");
    assert!(r.headers.get("x-ko-canary").is_none());
    let me = call(
        &without,
        Method::GET,
        "/v1/me",
        Some(&e.dev.1),
        None,
        std::slice::from_ref(&c),
    )
    .await;
    assert_eq!(
        (me.json()["dev_access"].clone(), me.json()["canary"].clone()),
        (json!(false), Value::Null)
    );
    // They cannot switch again either.
    let r = call(
        &without,
        Method::POST,
        "/v1/dev/canary",
        Some(&e.dev.1),
        Some(json!({ "canary_id": canary }).to_string().into_bytes()),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // With nobody on the list, nobody has a canary.
    let nobody = mount(&e.w, e.ui.path(), settings(&parts, "", true));
    let r = call(
        &nobody,
        Method::GET,
        "/",
        Some(&e.dev.1),
        None,
        std::slice::from_ref(&c),
    )
    .await;
    assert_eq!(r.text(), "<title>NORMAL-UI</title>");

    // Nothing was remembered: put on the list again, the same cookie works again.
    let again = mount(&e.w, e.ui.path(), settings(&parts, ACCESS, true));
    let r = call(
        &again,
        Method::GET,
        "/",
        Some(&e.dev.1),
        None,
        std::slice::from_ref(&c),
    )
    .await;
    assert_eq!(header_of(&r, "x-ko-canary"), canary);
}

#[tokio::test]
async fn another_dev_person_cannot_select_or_use_a_canary_that_is_not_theirs() {
    let e = env().await;
    let canary = "canarya1b2c3";
    e.with_canary(&e.dev.1, canary).await;
    // Their own request, with a canary of their own.
    let mine = "canaryzzzzzz";
    e.with_canary(&e.dev2.1, mine).await;
    // A bundle that exists on disk and belongs to no request.
    bundle(e.canaries.path(), "orphan123456");

    // Selecting someone else's, an orphan and one that does not exist: the same 404.
    let mut bodies = Vec::new();
    for id in [canary, "orphan123456", "doesnotexist1"] {
        let r = e
            .post("/v1/dev/canary", &e.dev2.1, json!({ "canary_id": id }))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}: {}", r.text());
        assert!(r.headers.get("set-cookie").is_none());
        bodies.push(r.body);
    }
    assert!(bodies.windows(2).all(|w| w[0] == w[1]));
    // Their own works.
    let r = e
        .post("/v1/dev/canary", &e.dev2.1, json!({ "canary_id": mine }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // A cookie they wrote by hand with someone else's id (or an orphan's) is ignored.
    for id in [canary, "orphan123456"] {
        let r = e.get_with("/", Some(&e.dev2.1), &[cookie(id)]).await;
        assert_eq!(r.text(), "<title>NORMAL-UI</title>", "{id}");
        assert!(r.headers.get("x-ko-canary").is_none());
        let me = call(
            &e.router,
            Method::GET,
            "/v1/me",
            Some(&e.dev2.1),
            None,
            &[cookie(id)],
        )
        .await;
        assert_eq!(me.json()["canary"], Value::Null);
    }
    // The owner still has theirs.
    let r = e.get_with("/", Some(&e.dev.1), &[cookie(canary)]).await;
    assert_eq!(header_of(&r, "x-ko-canary"), canary);
}

#[tokio::test]
async fn a_canary_must_exist_on_disk_as_a_real_bundle_with_an_index() {
    let e = env().await;
    // Owned, but the bundle is not on disk: a result cannot name it, and a record of it whose
    // files are gone is no bundle either.
    let id = e.file(&e.dev.1).await;
    let r = e.result(&id, &opened(&id, Some("notonyetdisk1"))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    e.owns_unchecked(&e.dev.1, "notonyetdisk1").await;
    let r = e
        .post(
            "/v1/dev/canary",
            &e.dev.1,
            json!({ "canary_id": "notonyetdisk1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // A directory without an index.html is not a bundle either.
    std::fs::create_dir_all(e.canaries.path().join("notonyetdisk1")).unwrap();
    let r = e
        .post(
            "/v1/dev/canary",
            &e.dev.1,
            json!({ "canary_id": "notonyetdisk1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // A plain file named like a bundle is not one.
    e.owns_unchecked(&e.dev.1, "filenotdir01").await;
    std::fs::write(e.canaries.path().join("filenotdir01"), "x").unwrap();
    let r = e
        .post(
            "/v1/dev/canary",
            &e.dev.1,
            json!({ "canary_id": "filenotdir01" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Once it is uploaded, it works.
    std::fs::write(
        e.canaries.path().join("notonyetdisk1").join("index.html"),
        "<title>UP</title>",
    )
    .unwrap();
    let r = e
        .post(
            "/v1/dev/canary",
            &e.dev.1,
            json!({ "canary_id": "notonyetdisk1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = e
        .get_with("/", Some(&e.dev.1), &[cookie("notonyetdisk1")])
        .await;
    assert_eq!(r.text(), "<title>UP</title>");
}

#[tokio::test]
async fn traversal_ids_are_refused_and_a_cookie_with_one_is_ignored() {
    let e = env().await;
    let canary = "canarya1b2c3";
    e.with_canary(&e.dev.1, canary).await;
    // Something next to the bundles that a traversal would reach.
    std::fs::write(e.canaries.path().join("secret.txt"), "TOP-SECRET").unwrap();
    bundle(e.canaries.path(), "otherbundle1");

    for id in [
        "..",
        "../",
        "../x",
        "..%2f..",
        "%2e%2e",
        "a/b",
        "canarya1b2c3/..",
        "canarya1b2c3/../otherbundle1",
        "./canarya1b2c3",
        "CANARYA1B2C3",
        "short",
        "has-dash-123",
        "has space 123",
        "canarya1b2c3\0",
        "canarya1b2c3\n",
        "",
        &"a".repeat(41),
        "/etc",
        "..\\x",
    ] {
        let r = e
            .post("/v1/dev/canary", &e.dev.1, json!({ "canary_id": id }))
            .await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{id:?}: {}",
            r.text()
        );
        assert!(r.headers.get("set-cookie").is_none());
        // As a hand-made cookie: the normal UI. (A header cannot carry NUL or newlines.)
        if axum::http::HeaderValue::from_str(&format!("ko_canary={id}")).is_ok() {
            let r = e
                .get_with(
                    "/",
                    Some(&e.dev.1),
                    &[("cookie", format!("ko_canary={id}"))],
                )
                .await;
            assert_eq!(r.text(), "<title>NORMAL-UI</title>", "{id:?}");
            assert!(r.headers.get("x-ko-canary").is_none());
        }
    }
    // Wrong shapes of body.
    for body in [
        json!({}),
        json!({ "canary_id": 5 }),
        json!({ "canary_id": canary, "extra": 1 }),
    ] {
        let r = e.post("/v1/dev/canary", &e.dev.1, body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    }

    // Traversal in the request path, with a real switch: the bundle's files only.
    let c = cookie(canary);
    for path in [
        "/../secret.txt",
        "/%2e%2e/secret.txt",
        "/assets/%2e%2e/%2e%2e/secret.txt",
        "/..%2fsecret.txt",
        "/..%5csecret.txt",
        "/%2e%2e/otherbundle1/index.html",
        "/../otherbundle1/index.html",
        "/assets/..%2f..%2fsecret.txt",
        "/%00",
        "/%zz",
    ] {
        let r = e
            .get_with(path, Some(&e.dev.1), std::slice::from_ref(&c))
            .await;
        let text = r.text();
        assert!(
            !text.contains("TOP-SECRET") && !text.contains("CANARY-otherbundle1"),
            "{path}: {text}"
        );
        assert!(
            r.status == StatusCode::NOT_FOUND || r.status == StatusCode::BAD_REQUEST,
            "{path}: {}",
            r.status
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_bundle_and_a_symlink_out_of_a_bundle_are_refused() {
    use std::os::unix::fs::symlink;

    let e = env().await;
    let outside = Dir::new("outside");
    std::fs::write(outside.path().join("secret.txt"), "TOP-SECRET").unwrap();
    std::fs::write(outside.path().join("index.html"), "<title>OUTSIDE</title>").unwrap();

    // A bundle id that is a symlink to a real directory elsewhere, and one to another bundle.
    let linked = "linkedbundle1";
    let linked_in = "linkedbundle2";
    let canary = "canarya1b2c3";
    bundle(e.canaries.path(), canary);
    symlink(outside.path(), e.canaries.path().join(linked)).unwrap();
    symlink(
        e.canaries.path().join(canary),
        e.canaries.path().join(linked_in),
    )
    .unwrap();
    for id in [linked, linked_in] {
        // A result cannot name it; a record of it is still refused when used.
        let req = e.file(&e.dev.1).await;
        let r = e.result(&req, &opened(&req, Some(id))).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
        e.owns_unchecked(&e.dev.1, id).await;
        let r = e
            .post("/v1/dev/canary", &e.dev.1, json!({ "canary_id": id }))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}: {}", r.text());
        // A cookie for it (its own request's id) still serves the normal UI.
        let r = e.get_with("/", Some(&e.dev.1), &[cookie(id)]).await;
        assert_eq!(r.text(), "<title>NORMAL-UI</title>", "{id}");
        assert!(!r.text().contains("OUTSIDE"));
    }

    // A real bundle with links inside it that go out of it (and one that stays inside).
    let id = e.file(&e.dev.1).await;
    assert_eq!(
        e.result(&id, &opened(&id, Some(canary))).await.status,
        StatusCode::OK
    );
    let dir = e.canaries.path().join(canary);
    symlink(outside.path().join("secret.txt"), dir.join("leak.txt")).unwrap();
    symlink(outside.path(), dir.join("linkdir")).unwrap();
    symlink(e.canaries.path().join("otherbundle1"), dir.join("tobundle")).unwrap();
    bundle(e.canaries.path(), "otherbundle1");
    symlink(dir.join("assets").join("app.js"), dir.join("inside.js")).unwrap();
    // A link standing in for the precompressed sibling.
    symlink(
        outside.path().join("secret.txt"),
        dir.join("assets").join("app.js.br"),
    )
    .unwrap();
    let r = e
        .post("/v1/dev/canary", &e.dev.1, json!({ "canary_id": canary }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let c = cookie(canary);
    for path in [
        "/leak.txt",
        "/linkdir/secret.txt",
        "/linkdir/index.html",
        "/tobundle/index.html",
    ] {
        let r = e
            .get_with(path, Some(&e.dev.1), std::slice::from_ref(&c))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}: {}", r.text());
        assert!(!r.text().contains("TOP-SECRET") && !r.text().contains("OUTSIDE"));
    }
    // The compressed sibling that points out is not read; the plain file is served.
    let r = e
        .get_with(
            "/assets/app.js",
            Some(&e.dev.1),
            &[c.clone(), ("accept-encoding", "br".to_owned())],
        )
        .await;
    assert_eq!(r.text(), format!("canary-js-{canary}"));
    assert!(r.headers.get("content-encoding").is_none());
    // A link that stays inside the bundle is fine.
    let r = e
        .get_with("/inside.js", Some(&e.dev.1), std::slice::from_ref(&c))
        .await;
    assert_eq!(r.text(), format!("canary-js-{canary}"));

    // A bundle whose index.html is a link out of it is not a bundle.
    let bad = "badindexbundl";
    e.owns_unchecked(&e.dev.1, bad).await;
    std::fs::create_dir_all(e.canaries.path().join(bad)).unwrap();
    symlink(
        outside.path().join("index.html"),
        e.canaries.path().join(bad).join("index.html"),
    )
    .unwrap();
    let r = e
        .post("/v1/dev/canary", &e.dev.1, json!({ "canary_id": bad }))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_ui_without_a_canary_directory_is_as_it_was() {
    // No canary directory configured: the routes are 404 and a cookie means nothing.
    let w = World::new();
    let ui = normal_ui();
    let requests = Arc::new(MemoryRequests::new());
    let clock = ManualClock::new(start_time());
    let dev = DevSettings::new(DevAccess::parse(ACCESS).unwrap())
        .with_requests(requests)
        .with_clock(Arc::new(clock));
    let router = mount(&w, ui.path(), dev);
    let f = w.tenant("acme").await;
    let (_, token) = person(&w, &f, "Dev", "dev@op.example", &["member"]).await;
    let r = call(
        &router,
        Method::POST,
        "/v1/dev/canary",
        Some(&token),
        Some(
            json!({ "canary_id": "canarya1b2c3" })
                .to_string()
                .into_bytes(),
        ),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = call(
        &router,
        Method::GET,
        "/",
        Some(&token),
        None,
        &[cookie("canarya1b2c3")],
    )
    .await;
    assert_eq!(r.text(), "<title>NORMAL-UI</title>");
    let me = call(&router, Method::GET, "/v1/me", Some(&token), None, &[]).await;
    assert_eq!(me.json()["canary"], Value::Null);
}
