//! Spec 0121: `ko-server` on the Postgres store (`KO_STORE=postgres`).
//!
//! Needs `KO_TEST_DATABASE_URL` for everything that touches a database (skipped, saying so,
//! without it). Each test makes its own schemas in that database and drops them. The tests that
//! start the real binary bind loopback ports above 21000 and kill only the processes they
//! started. The in-process tests include `src/main.rs` as a module, so they run the server's own
//! store selection, scrub wrapper and bootstrap, not copies of them.
//!
//! Without a database this file still checks the variables (what `KO_STORE` accepts, what a start
//! without a database URL says).
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[allow(dead_code, unreachable_pub)]
#[path = "../src/main.rs"]
mod server_main;

mod common;

use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use chrono::Utc;
use common::*;
use ko_api::{DevBootstrap, Identity, PgJobQueue};
use ko_control::TenantRegistry;
use ko_control_pg::{PgQueue, PgRegistry};
use ko_kernel::{Person, TenantCtx, TenantId};
use ko_models::{ChatRequest, Purpose};
use ko_store::Store;
use ko_store_pg::PgStore;
use serde_json::{Value, json};
use server_main::{ScrubbingStore, StoreKind, backend_from, dev_bootstrap_shared};
use sqlx::{Connection, PgConnection, PgPool};

const EMAIL: &str = "admin@dev.example";
const SLUG: &str = "dev";
const TOKEN: &str = "pg-store-token";
const POLL: Duration = Duration::from_millis(5);

fn lookup(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let vars: Vec<(String, String)> = vars
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    move |name| {
        vars.iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .filter(|v| !v.trim().is_empty())
    }
}

// ------------------------------------------------------------------ the variables, no database

#[test]
fn ko_store_accepts_memory_and_postgres_and_nothing_else() {
    let kind = |v: &[(&str, &str)]| server_main::store_kind_from(&lookup(v));
    assert_eq!(kind(&[]).unwrap(), StoreKind::Memory, "unset is memory");
    assert_eq!(kind(&[("KO_STORE", "  ")]).unwrap(), StoreKind::Memory);
    assert_eq!(kind(&[("KO_STORE", "memory")]).unwrap(), StoreKind::Memory);
    assert_eq!(
        kind(&[("KO_STORE", "postgres")]).unwrap(),
        StoreKind::Postgres
    );
    for bad in ["Postgres", "pg", "bucket", "omnigraph", "memory,postgres"] {
        let e = kind(&[("KO_STORE", bad)]).unwrap_err();
        assert!(e.contains("`memory`") && e.contains("`postgres`"), "{e}");
    }
}

#[test]
fn the_database_comes_from_the_store_url_else_the_shared_one_and_a_control_plane_is_required() {
    let url = |v: &[(&str, &str)]| server_main::store_url_from(&lookup(v));
    let secret = "postgres://u:hunter2-secret@db.invalid/k";
    // Neither: an error that names both variables.
    let e = url(&[]).unwrap_err();
    assert!(
        e.contains("KO_STORE_DATABASE_URL") && e.contains("KO_DATABASE_URL"),
        "{e}"
    );
    // Only the store's: the control plane must be on Postgres too.
    let e = url(&[("KO_STORE_DATABASE_URL", secret)]).unwrap_err();
    assert!(e.contains("KO_DATABASE_URL"), "{e}");
    assert!(!e.contains("hunter2"), "{e}");
    // The shared one serves both.
    let (u, name) = url(&[("KO_DATABASE_URL", secret)]).unwrap();
    assert_eq!((u.as_str(), name), (secret, "KO_DATABASE_URL"));
    // The store's own wins for the store.
    let (u, name) = url(&[
        ("KO_DATABASE_URL", "postgres://control.invalid/c"),
        ("KO_STORE_DATABASE_URL", secret),
    ])
    .unwrap();
    assert_eq!((u.as_str(), name), (secret, "KO_STORE_DATABASE_URL"));
}

// ------------------------------------------------------------------------- the real binary

struct Server {
    child: Child,
    port: u16,
    log: Arc<Mutex<Vec<String>>>,
    /// The threads that copy the pipes into `log`; they end when the process closes its output.
    readers: Vec<std::thread::JoinHandle<()>>,
}

impl Server {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    fn log_lines(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn collect(
    log: &Arc<Mutex<Vec<String>>>,
    pipe: impl std::io::Read + Send + 'static,
) -> std::thread::JoinHandle<()> {
    use std::io::BufRead;
    let log = log.clone();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(pipe).lines().map_while(Result::ok) {
            log.lock().unwrap().push(line);
        }
    })
}

/// A free loopback port in 21000..22000. Tests of this file run side by side, so each call takes
/// the next port of a shared counter (checked free) instead of the first free one.
fn free_port(not: &[u16]) -> u16 {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    let start = (std::process::id() % 900) as u16;
    for _ in 0..900u16 {
        let step = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let port = 21_001 + (start + step) % 900;
        if not.contains(&port) {
            continue;
        }
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port in 21000..22000");
}

/// What a started server needs; `None` fields are left unset.
#[derive(Clone, Default)]
struct Env {
    store: Option<String>,
    store_url: Option<String>,
    control_url: Option<String>,
    vault_dir: Option<String>,
    provider: Option<String>,
    extra: Vec<(String, String)>,
}

fn spawn_server(env: &Env, port: u16) -> Server {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ko-server"));
    cmd.env_clear()
        .env("RUST_LOG", "info")
        .env("NO_COLOR", "1")
        .env("KO_BIND", format!("127.0.0.1:{port}"))
        .env("KO_DEV_TENANT", SLUG)
        .env("KO_DEV_ADMIN_EMAIL", EMAIL)
        .env("KO_DEV_TOKEN", TOKEN)
        // One dev person sends up to 8 asks at once to each process (spec 0229's per-person cap
        // is 3 by default).
        .env("KO_MAX_RUNS_PER_PERSON", "20")
        .env("KO_PROVIDER", "openai")
        .env("KO_MODEL", "fake")
        .env(
            "KO_OPENAI_BASE_URL",
            env.provider.as_deref().unwrap_or("http://127.0.0.1:9"),
        )
        // The vault: a directory and a fixed key (32 bytes of 0x07).
        .env(
            "KO_MASTER_KEY",
            "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(v) = &env.store {
        cmd.env("KO_STORE", v);
    }
    if let Some(v) = &env.store_url {
        cmd.env("KO_STORE_DATABASE_URL", v);
    }
    if let Some(v) = &env.control_url {
        cmd.env("KO_DATABASE_URL", v);
    }
    match &env.vault_dir {
        Some(dir) => {
            cmd.env("KO_VAULT_DIR", dir);
        }
        None => {
            cmd.env_remove("KO_MASTER_KEY");
        }
    }
    for (k, v) in &env.extra {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let readers = vec![
        collect(&log, child.stdout.take().unwrap()),
        collect(&log, child.stderr.take().unwrap()),
    ];
    Server {
        child,
        port,
        log,
        readers,
    }
}

async fn wait_until_serving(http: &reqwest::Client, server: &mut Server) {
    for _ in 0..600 {
        if let Ok(Some(status)) = server.child.try_wait() {
            panic!(
                "ko-server exited early ({status}):\n{}",
                server.log_lines().join("\n")
            );
        }
        if let Ok(r) = http.get(format!("{}/healthz", server.url())).send().await
            && r.status() == StatusCode::OK
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!(
        "ko-server did not start:\n{}",
        server.log_lines().join("\n")
    );
}

/// Starts the server and waits for it to exit (a start that must fail); returns its stderr.
fn start_expecting_failure(env: &Env) -> (std::process::ExitStatus, String) {
    let mut server = spawn_server(env, free_port(&[]));
    let status = server.child.wait().unwrap();
    // Every line the process wrote is in the log once both readers have seen the end of their
    // pipe (the process is gone, so they do): read it only then.
    for reader in std::mem::take(&mut server.readers) {
        reader.join().unwrap();
    }
    (status, server.log_lines().join("\n"))
}

#[test]
fn a_bad_ko_store_stops_the_start_and_names_the_values() {
    let (status, log) = start_expecting_failure(&Env {
        store: Some("bucket".to_owned()),
        ..Env::default()
    });
    assert!(!status.success());
    assert!(
        log.contains("KO_STORE must be `memory` or `postgres`"),
        "{log}"
    );
}

#[test]
fn postgres_without_a_database_url_stops_the_start() {
    let (status, log) = start_expecting_failure(&Env {
        store: Some("postgres".to_owned()),
        ..Env::default()
    });
    assert!(!status.success());
    assert!(
        log.contains("KO_STORE_DATABASE_URL") && log.contains("KO_DATABASE_URL"),
        "{log}"
    );
}

#[test]
fn idle_exit_is_still_refused_for_the_memory_store() {
    for store in [None, Some("memory".to_owned())] {
        let (status, log) = start_expecting_failure(&Env {
            store,
            extra: vec![("KO_EXIT_WHEN_IDLE_SECONDS".to_owned(), "60".to_owned())],
            ..Env::default()
        });
        assert!(!status.success());
        assert!(log.contains("KO_EXIT_WHEN_IDLE_SECONDS is set"), "{log}");
    }
}

// ------------------------------------------------------------------------------- databases

/// Two private schemas of the test database: one for the graphs, one for the control plane (the
/// split `KO_STORE_DATABASE_URL` allows), dropped by `drop_db`.
struct Db {
    admin: PgPool,
    base: String,
    store_schema: String,
    control_schema: String,
    store_url: String,
    control_url: String,
}

fn schema_url(base: &str, schema: &str) -> String {
    let mut url = url::Url::parse(base).unwrap();
    url.query_pairs_mut()
        .append_pair("options", &format!("-c search_path={schema}"));
    url.to_string()
}

async fn make_db(test: &str) -> Option<Db> {
    let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!("SKIPPED {test}: KO_TEST_DATABASE_URL is not set");
        return None;
    };
    let admin = PgPool::connect(&base).await.unwrap();
    let id = uuid::Uuid::new_v4().simple().to_string();
    let (store_schema, control_schema) = (format!("ko_s121_g{id}"), format!("ko_s121_c{id}"));
    for s in [&store_schema, &control_schema] {
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {s}")))
            .execute(&admin)
            .await
            .unwrap();
    }
    Some(Db {
        store_url: schema_url(&base, &store_schema),
        control_url: schema_url(&base, &control_schema),
        admin,
        base,
        store_schema,
        control_schema,
    })
}

async fn drop_db(db: Db) {
    for s in [&db.store_schema, &db.control_schema] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {s} CASCADE")))
            .execute(&db.admin)
            .await
            .unwrap();
    }
}

/// Runs `body` and drops the schemas afterwards, also when it panics.
async fn with_db<F, Fut>(test: &str, body: F)
where
    F: FnOnce(Arc<Db>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let Some(db) = make_db(test).await else {
        return;
    };
    let db = Arc::new(db);
    let outcome = tokio::spawn(body(db.clone())).await;
    drop_db(Arc::try_unwrap(db).ok().expect("body kept the database")).await;
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

fn vars(db: &Db) -> Vec<(&'static str, String)> {
    vec![
        ("KO_STORE", "postgres".to_owned()),
        ("KO_STORE_DATABASE_URL", db.store_url.clone()),
        ("KO_DATABASE_URL", db.control_url.clone()),
    ]
}

// --------------------------------------------------------------- the model of the writers

fn fact(token: &str) -> String {
    format!("Acme fact {token} holds")
}

/// A router that takes every "Acme fact ..." message as a statement to note, and an extractor
/// that makes one claim per source, named after the `zqf` token in the source's own text.
fn model(req: &ChatRequest) -> Option<Result<Value, String>> {
    let text: String = req
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n");
    match req.purpose {
        Purpose::Router => {
            let message = text
                .lines()
                .find_map(|l| l.strip_prefix("Question: "))
                .unwrap_or_default()
                .to_owned();
            Some(Ok(json!({
                "ack": "Got it.", "plan": "answer", "clarifying_question": null,
                "search_terms": [], "types": [],
                "standalone_question": "", "intent": "statement", "noted": message
            })))
        }
        Purpose::Extraction => {
            let mut claims = Vec::new();
            let mut parts = text.split("<<<source\n");
            let mut before = parts.next().unwrap_or_default();
            for part in parts {
                let n: usize = before
                    .rsplit_once('[')
                    .and_then(|(_, rest)| rest.split_once(']'))
                    .and_then(|(n, _)| n.parse().ok())
                    .unwrap_or(1);
                let (body, rest) = part.split_once("\nsource>>>").unwrap_or((part, ""));
                let word = body
                    .split_whitespace()
                    .find(|w| w.starts_with("zqf"))
                    .unwrap_or("zqf0000z");
                claims.push(json!({
                    "subject": "acme", "predicate": format!("fact_{word}"), "object_ref": null,
                    "object_value": word, "statement": body.trim(), "kind": "fact", "source": n
                }));
                before = rest;
            }
            Some(Ok(json!({
                "entities": [{ "ref": "acme", "type": "Company", "name": "Acme", "props": {} }],
                "claims": claims, "questions": []
            })))
        }
        _ => None,
    }
}

// ------------------------------------------------------------- an in-process "server start"

/// What one server start has: a world (runtime, router, scripted model) over the Postgres store,
/// registry and queue of `db`, started the way `main` starts (`backend_from`, then
/// `dev_bootstrap_shared`). `vault` stands for the vault directory, which outlives a start.
async fn start(
    db: &Db,
    vault: &Arc<ko_vault::Vault>,
    manual_worker: bool,
) -> (World, ko_control::Tenant) {
    let get = {
        let v = vars(db);
        move |name: &str| v.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone())
    };
    let backend = backend_from(&get, StoreKind::Postgres).await.unwrap();
    assert!(backend.persistent);
    let pool = ko_control_pg::connect(&db.control_url).await.unwrap();
    ko_control_pg::migrate(&pool).await.unwrap();
    let w = World::with_options(WorldOptions {
        store: Some(backend.store),
        registry: Some(Arc::new(PgRegistry::new(pool.clone()))),
        queue: Some(Arc::new(PgJobQueue::new(Arc::new(PgQueue::new(pool))))),
        vault_given: Some(vault.clone()),
        manual_worker,
        ..WorldOptions::default()
    });
    *w.hook.lock().unwrap() = Some(Box::new(model));
    let tenant = bootstrap(&w).await;
    (w, tenant)
}

async fn bootstrap(w: &World) -> ko_control::Tenant {
    let cfg = DevBootstrap {
        tenant_slug: SLUG.to_owned(),
        admin_email: EMAIL.to_owned(),
        token: "unused".to_owned(),
    };
    dev_bootstrap_shared(&w.rt, &cfg, ts(), POLL, 400)
        .await
        .unwrap();
    let tenant = w.rt.registry().by_slug(SLUG).await.unwrap().unwrap();
    let rt = w.rt.tenant(tenant.id).await.unwrap();
    let people = people(w, tenant.id).await;
    let admin = people
        .iter()
        .find(|p| p.email.as_deref() == Some(EMAIL))
        .unwrap();
    w.tokens.insert(
        TOKEN,
        Identity {
            tenant: tenant.id,
            person: admin.id,
        },
    );
    drop(rt);
    tenant
}

async fn people(w: &World, tenant: TenantId) -> Vec<Person> {
    let rt = w.rt.tenant(tenant).await.unwrap();
    let view = rt
        .graph
        .view(&rt.system_ctx(), &ko_store::Ref::main())
        .await
        .unwrap();
    view.records::<Person>()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.into_inner().value)
        .collect()
}

fn fixture(w_tenant: &ko_control::Tenant, admin: &Person) -> Fixture {
    Fixture {
        tenant: w_tenant.id,
        slug: SLUG.to_owned(),
        admin: admin.id,
        admin_token: TOKEN.to_owned(),
    }
}

async fn claims_with(w: &World, token: &str) -> usize {
    let r = w
        .get(&format!("/v1/search?q={token}&limit=50"), TOKEN)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["type"] == "Claim" && n.to_string().contains(token))
        .count()
}

fn upload_body(text: &str) -> (String, Vec<u8>) {
    const BOUNDARY: &str = "----ko-pg-store";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\ncompany\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"terms.md\"\r\nContent-Type: text/markdown\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(text.as_bytes());
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

// ----------------------------------------------------------------------- start, stop, start

#[tokio::test]
async fn a_restart_keeps_everything_duplicates_nothing_and_runs_the_job_queued_before() {
    with_db("restart", |db| async move {
        let vault = Arc::new(ko_vault::Vault::in_memory());

        // ---- first start: a chat save and an interview, both finished inline
        let (w1, tenant) = start(&db, &vault, false).await;
        let admin = people(&w1, tenant.id).await.remove(0);
        w1.set_company_ontology(&fixture(&tenant, &admin)).await;

        let r = w1.post("/v1/threads", TOKEN, json!({})).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        let thread = r.json()["id"].as_str().unwrap().to_owned();
        let r = w1
            .post(
                &format!("/v1/threads/{thread}/ask"),
                TOKEN,
                json!({ "message": fact("zqf0001z") }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let events = parse_sse(&r.text());
        let capture = events
            .iter()
            .find(|(e, _)| e == "capture")
            .unwrap_or_else(|| panic!("no capture offered: {:?}", names(&events)))
            .1["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let r = w1
            .post(&format!("/v1/captures/{capture}/save"), TOKEN, json!({}))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let interview = w1
            .interview(TOKEN, "Acme", &[(&fact("zqf0002z"), false)])
            .await;
        assert_eq!(claims_with(&w1, "zqf0001z").await, 1);
        assert_eq!(claims_with(&w1, "zqf0002z").await, 1);
        drop(w1);

        // ---- a second process takes an upload and stops before anyone runs its job
        let (w1b, _) = start(&db, &vault, true).await;
        let (content_type, body) = upload_body("Payment terms zqf0003z are net 45 days.\n");
        let r = w1b
            .post_bytes("/v1/files", TOKEN, &content_type, body)
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        let file = r.json()["id"].as_str().unwrap().to_owned();
        let queued = w1b.rt.queue().unfinished().await;
        assert!(!queued.is_empty(), "the upload's job is waiting");
        assert_eq!(claims_with(&w1b, "zqf0003z").await, 0, "not ingested yet");
        drop(w1b);

        // ---- the restart: the same database, a new process
        let (w2, tenant2) = start(&db, &vault, false).await;
        assert_eq!(tenant2.id, tenant.id, "the same tenant");
        assert_eq!(
            w2.rt.registry().list().await.unwrap().len(),
            1,
            "no second tenant"
        );
        let after = people(&w2, tenant.id).await;
        assert_eq!(after.len(), 1, "no second admin");
        assert_eq!(after[0].id, admin.id, "the same admin");
        // What the start's drain does: the job queued before the stop runs now.
        assert_eq!(
            w2.rt.queue().unfinished().await.len(),
            queued.len(),
            "the queue survived"
        );
        ko_worker::Worker::new(w2.rt.clone())
            .run_until_idle(Utc::now())
            .await;
        assert!(w2.rt.queue().unfinished().await.is_empty());
        assert!(
            w2.rt.queue().dead().await.is_empty(),
            "nothing dead-lettered"
        );

        // Everything is readable, once.
        for token in ["zqf0001z", "zqf0002z", "zqf0003z"] {
            assert_eq!(claims_with(&w2, token).await, 1, "{token}: once");
        }
        let r = w2.get(&format!("/v1/files/{file}/text"), TOKEN).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        assert!(r.text().contains("zqf0003z"), "the sealed file reads back");
        let r = w2.get(&format!("/v1/interviews/{interview}"), TOKEN).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let r = w2.get(&format!("/v1/threads/{thread}"), TOKEN).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        assert!(r.text().contains("zqf0001z"));
        // A third start changes nothing either.
        drop(w2);
        let (w3, _) = start(&db, &vault, false).await;
        assert_eq!(w3.rt.registry().list().await.unwrap().len(), 1);
        assert_eq!(people(&w3, tenant.id).await.len(), 1);
        assert_eq!(claims_with(&w3, "zqf0002z").await, 1);
    })
    .await;
}

#[tokio::test]
async fn two_processes_starting_together_make_one_tenant_and_one_admin() {
    with_db("starting_together", |db| async move {
        let vault = Arc::new(ko_vault::Vault::in_memory());
        // Both are made first, then both bootstrap at once, as two replicas starting together do.
        let make = |db: Arc<Db>, vault: Arc<ko_vault::Vault>| async move {
            let get = {
                let v = vars(&db);
                move |name: &str| v.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone())
            };
            let backend = backend_from(&get, StoreKind::Postgres).await.unwrap();
            let pool = ko_control_pg::connect(&db.control_url).await.unwrap();
            ko_control_pg::migrate(&pool).await.unwrap();
            World::with_options(WorldOptions {
                store: Some(backend.store),
                registry: Some(Arc::new(PgRegistry::new(pool.clone()))),
                queue: Some(Arc::new(PgJobQueue::new(Arc::new(PgQueue::new(pool))))),
                vault_given: Some(vault),
                ..WorldOptions::default()
            })
        };
        let (a, b) = tokio::join!(make(db.clone(), vault.clone()), make(db.clone(), vault));
        let (ta, tb) = tokio::join!(bootstrap(&a), bootstrap(&b));
        assert_eq!(ta.id, tb.id, "one tenant");
        assert_eq!(a.rt.registry().list().await.unwrap().len(), 1);
        let (pa, pb) = (people(&a, ta.id).await, people(&b, ta.id).await);
        assert_eq!(pa.len(), 1, "one admin");
        assert_eq!(pa[0].id, pb[0].id);
    })
    .await;
}

// ------------------------------------------------------------------------------- erasure

const MEMO: &str = "Memo: Acme pays net 30 ZQX-PG-MEMO-4.";
const MEMO_CLAIM: &str = "Acme pays net 30 ZQX-PG-STATEMENT-5.";

async fn run_queue(w: &World) {
    ko_worker::Worker::new(w.rt.clone())
        .run_until_idle(Utc::now())
        .await;
}

async fn rows_with(pool: &PgPool, needle: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM node_text WHERE props::text LIKE '%' || $1 || '%' OR EXISTS (SELECT 1 FROM unnest(tokens) t WHERE t LIKE '%' || $1 || '%')",
    )
    .bind(needle)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn an_erasure_stays_pending_while_a_snapshot_holds_the_text_and_finishes_after() {
    with_db("erasure", |db| async move {
        // The server's own wrapper, over the store's own schema, without waiting between scrubs.
        let pool = ko_store_pg::PgStore::connect(&db.store_url).await.unwrap();
        pool.migrate().await.unwrap();
        let inspect = pool.clone();
        let store: Arc<dyn Store> =
            Arc::new(ScrubbingStore::new(pool.with_group_commit(true)).without_waits());
        let sql = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&db.store_url)
            .await
            .unwrap();
        let w = World::with_options(WorldOptions {
            vault: true,
            manual_worker: true,
            store: Some(store),
            ..WorldOptions::default()
        });
        let f = w.tenant("acme").await;
        let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
        w.tenant_claim(&f, bea, MEMO, claim("payment_terms", "net30", MEMO_CLAIM))
            .await;
        run_queue(&w).await;
        let source = w
            .sources(&f)
            .await
            .into_iter()
            .find(|(_, a)| *a == Some(bea))
            .unwrap()
            .0;
        assert!(w.history_contains(&f, "ZQX-PG-STATEMENT").await);
        let ctx = TenantCtx::new(
            f.tenant,
            ko_kernel::Region::new("us-east"),
            ko_kernel::Actor::System,
        );

        // Someone else's session holds a snapshot older than the purge.
        let mut holder = PgConnection::connect(&db.base).await.unwrap();
        sqlx::query("BEGIN ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut holder)
            .await
            .unwrap();
        sqlx::query("SELECT count(*) FROM pg_class")
            .fetch_one(&mut holder)
            .await
            .unwrap();

        let r = w.delete(&format!("/v1/sources/{source}"), &bea_t).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        assert_eq!(r.json()["purge"]["state"], "pending", "{}", r.text());
        run_queue(&w).await;

        // The scrub could not finish: the job completed, was not dead-lettered, and the erasure is
        // still pending, not done. The rows are already rewritten, so no read finds the text.
        assert!(w.rt.queue().dead().await.is_empty(), "not dead-lettered");
        assert!(
            w.rt.queue().unfinished().await.is_empty(),
            "the job completed"
        );
        let listed = w.get("/v1/admin/erasures", &f.admin_token).await.json();
        assert_eq!(
            listed["erasures"][0]["purge"]["state"], "pending",
            "{listed}"
        );
        assert!(
            inspect.scrub_pending(&ctx).await.unwrap(),
            "the scrub is still due"
        );
        assert!(!w.history_contains(&f, "ZQX-PG-STATEMENT").await);
        assert!(!w.history_contains(&f, "ZQX-PG-MEMO").await);
        let r = w
            .get("/v1/search?q=ZQX-PG-STATEMENT&limit=20", &f.admin_token)
            .await;
        assert!(!r.text().contains("ZQX-PG"), "{}", r.text());
        assert_eq!(rows_with(&sql, "zqx").await, 0, "no row holds it");

        // The snapshot ends. The purge check queues the purge again once the erasure is old
        // enough (an hour); it finishes the scrub. Other sessions of the shared test database may
        // delay it: try a bounded number of times, with no sleeping.
        sqlx::query("ROLLBACK").execute(&mut holder).await.unwrap();
        holder.close().await.unwrap();
        let rt = w.rt.tenant(f.tenant).await.unwrap();
        let later = Utc::now() + chrono::Duration::hours(2);
        let mut done = false;
        for _ in 0..40 {
            rt.purge_tick(later).await.unwrap();
            run_queue(&w).await;
            let listed = w.get("/v1/admin/erasures", &f.admin_token).await.json();
            if listed["erasures"][0]["purge"]["state"] == "done" {
                done = true;
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(done, "the purge finished after the snapshot ended");
        assert!(!inspect.scrub_pending(&ctx).await.unwrap(), "scrubbed");
        assert!(w.rt.queue().dead().await.is_empty());
        assert_eq!(rows_with(&sql, "zqx").await, 0);
    })
    .await;
}

// ------------------------------------------------------------------- two real processes

async fn bearer(
    http: &reqwest::Client,
    method: &str,
    url: String,
    body: Option<Value>,
) -> (StatusCode, String) {
    let mut req = http
        .request(method.parse().unwrap(), url)
        .header("authorization", format!("Bearer {TOKEN}"));
    if let Some(b) = body {
        req = req.json(&b);
    }
    let r = req.send().await.unwrap();
    (r.status(), r.text().await.unwrap())
}

/// One writer: a thread, an ask that offers a capture, the save. Returns the save's status.
async fn write_fact(http: &reqwest::Client, base: &str, token: &str) -> StatusCode {
    let (status, text) = bearer(http, "POST", format!("{base}/v1/threads"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let thread = serde_json::from_str::<Value>(&text).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, text) = bearer(
        http,
        "POST",
        format!("{base}/v1/threads/{thread}/ask"),
        Some(json!({ "message": fact(token) })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let events = parse_sse(&text);
    let capture = events
        .iter()
        .find(|(e, _)| e == "capture")
        .unwrap_or_else(|| panic!("no capture offered: {:?}", names(&events)))
        .1["id"]
        .as_str()
        .unwrap()
        .to_owned();
    bearer(
        http,
        "POST",
        format!("{base}/v1/captures/{capture}/save"),
        Some(json!({})),
    )
    .await
    .0
}

#[tokio::test]
async fn sixteen_writers_on_two_server_processes_lose_nothing_and_get_no_404() {
    with_db("two_processes", |db| async move {
        let fake = FakeProvider::start().await;
        fake.set_hook(model);
        let vault_dir = std::env::temp_dir().join(format!("ko-s121-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&vault_dir).unwrap();
        let env = Env {
            store: Some("postgres".to_owned()),
            store_url: Some(db.store_url.clone()),
            control_url: Some(db.control_url.clone()),
            vault_dir: Some(vault_dir.to_string_lossy().into_owned()),
            provider: Some(fake.base_url.clone()),
            ..Env::default()
        };
        let http = reqwest::Client::new();

        let mut a = spawn_server(&env, free_port(&[]));
        wait_until_serving(&http, &mut a).await;
        let mut b = spawn_server(&env, free_port(&[a.port]));
        wait_until_serving(&http, &mut b).await;

        // The start log says which store, and never the database.
        for server in [&a, &b] {
            let log = server.log_lines().join("\n");
            assert!(log.contains("store=\"postgres\"") || log.contains("store=postgres"), "{log}");
            assert!(!log.contains(&db.store_schema) && !log.contains(&db.control_schema), "{log}");
            assert!(!log.contains("postgres://"), "{log}");
        }

        // The tenant is one; give it its ontology (the extractor names a Company).
        let control = ko_control_pg::connect(&db.control_url).await.unwrap();
        let tenants = PgRegistry::new(control).list().await.unwrap();
        assert_eq!(tenants.len(), 1, "two processes, one tenant");
        let tenant = tenants[0].id;
        let graphs = PgStore::connect(&db.store_url).await.unwrap();
        let ctx = TenantCtx::new(tenant, ko_kernel::Region::new("dev"), ko_kernel::Actor::System);
        set_company_ontology(&graphs, &ctx).await;

        // 16 writers at once, half on each process.
        let tokens: Vec<String> = (0..16).map(|i| format!("zqf{i:04}z")).collect();
        let writes = tokens.iter().enumerate().map(|(i, t)| {
            let base = if i % 2 == 0 { a.url() } else { b.url() };
            let (http, t) = (http.clone(), t.clone());
            tokio::spawn(async move { write_fact(&http, &base, &t).await })
        });
        let statuses: Vec<StatusCode> = futures::future::join_all(writes)
            .await
            .into_iter()
            .map(|r| r.unwrap())
            .collect();
        for s in &statuses {
            assert!(
                *s == StatusCode::OK || *s == StatusCode::SERVICE_UNAVAILABLE,
                "a save is acknowledged or told to retry, never 404 or 500: {statuses:?}"
            );
        }
        let acknowledged: Vec<&String> = tokens
            .iter()
            .zip(&statuses)
            .filter(|(_, s)| **s == StatusCode::OK)
            .map(|(t, _)| t)
            .collect();
        assert!(acknowledged.len() >= 12, "most saves went through: {statuses:?}");

        // Each process runs the shared queue to idle (the reindex does), then both are asked
        // for every acknowledged fact.
        for server in [&a, &b] {
            let (status, text) =
                bearer(&http, "POST", format!("{}/v1/admin/reindex", server.url()), None).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{text}");
        }
        for server in [&a, &b] {
            for t in &acknowledged {
                let (status, text) = bearer(
                    &http,
                    "GET",
                    format!("{}/v1/search?q={t}&limit=50", server.url()),
                    None,
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{text}");
                let body: Value = serde_json::from_str(&text).unwrap();
                let found = body["nodes"].as_array().unwrap().iter().any(|n| {
                    n["type"] == "Claim" && n.to_string().contains(t.as_str())
                });
                assert!(
                    found,
                    "acknowledged write {t} is a claim on {} (statuses {statuses:?})\nA:\n{}\nB:\n{}",
                    server.url(),
                    a.log_lines().join("\n"),
                    b.log_lines().join("\n")
                );
            }
            let (status, text) =
                bearer(&http, "GET", format!("{}/v1/admin/queue", server.url()), None).await;
            assert_eq!(status, StatusCode::OK, "{text}");
            let q: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(q["dead"], 0, "no job dead-lettered: {text}");
        }
        let _ = std::fs::remove_dir_all(&vault_dir);
    })
    .await;
}

/// The Company ontology of `World::set_company_ontology`, written straight to the store.
async fn set_company_ontology(store: &PgStore, ctx: &TenantCtx) {
    use ko_kernel::{Actor, BranchName, Cause, CommitMeta};
    use ko_ontology::{Ontology, PropDef, PropKind, TypeDef};
    use ko_store::Ref;
    let target = Ontology {
        types: vec![TypeDef {
            name: "Company".to_owned(),
            description: "A company".to_owned(),
            props: vec![PropDef {
                name: "name".to_owned(),
                kind: PropKind::Text,
                required: true,
                description: String::new(),
            }],
            serves_goals: Vec::new(),
            half_life_days: None,
        }],
        relations: Vec::new(),
    };
    let cs = ko_ontology::changes_to(store, ctx, &BranchName::main(), &target)
        .await
        .unwrap();
    let head = store.resolve(ctx, &Ref::main()).await.unwrap();
    store
        .commit(
            ctx,
            &BranchName::main(),
            Some(&head),
            cs,
            CommitMeta {
                actor: Actor::System,
                cause: Cause::Human,
                message: "ontology".to_owned(),
                derived_from: Vec::new(),
                at: ts(),
            },
        )
        .await
        .unwrap();
}

// ---------------------------------------------------------------------- idle exit accepted

#[tokio::test]
async fn idle_exit_is_accepted_with_the_postgres_store() {
    with_db("idle_accepted", |db| async move {
        let vault_dir = std::env::temp_dir().join(format!("ko-s121-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&vault_dir).unwrap();
        let env = Env {
            store: Some("postgres".to_owned()),
            control_url: Some(db.control_url.clone()),
            store_url: Some(db.store_url.clone()),
            vault_dir: Some(vault_dir.to_string_lossy().into_owned()),
            // Long enough that the test ends first: the point is that the start is not refused.
            extra: vec![("KO_EXIT_WHEN_IDLE_SECONDS".to_owned(), "3600".to_owned())],
            ..Env::default()
        };
        let http = reqwest::Client::new();
        let mut a = spawn_server(&env, free_port(&[]));
        wait_until_serving(&http, &mut a).await;
        let log = a.log_lines().join("\n");
        assert!(log.contains("idle exit is on"), "{log}");
        let _ = std::fs::remove_dir_all(&vault_dir);
    })
    .await;
}
