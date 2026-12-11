#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0196: an erased person's sessions and tokens stop working.
//!
//! "Two processes" are two worlds (runtime, router, session store, token table of their own)
//! over ONE graph store and registry. Every scenario runs over the memory store and, with
//! `KO_TEST_DATABASE_URL`, over Postgres (a private schema, dropped afterwards).

mod common;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use common::*;
use http_body_util::BodyExt;
use ko_api::{ApiExtras, ApiState, Authenticator, DevTokens, Identity, SignIn, router_with};
use ko_auth::{Clock, ManualClock, MemorySessions, SessionConfig, SessionStore};
use ko_control::{MemoryRegistry, MemorySecrets, TenantRegistry};
use ko_kernel::{Actor, PersonId};
use ko_store::{MemoryStore, Store};
use serde_json::{Value, json};
use tower::ServiceExt;

const PUBLIC: &str = "https://ko.example";
const UNKNOWN: &str = "00000000-0000-7000-8000-000000000000";

/// How a request proves who it is.
#[derive(Clone)]
enum Cred {
    Bearer(String),
    Cookie(String),
}

/// One server process: its own sessions and tokens, the shared graph.
struct Proc {
    w: World,
    router: axum::Router,
    auth: Arc<dyn Authenticator>,
    sessions: Arc<MemorySessions>,
    tokens: DevTokens,
}

fn start_time() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

fn process(store: Arc<dyn Store>, registry: Arc<dyn TenantRegistry>, clock: &ManualClock) -> Proc {
    let w = World::with_options(WorldOptions {
        store: Some(store),
        registry: Some(registry),
        ..WorldOptions::default()
    });
    let sessions = Arc::new(MemorySessions::new(
        Arc::new(clock.clone()),
        SessionConfig::default(),
    ));
    let tokens = DevTokens::new();
    let auth = SignIn::new(w.rt.clone(), Arc::new(MemorySecrets::new()))
        .unwrap()
        .with_public_url(PUBLIC)
        .unwrap()
        .with_clock(Arc::new(clock.clone()))
        .with_sessions(sessions.clone())
        .wrap(Some(Arc::new(tokens.clone())));
    let router = router_with(
        ApiState {
            runtime: w.rt.clone(),
            auth: auth.clone(),
            worker_inline: true,
        },
        ApiExtras::default(),
    );
    Proc {
        w,
        router,
        auth,
        sessions,
        tokens,
    }
}

struct Reply {
    status: StatusCode,
    body: Vec<u8>,
}

impl Reply {
    fn code(&self) -> String {
        serde_json::from_slice::<Value>(&self.body)
            .ok()
            .and_then(|v| v["code"].as_str().map(str::to_owned))
            .unwrap_or_default()
    }
    fn erased(&self) -> bool {
        self.status == StatusCode::FORBIDDEN && self.code() == "person_erased"
    }
}

impl Proc {
    async fn call(&self, cred: &Cred, method: &str, uri: &str, body: Option<Value>) -> Reply {
        let mut b = Request::builder().method(method).uri(uri);
        match cred {
            Cred::Bearer(t) => b = b.header(header::AUTHORIZATION, format!("Bearer {t}")),
            Cred::Cookie(c) => {
                b = b
                    .header(header::COOKIE, format!("ko_session={c}"))
                    .header("x-requested-with", "ko")
                    .header(header::ORIGIN, PUBLIC)
                    .header(header::HOST, "ko.example");
            }
        }
        let body = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let r = self
            .router
            .clone()
            .oneshot(b.body(body).unwrap())
            .await
            .unwrap();
        let status = r.status();
        let body = r.into_body().collect().await.unwrap().to_bytes().to_vec();
        Reply { status, body }
    }

    /// A member with a bearer token and a browser session in this process.
    async fn person(&self, f: &Fixture, name: &str) -> (PersonId, Cred, Cred) {
        let (id, token) = self.w.member(f, name, None, &["member"]).await;
        let identity = Identity {
            tenant: f.tenant,
            person: id,
        };
        self.tokens.insert(&token, identity);
        let cookie = self.session(identity).await;
        (id, Cred::Bearer(token), Cred::Cookie(cookie))
    }

    async fn session(&self, identity: Identity) -> String {
        self.sessions
            .create(identity.tenant, identity.person)
            .await
            .unwrap()
            .as_str()
            .to_owned()
    }

    /// Every route family: REST read, list, stream, MCP, voice, file bytes (by id), interview.
    fn families(&self) -> Vec<(&'static str, &'static str, String, Option<Value>)> {
        vec![
            ("rest read", "GET", "/v1/me".to_owned(), None),
            ("rest list", "GET", "/v1/files".to_owned(), None),
            ("rest list 2", "GET", "/v1/interviews".to_owned(), None),
            ("rest list 3", "GET", "/v1/threads".to_owned(), None),
            (
                "stream",
                "POST",
                "/v1/ask".to_owned(),
                Some(json!({ "question": "what do we know?" })),
            ),
            (
                "mcp",
                "POST",
                "/mcp".to_owned(),
                Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })),
            ),
            (
                "voice",
                "POST",
                format!("/v1/interviews/{UNKNOWN}/voice"),
                None,
            ),
            (
                "file bytes",
                "GET",
                format!("/v1/files/{UNKNOWN}/content"),
                None,
            ),
        ]
    }

    async fn erase(&self, f: &Fixture, who: PersonId) {
        let rt = self.w.rt.tenant(f.tenant).await.unwrap();
        rt.graph
            .erase_person(&rt.ctx(Actor::System), who, Utc::now())
            .await
            .unwrap();
    }

    async fn restore(&self, f: &Fixture, who: PersonId, now: DateTime<Utc>) {
        let rt = self.w.rt.tenant(f.tenant).await.unwrap();
        assert!(
            rt.graph
                .restore_person(&rt.ctx(Actor::System), who, now)
                .await
                .unwrap()
        );
    }
}

/// The graph store and registry two processes share, memory flavour.
fn memory_shared() -> (Arc<dyn Store>, Arc<dyn TenantRegistry>) {
    (
        Arc::new(MemoryStore::new()),
        Arc::new(MemoryRegistry::new()),
    )
}

// --------------------------------------------------------------------- the scenarios

/// Reads, lists, streams, MCP, voice and file bytes are all refused for an erased person, with
/// a bearer token and with a session; others are untouched.
async fn every_route_family_and_credential(
    store: Arc<dyn Store>,
    registry: Arc<dyn TenantRegistry>,
) {
    let clock = ManualClock::new(start_time());
    let a = process(store, registry, &clock);
    let f = a.w.bare_tenant("acme").await;
    let (mia, mia_bearer, mia_cookie) = a.person(&f, "Mia").await;
    let (_dan, dan_bearer, dan_cookie) = a.person(&f, "Dan").await;

    // Before: both credentials read.
    for cred in [&mia_bearer, &mia_cookie] {
        let r = a.call(cred, "GET", "/v1/me", None).await;
        assert_eq!(
            r.status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&r.body)
        );
    }

    a.erase(&f, mia).await;

    for (name, method, uri, body) in a.families() {
        for (kind, cred) in [("bearer", &mia_bearer), ("session", &mia_cookie)] {
            let r = a.call(cred, method, &uri, body.clone()).await;
            assert!(
                r.erased(),
                "{name} with a {kind}: {} {}",
                r.status,
                String::from_utf8_lossy(&r.body)
            );
        }
        // Someone else still gets through the gate (whatever the route then says).
        for cred in [&dan_bearer, &dan_cookie] {
            let r = a.call(cred, method, &uri, body.clone()).await;
            assert!(!r.erased(), "{name}: {}", r.status);
            assert_ne!(r.status, StatusCode::UNAUTHORIZED, "{name}");
        }
    }
    // A bad token is still a 401, not a person_erased: the gate is after authentication.
    let r = a
        .call(&Cred::Bearer("nope".to_owned()), "GET", "/v1/me", None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

/// Revoking ends this process's sessions and removes the person's tokens; the operator's
/// break-glass token stays, and is not refused until its person is erased by another route.
async fn revoke_and_the_break_glass_token(
    store: Arc<dyn Store>,
    registry: Arc<dyn TenantRegistry>,
) {
    let clock = ManualClock::new(start_time());
    let a = process(store, registry, &clock);
    let f = a.w.bare_tenant("acme").await;
    let (mia, mia_bearer, mia_cookie) = a.person(&f, "Mia").await;
    let mia_id = Identity {
        tenant: f.tenant,
        person: mia,
    };
    // A second session and a second token of the same person.
    let second = a.session(mia_id).await;
    a.tokens.insert("mia-second-token", mia_id);
    assert_eq!(a.sessions.len(), 2);

    let revoked = a.auth.revoke(&mia_id).await.unwrap();
    assert_eq!((revoked.sessions, revoked.tokens), (2, 2));
    assert!(a.sessions.is_empty());
    for cred in [
        &mia_bearer,
        &mia_cookie,
        &Cred::Cookie(second),
        &Cred::Bearer("mia-second-token".to_owned()),
    ] {
        let r = a.call(cred, "GET", "/v1/me", None).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    // Revoking again finds nothing.
    let again = a.auth.revoke(&mia_id).await.unwrap();
    assert_eq!((again.sessions, again.tokens), (0, 0));

    // The operator's token: break glass. Revoke leaves it, the guard says so.
    let admin = Identity {
        tenant: f.tenant,
        person: f.admin,
    };
    a.tokens.insert_break_glass("dev-secret", admin);
    assert!(a.auth.is_break_glass(&admin));
    assert!(!a.auth.is_break_glass(&mia_id));
    let kept = a.auth.revoke(&admin).await.unwrap();
    assert_eq!((kept.sessions, kept.tokens), (0, 0));
    let dev = Cred::Bearer("dev-secret".to_owned());
    assert_eq!(
        a.call(&dev, "GET", "/v1/me", None).await.status,
        StatusCode::OK
    );
    // Erased by some other route (not the API, which refuses): the check refuses it like
    // anyone, and a restore brings it back with no restart.
    a.erase(&f, f.admin).await;
    assert!(a.call(&dev, "GET", "/v1/me", None).await.erased());
    a.restore(&f, f.admin, clock.now() + Duration::seconds(1))
        .await;
    assert_eq!(
        a.call(&dev, "GET", "/v1/me", None).await.status,
        StatusCode::OK
    );
}

/// Two processes: the erase revokes where it runs; the other process's session is refused by
/// the check on its very next request. After a restore old sessions stay dead (on both),
/// new ones work, and a static token of the other process (which nothing revoked) works again.
async fn two_processes(store: Arc<dyn Store>, registry: Arc<dyn TenantRegistry>) {
    let clock = ManualClock::new(start_time());
    let a = process(store.clone(), registry.clone(), &clock);
    let b = process(store, registry, &clock);
    let f = a.w.bare_tenant("acme").await;
    let (mia, a_bearer, a_cookie) = a.person(&f, "Mia").await;
    let identity = Identity {
        tenant: f.tenant,
        person: mia,
    };
    // The same person in process B: its own session and token.
    b.tokens.insert("mia-b", identity);
    let b_bearer = Cred::Bearer("mia-b".to_owned());
    let b_cookie = Cred::Cookie(b.session(identity).await);
    for (p, c) in [(&a, &a_cookie), (&b, &b_cookie), (&b, &b_bearer)] {
        assert_eq!(
            p.call(c, "GET", "/v1/me", None).await.status,
            StatusCode::OK
        );
    }

    // The erase happens in A, which revokes what A holds.
    a.erase(&f, mia).await;
    let revoked = a.auth.revoke(&identity).await.unwrap();
    assert_eq!((revoked.sessions, revoked.tokens), (1, 1));
    assert_eq!(
        a.call(&a_cookie, "GET", "/v1/me", None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(b.sessions.len(), 1, "B's session store was out of reach");
    // B's very next request, no waiting, no cache: refused.
    assert!(b.call(&b_cookie, "GET", "/v1/me", None).await.erased());
    assert!(b.call(&b_bearer, "GET", "/v1/me", None).await.erased());
    let _ = a_bearer;

    // Restore, later than every session issued so far.
    clock.advance(Duration::seconds(30));
    a.restore(&f, mia, clock.now()).await;
    // Old sessions stay dead, in the process that revoked and in the one that did not.
    assert_eq!(
        a.call(&a_cookie, "GET", "/v1/me", None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        b.call(&b_cookie, "GET", "/v1/me", None).await.status,
        StatusCode::UNAUTHORIZED
    );
    // A session made after the restore (a sign-in) works.
    let fresh = Cred::Cookie(b.session(identity).await);
    assert_eq!(
        b.call(&fresh, "GET", "/v1/me", None).await.status,
        StatusCode::OK
    );
    // The limit, pinned: a bearer token has no issue time, and process B's table was never
    // revoked, so that token works again after a restore. Process A's was removed and stays so.
    assert_eq!(
        b.call(&b_bearer, "GET", "/v1/me", None).await.status,
        StatusCode::OK
    );
    assert_eq!(
        a.call(&a_bearer, "GET", "/v1/me", None).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Erased again: the marker replaces the restore record, everything is refused again,
    // including the fresh session.
    a.erase(&f, mia).await;
    assert!(b.call(&fresh, "GET", "/v1/me", None).await.erased());
}

// --------------------------------------------------------------------------- memory

#[tokio::test]
async fn memory_every_route_family_and_credential() {
    let (s, r) = memory_shared();
    every_route_family_and_credential(s, r).await;
}

#[tokio::test]
async fn memory_revoke_and_the_break_glass_token() {
    let (s, r) = memory_shared();
    revoke_and_the_break_glass_token(s, r).await;
}

#[tokio::test]
async fn memory_two_processes() {
    let (s, r) = memory_shared();
    two_processes(s, r).await;
}

// -------------------------------------------------------------------------- postgres

mod pg {
    use super::*;
    use ko_store_pg::PgStore;
    use sqlx::PgPool;

    fn schema_url(base: &str, schema: &str) -> String {
        let mut url = url::Url::parse(base).unwrap();
        url.query_pairs_mut()
            .append_pair("options", &format!("-c search_path={schema}"));
        url.to_string()
    }

    /// Runs `body` over a store in a private schema; skipped, saying so, without a database.
    async fn with_pg<F, Fut>(test: &str, body: F)
    where
        F: FnOnce(Arc<dyn Store>, Arc<dyn TenantRegistry>) -> Fut,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
            eprintln!("SKIPPED {test}: KO_TEST_DATABASE_URL is not set");
            return;
        };
        let admin = PgPool::connect(&base).await.unwrap();
        let schema = format!("ko_s196_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let pg = PgStore::connect(&schema_url(&base, &schema)).await.unwrap();
        pg.migrate().await.unwrap();
        let store: Arc<dyn Store> = Arc::new(pg);
        let registry: Arc<dyn TenantRegistry> = Arc::new(MemoryRegistry::new());
        let outcome = tokio::spawn(body(store, registry)).await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
        if let Err(e) = outcome {
            std::panic::resume_unwind(e.into_panic());
        }
    }

    #[tokio::test]
    async fn postgres_every_route_family_and_credential() {
        with_pg("every_route_family", every_route_family_and_credential).await;
    }

    #[tokio::test]
    async fn postgres_revoke_and_the_break_glass_token() {
        with_pg("revoke", revoke_and_the_break_glass_token).await;
    }

    #[tokio::test]
    async fn postgres_two_processes() {
        with_pg("two_processes", two_processes).await;
    }
}
