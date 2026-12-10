//! Spec 0070: two real `ko-server` processes on one Postgres database.
//!
//! Needs `KO_TEST_DATABASE_URL` (and is skipped, saying so, without it). The test makes its own
//! schema in that database and drops it. Both servers bind loopback ports above 21000; the
//! test kills only the two processes it started.
//!
//! What is shared is the control plane: cookie sessions, download tickets and the job queue.
//! What is not shared is each tenant's graph (it stays in the memory of one process), so a file
//! uploaded to one server is not on the other: a ticket redeemed there is accepted (spent once)
//! and the file is then a 404. The jobs used here are the ones whose result does not depend on
//! which process holds the graph.
#![allow(clippy::unwrap_used)]

use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ko_auth::testkit::{CLIENT_ID, CLIENT_SECRET, FakeOidc};
use ko_chat::TurnId;
use ko_control::TenantRegistry;
use ko_control_pg::{JsonJobQueue, PgQueue, PgRegistry};
use ko_worker::Job;
use reqwest::{Client, StatusCode};
use serde_json::Value;

const TOKEN: &str = "two-process-token";
const SLUG: &str = "dev";
const EMAIL: &str = "admin@dev.example";

/// A server process and what it printed. Dropping it kills that process (and only it).
struct Server {
    child: Child,
    port: u16,
    log: Arc<Mutex<Vec<String>>>,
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

fn collect(log: &Arc<Mutex<Vec<String>>>, pipe: impl std::io::Read + Send + 'static) {
    use std::io::BufRead;
    let log = log.clone();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(pipe).lines().map_while(Result::ok) {
            log.lock().unwrap().push(line);
        }
    });
}

/// A free loopback port in 21000..22000 (none already used by this test).
fn free_port(not: &[u16]) -> u16 {
    let start = 21_000 + (std::process::id() % 900) as u16;
    for offset in 0..900u16 {
        let port = 21_001 + (start - 21_000 + offset) % 900;
        if not.contains(&port) {
            continue;
        }
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port in 21000..22000");
}

fn start(database_url: &str, issuer: &str, port: u16) -> Server {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ko-server"))
        .env_clear()
        .env("RUST_LOG", "info")
        .env("KO_BIND", format!("127.0.0.1:{port}"))
        .env("KO_DATABASE_URL", database_url)
        .env("KO_DEV_TENANT", SLUG)
        .env("KO_DEV_ADMIN_EMAIL", EMAIL)
        .env("KO_DEV_TOKEN", TOKEN)
        // The model is never called: nothing here asks a question.
        .env("KO_PROVIDER", "openai")
        .env("KO_MODEL", "unused")
        .env("KO_OPENAI_BASE_URL", "http://127.0.0.1:9")
        .env("KO_PUBLIC_URL", format!("http://127.0.0.1:{port}"))
        .env("KO_INSECURE_COOKIES", "1")
        .env("KO_OIDC_ISSUER", issuer)
        .env("KO_OIDC_CLIENT_ID", CLIENT_ID)
        .env("KO_OIDC_CLIENT_SECRET", CLIENT_SECRET)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    collect(&log, child.stdout.take().unwrap());
    collect(&log, child.stderr.take().unwrap());
    Server { child, port, log }
}

async fn wait_until_serving(http: &Client, server: &mut Server) {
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

/// The value of the cookie `name` set by the response (not cleared).
fn set_cookie(r: &reqwest::Response, name: &str) -> Option<String> {
    r.headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|line| {
            let (n, rest) = line.split_once('=')?;
            let value = rest.split(';').next()?;
            (n == name && !value.is_empty()).then(|| value.to_owned())
        })
}

fn location(r: &reqwest::Response) -> String {
    r.headers()["location"].to_str().unwrap().to_owned()
}

/// The browser's trip on one server: login, the provider, callback. Returns the session id.
async fn sign_in(http: &Client, server: &Server) -> String {
    let login = http
        .get(format!("{}/auth/login?return_to=/", server.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::FOUND);
    let ko_login = set_cookie(&login, "ko_login").expect("login cookie");
    let provider = http.get(location(&login)).send().await.unwrap();
    assert!(provider.status().is_redirection(), "{}", provider.status());
    let callback = http
        .get(location(&provider))
        .header("cookie", format!("ko_login={ko_login}"))
        .send()
        .await
        .unwrap();
    assert_eq!(callback.status(), StatusCode::FOUND);
    set_cookie(&callback, "ko_session").expect("session cookie")
}

fn multipart(name: &str, bytes: &[u8]) -> (String, Vec<u8>) {
    const BOUNDARY: &str = "----ko-two-process";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\npersonal\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/plain\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

async fn bearer_json(
    http: &Client,
    method: &str,
    url: String,
    body: Option<(String, Vec<u8>)>,
) -> (StatusCode, Value) {
    let mut req = http
        .request(method.parse().unwrap(), url)
        .header("authorization", format!("Bearer {TOKEN}"));
    if let Some((content_type, body)) = body {
        req = req.header("content-type", content_type).body(body);
    }
    let r = req.send().await.unwrap();
    let status = r.status();
    let text = r.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn schema_url(base: &str, schema: &str) -> String {
    let mut url = url::Url::parse(base).unwrap();
    url.query_pairs_mut()
        .append_pair("options", &format!("-c search_path={schema}"));
    url.to_string()
}

#[tokio::test]
async fn two_processes_share_sessions_tickets_and_run_each_job_once() {
    let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!(
            "SKIPPED two_processes_share_sessions_tickets_and_run_each_job_once: \
             KO_TEST_DATABASE_URL is not set"
        );
        return;
    };
    // Our own schema, so this test runs beside others on any database.
    let schema = format!("ko_two_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&base).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let url = schema_url(&base, &schema);

    let outcome = tokio::spawn(run(url)).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn run(url: String) {
    let oidc = FakeOidc::start(Arc::new(ko_auth::SystemClock)).await;
    oidc.set_identity(EMAIL, "Admin", true);
    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // One server first (it creates the tenant), then the second on the same database.
    let port_a = free_port(&[]);
    let mut a = start(&url, oidc.issuer(), port_a);
    wait_until_serving(&http, &mut a).await;
    let port_b = free_port(&[port_a]);
    let mut b = start(&url, oidc.issuer(), port_b);
    wait_until_serving(&http, &mut b).await;

    // ---- a cookie session made on A is honoured on B, and ended on B it is ended on A
    let session = sign_in(&http, &a).await;
    let me = |server: &Server| {
        http.get(format!("{}/v1/me", server.url()))
            .header("cookie", format!("ko_session={session}"))
            .send()
    };
    let on_a: Value = me(&a).await.unwrap().json().await.unwrap();
    let on_b = me(&b).await.unwrap();
    assert_eq!(on_b.status(), StatusCode::OK, "B honours A's session");
    let on_b: Value = on_b.json().await.unwrap();
    assert_eq!(on_a["person"], on_b["person"], "the same person on both");
    assert_eq!(on_b["roles"], serde_json::json!(["admin"]));
    let logout = http
        .post(format!("{}/auth/logout", b.url()))
        .header("cookie", format!("ko_session={session}"))
        .header("x-requested-with", "ko")
        .header("origin", b.url())
        .send()
        .await
        .unwrap();
    assert_eq!(logout.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        me(&a).await.unwrap().status(),
        StatusCode::UNAUTHORIZED,
        "revoked everywhere"
    );

    // ---- a ticket issued by A redeems on B, once
    let (status, uploaded) = bearer_json(
        &http,
        "POST",
        format!("{}/v1/files", a.url()),
        Some(multipart("terms.txt", b"Payment terms are net 45 days.\n")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{uploaded}");
    let id = uploaded["id"].as_str().unwrap().to_owned();
    let issue = |_: ()| async {
        let (status, link) = bearer_json(
            &http,
            "POST",
            format!("{}/v1/files/{id}/download-link", a.url()),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{link}");
        link["url"].as_str().unwrap().to_owned()
    };
    let get = |server: &Server, path: String| {
        let url = format!("{}{path}", server.url());
        let http = http.clone();
        async move { http.get(url).send().await.unwrap().status() }
    };
    // Control: the same server serves it, once.
    let path = issue(()).await;
    assert_eq!(get(&a, path.clone()).await, StatusCode::OK);
    assert_eq!(get(&a, path).await, StatusCode::UNAUTHORIZED, "single use");
    // B accepts A's ticket: it is not unknown there (401), it is spent on use. The file itself
    // is A's graph's, so B answers 404 for it (the graph is not shared); a second try finds
    // the ticket gone.
    let path = issue(()).await;
    assert_eq!(get(&b, path.clone()).await, StatusCode::NOT_FOUND);
    assert_eq!(
        get(&b, path.clone()).await,
        StatusCode::UNAUTHORIZED,
        "spent on B"
    );
    assert_eq!(get(&a, path).await, StatusCode::UNAUTHORIZED, "and so on A");
    // Raced from both servers at once: exactly one gets past the ticket.
    let path = issue(()).await;
    let statuses = futures::future::join_all([
        get(&a, path.clone()),
        get(&b, path.clone()),
        get(&a, path.clone()),
        get(&b, path.clone()),
        get(&a, path.clone()),
        get(&b, path),
    ])
    .await;
    let passed = statuses
        .iter()
        .filter(|s| **s != StatusCode::UNAUTHORIZED)
        .count();
    assert_eq!(
        passed, 1,
        "one redemption across both processes: {statuses:?}"
    );

    // ---- jobs queued once are run once, whichever process takes them
    let pool = ko_control_pg::connect(&url).await.unwrap();
    let tenant = PgRegistry::new(pool.clone())
        .by_slug(SLUG)
        .await
        .unwrap()
        .unwrap()
        .id;
    let queue = PgQueue::new(pool.clone());
    // `Remember` of a turn that does not exist logs `remember skipped` with the turn's id, so
    // each run leaves one line. Whichever process takes the job, its tenant exists there.
    let turns: Vec<TurnId> = (0..12).map(|_| TurnId::new()).collect();
    for turn in &turns {
        let job = Job::Remember {
            tenant,
            turn: *turn,
        };
        queue
            .enqueue(tenant, serde_json::to_value(&job).unwrap())
            .await
            .unwrap();
    }
    assert_eq!(queue.unfinished().await.unwrap().len(), turns.len());
    // Each admin reindex queues a job on the shared queue and runs the queue to idle before it
    // answers: both servers work at the same time.
    let reindex = |server: &Server| {
        bearer_json(
            &http,
            "POST",
            format!("{}/v1/admin/reindex", server.url()),
            None,
        )
    };
    let (ra, rb) = tokio::join!(reindex(&a), reindex(&b));
    assert_eq!(ra.0, StatusCode::ACCEPTED, "{}", ra.1);
    assert_eq!(rb.0, StatusCode::ACCEPTED, "{}", rb.1);
    assert!(
        queue.unfinished().await.unwrap().is_empty(),
        "the queue is drained"
    );
    assert!(
        queue.dead().await.unwrap().is_empty(),
        "nothing was dead-lettered"
    );
    let (log_a, log_b) = (a.log_lines(), b.log_lines());
    for turn in &turns {
        let needle = turn.to_string();
        let runs = |log: &[String]| {
            log.iter()
                .filter(|l| l.contains("remember skipped") && l.contains(&needle))
                .count()
        };
        assert_eq!(
            runs(&log_a) + runs(&log_b),
            1,
            "job for turn {needle} ran once in total (A: {}, B: {})",
            runs(&log_a),
            runs(&log_b)
        );
    }
    eprintln!(
        "two_processes: jobs run by A: {}, by B: {}",
        log_a
            .iter()
            .filter(|l| l.contains("remember skipped"))
            .count(),
        log_b
            .iter()
            .filter(|l| l.contains("remember skipped"))
            .count()
    );
}

// ---------------------------------------------------------------------------------------
// Spec 0075: a job is only taken by a process that holds its tenant's graph.
//
// Two runtimes in this test process stand in for two server processes: they share the
// Postgres registry and queue and each has a store (graphs in memory) of its own.

mod holding {
    use super::*;
    use ko_api::SharedJobQueue;
    use ko_control_pg::PgMeter;
    use ko_kernel::{Person, PersonId, Region, TenantId};
    use ko_models::{MockChat, ModelSet};
    use ko_policy::PolicySet;
    use ko_skills::ActionRegistry;
    use ko_store::MemoryStore;
    use ko_worker::{FixedModels, NewTenant, NoConnectors, Runtime, RuntimeParts, Worker};

    fn runtime(pool: &sqlx::PgPool) -> Runtime {
        Runtime::new(RuntimeParts {
            store: Arc::new(MemoryStore::new()),
            registry: Arc::new(PgRegistry::new(pool.clone())),
            meter: Arc::new(PgMeter::new(pool.clone())),
            models: Arc::new(FixedModels(ModelSet::offline(Arc::new(MockChat::new())))),
            queue: Arc::new(SharedJobQueue::new(Arc::new(PgQueue::new(pool.clone())))),
            policies: PolicySet::default_policies(),
            connectors: Arc::new(NoConnectors),
            actions: ActionRegistry::new(),
            allowed_actions: Default::default(),
            vault: None,
            index: None,
        })
    }

    async fn provision(rt: &Runtime, slug: &str) -> TenantId {
        let admin = Person {
            id: PersonId::new(),
            display_name: "Admin".to_owned(),
            email: None,
            manager: None,
            locale: None,
        };
        rt.provision(
            NewTenant {
                slug: slug.to_owned(),
                name: slug.to_owned(),
                region: Region::new("us-east"),
                domains: vec![format!("{slug}.example")],
                regulated: false,
                admin,
            },
            chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
        )
        .await
        .unwrap()
        .id
    }

    #[tokio::test]
    async fn two_processes_never_dead_letter_each_others_jobs() {
        let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
            eprintln!(
                "SKIPPED two_processes_never_dead_letter_each_others_jobs: \
                 KO_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let schema = format!("ko_hold_{}", uuid::Uuid::new_v4().simple());
        let admin = sqlx::PgPool::connect(&base).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let url = schema_url(&base, &schema);
        let outcome = tokio::spawn(hold(url)).await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
        if let Err(e) = outcome {
            std::panic::resume_unwind(e.into_panic());
        }
    }

    async fn hold(url: String) {
        let pool = ko_control_pg::connect(&url).await.unwrap();
        ko_control_pg::migrate(&pool).await.unwrap();
        let (a, b) = (runtime(&pool), runtime(&pool));
        let on_a = provision(&a, "acme").await;
        let on_b = provision(&b, "birch").await;
        assert_eq!(a.served_tenants().await, vec![on_a]);
        assert_eq!(b.served_tenants().await, vec![on_b]);

        let queue = PgQueue::new(pool.clone());
        // Many jobs for each: more than the three attempts that dead-letter a job.
        for _ in 0..5 {
            for tenant in [on_a, on_b] {
                let job = Job::FindGaps { tenant };
                queue
                    .enqueue(tenant, serde_json::to_value(&job).unwrap())
                    .await
                    .unwrap();
            }
        }
        let (worker_a, worker_b) = (Worker::new(a), Worker::new(b));
        let now = chrono::Utc::now();

        // B drains first, repeatedly: it runs its five and touches none of A's.
        for _ in 0..4 {
            let drain = worker_b.drain(now).await;
            assert!(drain.ran <= 5);
            assert_eq!(drain.left.len(), 1);
            assert_eq!(drain.left[0].tenant, on_a, "reports A's jobs as left over");
        }
        let left = queue.unfinished().await.unwrap();
        assert_eq!(left.len(), 5, "A's jobs wait");
        assert!(left.iter().all(|j| j.tenant == on_a && j.attempts == 0));
        assert!(queue.dead().await.unwrap().is_empty());

        // A takes its own and finishes them.
        let drain = worker_a.drain(now).await;
        assert_eq!(drain.ran, 5);
        assert!(drain.left.is_empty());
        assert!(queue.unfinished().await.unwrap().is_empty());
        assert!(queue.dead().await.unwrap().is_empty());
    }
}
