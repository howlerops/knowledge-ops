#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

//! Shared set-up for the tests of specs 0220 to 0223 (`dev_runs`, `dev_store_pg`, `dev_shape`,
//! `dev_preview`, `dev_people`). It mounts its own router over a test world with the dev settings
//! a test asks for, adds people with example.com addresses, records what is dispatched, signs CI
//! callbacks and uploads the way `scripts/dev/callback.py` does (here with the `hmac` crate, not
//! the server's code), and reads the ledger. Nothing here edits `tests/common`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{DateTime, Duration, TimeZone, Utc};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use ko_api::{
    ApiExtras, ApiState, CallbackConfig, CanaryDir, ChangeDispatcher, ChangeRequests, DevAccess,
    DevFreeSpace, DevLimits, DevSettings, DispatchError, DispatchRequest, Identity, MemoryRequests,
    NoDispatcher, router_with_ui_and,
};
use ko_auth::{ManualClock, RecordingMailer, Secret};
use ko_kernel::{Person, PersonId};
use ko_models::MockChat;
use serde_json::{Value, json};
use sha2::Sha256;
use tower::ServiceExt;

use crate::common::{Fixture, Resp, World};

pub const SECRET: &str = "ci-callback-SECRET-0123456789-abcdefghijklmnop";
pub const REPO: &str = "acme/app";
pub const PUBLIC_URL: &str = "https://app.example.com";
pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

pub fn start_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 14, 9, 0, 0).unwrap()
}

// ---------------------------------------------------------------- dispatch

/// A dispatcher that records what it was given, and fails when told to.
#[derive(Default)]
pub struct Recorder {
    pub seen: Mutex<Vec<DispatchRequest>>,
    pub fail: Mutex<Option<DispatchError>>,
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

impl Recorder {
    pub fn seen(&self) -> Vec<DispatchRequest> {
        self.seen.lock().unwrap().clone()
    }
    pub fn fail_with(&self, e: Option<DispatchError>) {
        *self.fail.lock().unwrap() = e;
    }
}

// ---------------------------------------------------------------- scratch directories

/// A scratch directory that removes itself.
pub struct Dir(PathBuf);

impl Dir {
    pub fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ko-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(std::fs::canonicalize(&dir).unwrap())
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
    /// The names in the directory, sorted (hidden ones too).
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---------------------------------------------------------------- options

/// What a test's server has.
pub struct Opts {
    /// `KO_DEV_ACCESS`.
    pub access: String,
    /// `KO_DEV_OPERATORS`.
    pub operators: String,
    /// Dispatch to the recorder (true) or have no CI (false).
    pub dispatch: bool,
    pub callback: bool,
    /// A canary directory (and a UI directory beside it).
    pub canary: bool,
    pub limits: DevLimits,
    pub shaper: Option<Arc<MockChat>>,
    pub store: Option<Arc<dyn ChangeRequests>>,
    pub mailer: Option<Arc<RecordingMailer>>,
    pub free_space: Option<DevFreeSpace>,
}

impl Opts {
    pub fn new(access: &str) -> Self {
        Self {
            access: access.to_owned(),
            operators: String::new(),
            dispatch: true,
            callback: true,
            canary: false,
            limits: DevLimits::default(),
            shaper: None,
            store: None,
            mailer: None,
            free_space: None,
        }
    }
    pub fn operators(mut self, list: &str) -> Self {
        list.clone_into(&mut self.operators);
        self
    }
    pub fn no_ci(mut self) -> Self {
        self.dispatch = false;
        self
    }
    pub fn canary(mut self) -> Self {
        self.canary = true;
        self
    }
    pub fn limits(mut self, limits: DevLimits) -> Self {
        self.limits = limits;
        self
    }
    pub fn shaper(mut self, chat: Arc<MockChat>) -> Self {
        self.shaper = Some(chat);
        self
    }
    pub fn store(mut self, store: Arc<dyn ChangeRequests>) -> Self {
        self.store = Some(store);
        self
    }
    pub fn mailer(mut self, mailer: Arc<RecordingMailer>) -> Self {
        self.mailer = Some(mailer);
        self
    }
    pub fn free_space(mut self, probe: DevFreeSpace) -> Self {
        self.free_space = Some(probe);
        self
    }
}

// ---------------------------------------------------------------- the environment

pub struct Kit {
    pub w: World,
    pub router: Router,
    pub clock: ManualClock,
    pub rec: Arc<Recorder>,
    pub store: Arc<dyn ChangeRequests>,
    pub dev: DevSettings,
    pub ui: Dir,
    pub canaries: Option<Dir>,
}

impl Kit {
    pub fn start(opts: Opts) -> Self {
        Self::start_in(World::new(), ManualClock::new(start_time()), opts)
    }

    /// Over an existing world and clock (a restart keeps both).
    pub fn start_in(w: World, clock: ManualClock, opts: Opts) -> Self {
        let rec = Arc::new(Recorder::default());
        let store: Arc<dyn ChangeRequests> = opts
            .store
            .clone()
            .unwrap_or_else(|| Arc::new(MemoryRequests::new()));
        let mut dev = DevSettings::new(DevAccess::parse(&opts.access).unwrap())
            .with_operators(DevAccess::parse(&opts.operators).unwrap())
            .with_requests(store.clone())
            .with_clock(Arc::new(clock.clone()))
            .with_limits(opts.limits);
        dev = if opts.dispatch {
            dev.with_dispatcher(rec.clone())
        } else {
            dev.with_dispatcher(Arc::new(NoDispatcher))
        };
        if opts.callback {
            dev = dev.with_callback(CallbackConfig::new(Secret::new(SECRET), REPO).unwrap());
        }
        let canaries = opts.canary.then(|| Dir::new("canaries"));
        if let Some(c) = &canaries {
            dev = dev.with_canary_dir(CanaryDir::open(c.path()).unwrap());
        }
        if let Some(chat) = &opts.shaper {
            dev = dev.with_shaper(chat.clone());
        }
        if let Some(m) = &opts.mailer {
            dev = dev.with_mailer(m.clone(), PUBLIC_URL);
        }
        if let Some(p) = &opts.free_space {
            dev = dev.with_free_space(p.clone());
        }
        let ui = Dir::new("ui");
        std::fs::write(ui.path().join("index.html"), "<title>NORMAL-UI</title>").unwrap();
        let router = router_with_ui_and(
            ApiState {
                runtime: w.rt.clone(),
                auth: Arc::new(w.tokens.clone()),
                worker_inline: true,
            },
            ui.path(),
            ApiExtras {
                dev: dev.clone(),
                ..ApiExtras::default()
            },
        )
        .unwrap();
        Self {
            w,
            router,
            clock,
            rec,
            store,
            dev,
            ui,
            canaries,
        }
    }

    pub fn now(&self) -> DateTime<Utc> {
        use ko_auth::Clock;
        self.clock.now()
    }

    pub fn advance(&self, by: Duration) {
        self.clock.advance(by);
    }

    /// A member of `f`'s workspace with an address; returns their id and token.
    pub async fn person(&self, f: &Fixture, name: &str, email: &str) -> (PersonId, String) {
        let rt = self.w.rt.tenant(f.tenant).await.unwrap();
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
            .add_person(&admin_ctx, p, &["member"], &[])
            .await
            .unwrap();
        let token = format!("{}-{}", name.to_lowercase(), f.slug);
        self.w.tokens.insert(
            &token,
            Identity {
                tenant: f.tenant,
                person: id,
            },
        );
        (id, token)
    }

    // ------------------------------------------------------------ calls

    pub async fn call(
        &self,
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
        let mut typed = false;
        for (k, v) in extra {
            typed |= k.eq_ignore_ascii_case("content-type");
            req = req.header(*k, v);
        }
        let req = match body {
            Some(b) => {
                if !typed {
                    req = req.header(header::CONTENT_TYPE, "application/json");
                }
                req.body(Body::from(b)).unwrap()
            }
            None => req.body(Body::empty()).unwrap(),
        };
        let response = self.router.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        Resp {
            status,
            headers,
            body: bytes.to_vec(),
        }
    }

    pub async fn get(&self, uri: &str, token: &str) -> Resp {
        self.call(Method::GET, uri, Some(token), None, &[]).await
    }
    pub async fn post(&self, uri: &str, token: &str, body: Value) -> Resp {
        self.call(
            Method::POST,
            uri,
            Some(token),
            Some(body.to_string().into_bytes()),
            &[],
        )
        .await
    }
    pub async fn patch(&self, uri: &str, token: &str, body: Value) -> Resp {
        self.call(
            Method::PATCH,
            uri,
            Some(token),
            Some(body.to_string().into_bytes()),
            &[],
        )
        .await
    }
    pub async fn delete(&self, uri: &str, token: &str) -> Resp {
        self.call(Method::DELETE, uri, Some(token), None, &[]).await
    }

    // ------------------------------------------------------------ the request routes

    /// Files a request (R1); asserts 201 and returns the answer.
    pub async fn file_with(&self, token: &str, body: Value) -> Resp {
        let r = self.post("/v1/dev/requests", token, body).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        r
    }

    /// Files "t"/"d" and returns the id.
    pub async fn file(&self, token: &str) -> String {
        let r = self
            .file_with(
                token,
                json!({ "title": "Rename a button", "description": "Say Add files." }),
            )
            .await;
        r.json()["id"].as_str().unwrap().to_owned()
    }

    /// Approves the plan as it is (R7).
    pub async fn approve(&self, token: &str, id: &str) -> Resp {
        self.post(&format!("/v1/dev/requests/{id}/approve"), token, json!({}))
            .await
    }

    /// Files and approves; returns the id and the approval's answer.
    pub async fn file_approved(&self, token: &str) -> (String, Resp) {
        let id = self.file(token).await;
        let r = self.approve(token, &id).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        (id, r)
    }

    /// The request as its owner (or an engineer) sees it (R3).
    pub async fn request(&self, token: &str, id: &str) -> Value {
        let r = self.get(&format!("/v1/dev/requests/{id}"), token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()
    }

    pub async fn status(&self, token: &str, id: &str) -> String {
        self.request(token, id).await["status"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Waits until the request's check is no longer thinking (the model runs in a task).
    pub async fn settled(&self, token: &str, id: &str) -> Value {
        for _ in 0..400 {
            let v = self.request(token, id).await;
            if v["shape"]["state"] != json!("thinking") {
                return v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("the check of {id} kept thinking");
    }

    // ------------------------------------------------------------ CI

    /// Sends a signed result (R21) at the clock's time.
    pub async fn result(&self, id: &str, body: &Value) -> Resp {
        let bytes = body.to_string().into_bytes();
        let sig = sign(SECRET, self.now().timestamp(), &bytes);
        self.call(
            Method::POST,
            &format!("/v1/dev/requests/{id}/result"),
            None,
            Some(bytes),
            &[("x-ko-signature", sig)],
        )
        .await
    }

    /// A signed upload (R22, R23) of `body` to `path`.
    pub async fn upload(&self, path: &str, body: Vec<u8>) -> Resp {
        let sig = sign_upload(SECRET, self.now().timestamp(), path, &body);
        self.call(
            Method::PUT,
            path,
            None,
            Some(body),
            &[
                ("x-ko-signature", sig),
                ("content-type", "application/octet-stream".to_owned()),
            ],
        )
        .await
    }

    /// Uploads `zip` as the bundle of `id` under its content address; returns the id it got.
    pub async fn upload_bundle(&self, id: &str, zip: Vec<u8>) -> (String, Resp) {
        let canary = canary_id_of(&zip);
        let r = self
            .upload(&format!("/v1/dev/requests/{id}/canary/{canary}"), zip)
            .await;
        (canary, r)
    }

    /// Adds a person to the in-app list as `operator` (R17); returns the entry.
    pub async fn grant(
        &self,
        operator: &str,
        slug: &str,
        email: &str,
        role: &str,
        monthly_runs: Option<u32>,
    ) -> Value {
        let r = self
            .post(
                "/v1/dev/access",
                operator,
                json!({ "tenant_slug": slug, "email": email, "role": role,
                        "monthly_runs": monthly_runs }),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        r.json()
    }

    /// The ledger entries of this feature, oldest first: (event without `audit: `, actor).
    pub async fn ledger(&self, f: &Fixture) -> Vec<(String, Value)> {
        let r = self.get("/v1/audit?limit=1000", &f.admin_token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let mut out: Vec<(String, Value)> = r
            .text()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter_map(|v| {
                let m = v["message"].as_str()?.strip_prefix("audit: dev_")?;
                Some((format!("dev_{m}"), v["actor"].clone()))
            })
            .collect();
        out.reverse();
        out
    }

    pub async fn ledger_kinds(&self, f: &Fixture) -> Vec<String> {
        self.ledger(f).await.into_iter().map(|(k, _)| k).collect()
    }
}

// ---------------------------------------------------------------- results and signing

/// `t=<t>,v1=<hex>` over `"<t>." + body` (0100, C10).
pub fn sign(secret: &str, t: i64, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(t.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    format!("t={t},v1={}", hex(&mac.finalize().into_bytes()))
}

/// The upload form: `"<t>.PUT <path>." + body` (C10).
pub fn sign_upload(secret: &str, t: i64, path: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("{t}.PUT {path}.").as_bytes());
    mac.update(body);
    format!("t={t},v1={}", hex(&mac.finalize().into_bytes()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The first 32 hex characters of the SHA-256 of the bundle.
pub fn canary_id_of(zip: &[u8]) -> String {
    use sha2::Digest;
    hex(&Sha256::digest(zip))[..32].to_owned()
}

/// `result.json` for a started run.
pub fn started(id: &str, iteration: u32) -> Value {
    json!({
        "request_id": id,
        "outcome": "started",
        "iteration": iteration,
        "branch": null,
        "pull_request_url": null,
        "check": null,
        "reason": null,
        "canary_id": null,
        "run_url": format!("https://github.com/{REPO}/actions/runs/{}", 1000 + iteration),
        "ci": null,
    })
}

/// `result.json` for an opened pull request.
pub fn opened(id: &str, iteration: u32, canary: Option<&str>) -> Value {
    json!({
        "request_id": id,
        "outcome": "opened",
        "iteration": iteration,
        "branch": format!("dev/{id}"),
        "pull_request_url": format!("https://github.com/{REPO}/pull/17"),
        "check": "passed",
        "reason": null,
        "canary_id": canary,
        "run_url": format!("https://github.com/{REPO}/actions/runs/{}", 1000 + iteration),
        "ci": "will_run",
    })
}

/// `result.json` for a run that stopped with `reason`.
pub fn failed(id: &str, iteration: u32, reason: &str) -> Value {
    json!({
        "request_id": id,
        "outcome": "failed",
        "iteration": iteration,
        "branch": null,
        "pull_request_url": null,
        "check": "not_run",
        "reason": reason,
        "canary_id": null,
        "run_url": null,
        "ci": null,
    })
}

/// `result.json` for the hand-off and the end of a pull request.
pub fn outcome(id: &str, outcome: &str, reason: Option<&str>) -> Value {
    json!({
        "request_id": id,
        "outcome": outcome,
        "branch": format!("dev/{id}"),
        "pull_request_url": format!("https://github.com/{REPO}/pull/17"),
        "check": null,
        "reason": reason,
        "canary_id": null,
    })
}

// ---------------------------------------------------------------- bundles

/// A zip with these (name, bytes) entries.
pub fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, bytes) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(bytes).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// A small, good UI bundle; `tag` makes its bytes (and so its id) differ.
pub fn good_bundle(tag: &str) -> Vec<u8> {
    zip_of(&[
        (
            "index.html",
            format!("<title>CANARY-{tag}</title>").as_bytes(),
        ),
        ("assets/app.js", format!("canary-js-{tag}").as_bytes()),
    ])
}

/// A PNG of `len` bytes.
pub fn png(len: usize) -> Vec<u8> {
    let mut b = PNG.to_vec();
    b.resize(len.max(PNG.len()), 7);
    b
}

/// A mock model that answers each round from a queue (pushed by the test).
pub fn mock_chat() -> Arc<MockChat> {
    Arc::new(MockChat::new())
}

/// A plan as the model writes it.
pub fn model_plan(confidence: &str, outside_ui: bool) -> Value {
    json!({
        "summary": "Rename the upload button",
        "will_change": ["The button on the vault page says Add files"],
        "will_not_change": ["Nothing else on the page"],
        "screens": ["Vault"],
        "outside_ui": outside_ui,
        "confidence": confidence,
        "confidence_why": "The request names the button and the page.",
    })
}

// ---------------------------------------------------------------- Postgres

/// A schema of its own in the test database, dropped by [`PgSchema::drop_all`]. `None` (saying
/// so) when `KO_TEST_DATABASE_URL` is unset: the test is skipped.
pub struct PgSchema {
    url: String,
    schema: String,
    admin: sqlx::PgPool,
    pub pool: ko_control_pg::PgPool,
}

impl PgSchema {
    pub async fn new(test: &str) -> Option<Self> {
        let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
            eprintln!("SKIPPED {test}: KO_TEST_DATABASE_URL is not set");
            return None;
        };
        let schema = format!("ko_dev_{}", uuid::Uuid::new_v4().simple());
        let admin = sqlx::PgPool::connect(&base).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let mut url = url::Url::parse(&base).unwrap();
        url.query_pairs_mut()
            .append_pair("options", &format!("-c search_path={schema}"));
        let url = url.to_string();
        let pool = ko_control_pg::connect(&url).await.unwrap();
        ko_control_pg::migrate(&pool).await.unwrap();
        Some(Self {
            url,
            schema,
            admin,
            pool,
        })
    }

    /// A fresh pool on the same schema, as another process or a restarted server has.
    pub async fn reconnect(&self) -> ko_control_pg::PgPool {
        ko_control_pg::connect(&self.url).await.unwrap()
    }

    /// The change request store over a fresh pool.
    pub async fn store(&self) -> Arc<dyn ChangeRequests> {
        Arc::new(ko_api::PgChangeRequests::new(
            ko_control_pg::PgDevRequests::new(self.reconnect().await),
        ))
    }

    pub async fn drop_all(self) {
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

impl Kit {
    /// The same world and clock with a new server (new settings, a store of `opts`): a restart.
    pub fn restart(self, opts: Opts) -> Self {
        let Kit { w, clock, .. } = self;
        Self::start_in(w, clock, opts)
    }
}
