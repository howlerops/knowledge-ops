#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0235: shared entries over HTTP with a personal token, and spec 0236: a second workspace
//! made from the environment.
//!
//! The rules with a test here: the contract's fields and errors, a save sent twice, replace and
//! retire, `rev` conflicts that carry the current entry, the change list (paging, the Vault's own
//! edits, erases), no model call for an entry, entries stay in their workspace, and a token does
//! what its owner may do and opens nothing else.

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use common::*;
use http_body_util::BodyExt;
use ko_api::{
    ApiExtras, ApiState, Bootstrap, ChangeRequests, DevTokens, Identity, MemoryRequests, Quotas,
    SignIn, WorkspaceOutcome, WorkspaceSettings, bootstrap_admin, ensure_workspace,
    move_bootstrap_admin, router_with,
};
use ko_auth::{MemorySessions, RecordingMailer, SessionConfig, SystemClock};
use ko_control::MemorySecrets;
use ko_control_pg::{AccessActor, AccessOutcome, DevAccessRow};
use ko_kernel::PersonId;
use serde_json::{Value, json};
use tower::ServiceExt;

const PUBLIC: &str = "https://ko.example";
const PROJECT: &str = "howlerops/laelaps";

struct Reply {
    status: StatusCode,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    #[track_caller]
    fn is(&self, status: u16) -> Value {
        assert_eq!(self.status.as_u16(), status, "{}", self.text());
        self.json()
    }
    #[track_caller]
    fn refused(&self, status: u16, code: &str) -> Value {
        let v = self.is(status);
        assert_eq!(v["code"], code, "{v}");
        assert!(v["error"].is_string(), "{v}");
        v
    }
}

struct Rig {
    w: World,
    state: ApiState,
    router: Router,
    dev: DevTokens,
    mailer: RecordingMailer,
}

fn rig_on(options: WorldOptions, quotas: Quotas) -> Rig {
    let w = World::with_options(WorldOptions {
        vault: true,
        ..options
    });
    let dev = DevTokens::new();
    let mailer = RecordingMailer::new();
    let auth = SignIn::new(w.rt.clone(), Arc::new(MemorySecrets::new()))
        .unwrap()
        .with_public_url(PUBLIC)
        .unwrap()
        .with_sessions(Arc::new(MemorySessions::new(
            Arc::new(SystemClock),
            SessionConfig::default(),
        )))
        .with_mailer(Arc::new(mailer.clone()))
        .with_start_floor(std::time::Duration::ZERO)
        .wrap(Some(Arc::new(dev.clone())));
    let state = ApiState {
        runtime: w.rt.clone(),
        auth,
        worker_inline: true,
    };
    let router = router_with(
        state.clone(),
        ApiExtras {
            quotas,
            ..ApiExtras::default()
        },
    );
    Rig {
        w,
        state,
        router,
        dev,
        mailer,
    }
}

fn rig() -> Rig {
    rig_on(WorldOptions::default(), Quotas::default())
}

/// How a request says who it is from.
#[derive(Clone, Copy)]
enum By<'a> {
    Token(&'a str),
    Session(&'a str),
}

impl Rig {
    /// A workspace whose operator token is `op-<slug>`.
    async fn workspace(&self, slug: &str) -> Fixture {
        let f = self.w.tenant(slug).await;
        self.dev.insert(
            &format!("op-{slug}"),
            Identity {
                tenant: f.tenant,
                person: f.admin,
            },
        );
        f
    }

    async fn send(&self, by: By<'_>, method: &str, uri: &str, body: Option<Value>) -> Reply {
        let mut b = Request::builder().method(method).uri(uri);
        b = match by {
            By::Token(t) => b.header(header::AUTHORIZATION, format!("Bearer {t}")),
            By::Session(c) => b
                .header(header::COOKIE, format!("ko_session={c}"))
                .header("x-requested-with", "ko")
                .header(header::ORIGIN, PUBLIC)
                .header(header::HOST, "ko.example"),
        };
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

    async fn t(&self, token: &str, method: &str, uri: &str, body: Option<Value>) -> Reply {
        self.send(By::Token(token), method, uri, body).await
    }

    /// Invites `email` with the operator token `op`, signs them in through a handed-over link
    /// and returns (person, session cookie).
    async fn join(&self, op: &str, email: &str, admin: bool) -> (PersonId, String) {
        let r = self
            .t(
                op,
                "POST",
                "/v1/members",
                Some(json!({ "email": email, "admin": admin })),
            )
            .await
            .is(201);
        let id: PersonId = r["member"]["id"].as_str().unwrap().parse().unwrap();
        (id, self.session(op, id).await)
    }

    async fn session(&self, op: &str, id: PersonId) -> String {
        let link = self
            .t(op, "POST", &format!("/v1/members/{id}/signin-link"), None)
            .await
            .is(201);
        let token = link["url"]
            .as_str()
            .unwrap()
            .split("token=")
            .nth(1)
            .unwrap();
        let req = Request::builder()
            .method("POST")
            .uri("/auth/magic/finish")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-requested-with", "ko")
            .header(header::ORIGIN, PUBLIC)
            .header(header::HOST, "ko.example")
            .body(Body::from(json!({ "token": token }).to_string()))
            .unwrap();
        let r = self.router.clone().oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        r.headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|l| l.strip_prefix("ko_session="))
            .map(|v| v.split(';').next().unwrap().to_owned())
            .unwrap()
    }

    /// The token a person makes for themselves in Settings.
    async fn personal(&self, session: &str) -> (String, String) {
        let r = self
            .send(
                By::Session(session),
                "POST",
                "/v1/me/mcp-tokens",
                Some(json!({ "name": "Laelaps" })),
            )
            .await
            .is(201);
        (
            r["id"].as_str().unwrap().to_owned(),
            r["token"].as_str().unwrap().to_owned(),
        )
    }

    /// A member with a personal token.
    async fn person(&self, op: &str, email: &str, admin: bool) -> (PersonId, String, String) {
        let (id, session) = self.join(op, email, admin).await;
        let (_, token) = self.personal(&session).await;
        (id, session, token)
    }

    async fn save(&self, token: &str, body: Value) -> Value {
        self.t(token, "POST", "/v1/entries", Some(body))
            .await
            .is(201)
    }

    /// Works everything queued, erasure purges included. Requests work the queue in the
    /// background, so one drain may find another at work and return at once: go on until nothing
    /// is queued or running.
    async fn drain(&self) {
        while !self.w.rt.queue().unfinished().await.is_empty() {
            ko_worker::Worker::new(self.w.rt.clone())
                .run_until_idle(Utc::now())
                .await;
            tokio::task::yield_now().await;
        }
    }

    async fn changes(&self, token: &str, since: u64) -> Value {
        self.t(
            token,
            "GET",
            &format!("/v1/entries/changes?since={since}"),
            None,
        )
        .await
        .is(200)
    }
}

fn entry(title: &str, text: &str) -> Value {
    json!({ "kind": "decision", "project": PROJECT, "title": title, "text": text })
}

fn uri(e: &Value) -> String {
    format!("/v1/entries/{}", e["id"].as_str().unwrap())
}

fn titles(v: &Value) -> Vec<&str> {
    v["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["title"].as_str().unwrap_or("-"))
        .collect()
}

/// The whole life of entries, on whichever store `r` runs over.
async fn life(r: Rig) {
    r.workspace("alpha").await;
    let (lea, _, token) = r.person("op-alpha", "lea@example.com", false).await;

    // Nothing yet.
    let empty = r.changes(&token, 0).await;
    assert_eq!(empty["entries"], json!([]));
    assert_eq!(empty["next"], 0);
    assert_eq!(empty["more"], false);
    assert_eq!(
        empty["workspace"],
        json!({ "slug": "alpha", "name": "alpha" })
    );
    assert_eq!(empty["me"], json!({ "id": lea, "name": "lea" }));

    // Saved, with every field of the contract and no other.
    let a = r
        .save(
            &token,
            json!({
                "kind": "decision", "project": PROJECT,
                "title": "  howlerops/laelaps uses Teumi by default ",
                "text": "Teumi is the default agent.\n\nThe others stay as choices.",
                "date": "2026-12-23", "source_url": "https://laelaps.example/tasks/7#m3",
            }),
        )
        .await;
    let keys: Vec<&str> = a.as_object().unwrap().keys().map(String::as_str).collect();
    let mut want = vec![
        "id",
        "rev",
        "state",
        "kind",
        "project",
        "title",
        "text",
        "date",
        "source_url",
        "author",
        "created_at",
        "updated_at",
        "updated_by",
        "version",
        "replaces",
        "replaced_by",
        "can_edit",
    ];
    want.sort_unstable();
    let mut keys = keys;
    keys.sort_unstable();
    assert_eq!(keys, want);
    assert_eq!(a["rev"], 1);
    assert_eq!(a["state"], "active");
    assert_eq!(
        a["title"], "howlerops/laelaps uses Teumi by default",
        "not cut at the slash"
    );
    assert_eq!(a["date"], "2026-12-23");
    assert_eq!(a["source_url"], "https://laelaps.example/tasks/7#m3");
    assert_eq!(a["author"], json!({ "id": lea, "name": "lea" }));
    assert_eq!(a["updated_by"], a["author"]);
    assert_eq!(a["version"], 1);
    assert_eq!(a["can_edit"], true);
    assert_eq!(r.t(&token, "GET", &uri(&a), None).await.is(200), a);

    // A plan and an idea; the date defaults to today.
    let mut plan = entry("Release 2", "Ship the loop.");
    plan["kind"] = json!("plan");
    let plan = r.save(&token, plan).await;
    assert_eq!(plan["date"], Utc::now().format("%Y-%m-%d").to_string());
    assert_eq!(plan["source_url"], Value::Null);
    let mut idea = entry("Save points", "Go back to one.");
    idea["kind"] = json!("idea");
    idea["project"] = json!("other");
    r.save(&token, idea).await;

    // Update: the text is a new version, the other fields are not, and each takes a rev.
    let b = r
        .t(
            &token,
            "PATCH",
            &uri(&a),
            Some(json!({ "base_rev": 1, "text": "Teumi, always." })),
        )
        .await
        .is(200);
    assert_eq!((&b["rev"], &b["version"]), (&json!(4), &json!(2)));
    assert_eq!(b["text"], "Teumi, always.");
    let c = r
        .t(
            &token,
            "PATCH",
            &uri(&a),
            Some(json!({
                "base_rev": 4, "title": "Teumi by default", "source_url": null,
                "kind": "plan", "project": "p2", "date": "2026-12-01",
            })),
        )
        .await
        .is(200);
    assert_eq!((&c["rev"], &c["version"]), (&json!(5), &json!(2)));
    assert_eq!(c["title"], "Teumi by default");
    assert_eq!(c["source_url"], Value::Null);
    assert_eq!(c["kind"], "plan");
    assert_eq!(c["project"], "p2");
    assert_eq!(c["date"], "2026-12-01");
    assert_eq!(c["created_at"], a["created_at"]);
    // Text and title in one save.
    let d = r
        .t(
            &token,
            "PATCH",
            &uri(&a),
            Some(json!({ "base_rev": 5, "title": "Teumi", "text": "Yes.", "project": PROJECT })),
        )
        .await
        .is(200);
    assert_eq!(
        (&d["rev"], &d["version"], &d["title"]),
        (&json!(6), &json!(3), &json!("Teumi"))
    );
    // Nothing to change: nothing written.
    let same = r
        .t(
            &token,
            "PATCH",
            &uri(&a),
            Some(json!({ "base_rev": 6, "text": "Yes." })),
        )
        .await
        .is(200);
    assert_eq!(same, d);

    // Stale: refused, with the entry as it is now, and nothing written.
    let stale = r
        .t(
            &token,
            "PATCH",
            &uri(&a),
            Some(json!({ "base_rev": 4, "text": "Never." })),
        )
        .await
        .refused(409, "rev_conflict");
    assert_eq!(stale["current"], d);
    let stale = r
        .t(
            &token,
            "POST",
            &format!("{}/retire", uri(&a)),
            Some(json!({ "base_rev": 4 })),
        )
        .await
        .refused(409, "rev_conflict");
    assert_eq!(stale["current"], d);

    // Replaced by a new one, in one step.
    let mut next = entry("Codex by default", "We switched.");
    next["replaces"] = a["id"].clone();
    let new = r.save(&token, next.clone()).await;
    assert_eq!((&new["rev"], &new["replaces"]), (&json!(8), &a["id"]));
    let old = r.t(&token, "GET", &uri(&a), None).await.is(200);
    assert_eq!(old["state"], "replaced");
    assert_eq!((&old["rev"], &old["replaced_by"]), (&json!(7), &new["id"]));
    assert_eq!(old["text"], "Yes.", "still readable");
    // It no longer stands: it cannot be replaced again, changed or retired.
    for refused in [
        r.t(&token, "POST", "/v1/entries", Some(next)).await,
        r.t(
            &token,
            "PATCH",
            &uri(&a),
            Some(json!({ "base_rev": 7, "title": "x" })),
        )
        .await,
        r.t(
            &token,
            "POST",
            &format!("{}/retire", uri(&a)),
            Some(json!({ "base_rev": 7 })),
        )
        .await,
    ] {
        assert_eq!(refused.refused(409, "entry_not_active")["current"], old);
    }

    // Retired: once, and the same answer when it is sent again.
    let retire = format!("{}/retire", uri(&plan));
    let gone = r
        .t(&token, "POST", &retire, Some(json!({ "base_rev": 2 })))
        .await
        .is(200);
    assert_eq!(
        (&gone["state"], &gone["rev"]),
        (&json!("retired"), &json!(9))
    );
    let again = r
        .t(&token, "POST", &retire, Some(json!({ "base_rev": 2 })))
        .await
        .is(200);
    assert_eq!(again, gone);

    // Listed: what stands, last changed first; filters; paging.
    let get = |q: &'static str| {
        let (r, token) = (&r, &token);
        async move {
            r.t(token, "GET", &format!("/v1/entries{q}"), None)
                .await
                .is(200)
        }
    };
    assert_eq!(titles(&get("").await), ["Codex by default", "Save points"]);
    assert_eq!(titles(&get("?project=other").await), ["Save points"]);
    assert_eq!(
        titles(&get("?project=howlerops%2Flaelaps&kind=decision").await),
        ["Codex by default"]
    );
    assert_eq!(titles(&get("?state=retired").await), ["Release 2"]);
    assert_eq!(titles(&get("?state=replaced").await), ["Teumi"]);
    let first = get("?state=all&limit=3").await;
    assert_eq!(titles(&first), ["Release 2", "Codex by default", "Teumi"]);
    assert_eq!(first["next"], 7);
    let rest = get("?state=all&limit=3&before=7").await;
    assert_eq!(titles(&rest), ["Save points"]);
    assert_eq!(rest["next"], Value::Null);

    // The change list: every state, once each, oldest change first.
    let all = r.changes(&token, 0).await;
    assert_eq!(
        titles(&all),
        ["Save points", "Teumi", "Codex by default", "Release 2"]
    );
    let revs: Vec<u64> = all["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["rev"].as_u64().unwrap())
        .collect();
    assert_eq!(revs, [3, 7, 8, 9]);
    assert_eq!((&all["next"], &all["more"]), (&json!(9), &json!(false)));
    // Page by page: the same rows, none twice, none missed.
    let (mut since, mut seen) = (0, Vec::new());
    loop {
        let page = r
            .t(
                &token,
                "GET",
                &format!("/v1/entries/changes?since={since}&limit=1"),
                None,
            )
            .await
            .is(200);
        seen.extend(
            page["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["rev"].as_u64().unwrap()),
        );
        since = page["next"].as_u64().unwrap();
        if page["more"] == false {
            break;
        }
    }
    assert_eq!((seen, since), (vec![3, 7, 8, 9], 9));
    assert_eq!(r.changes(&token, 9).await["entries"], json!([]));
    r.t(&token, "GET", "/v1/entries/changes?since=10", None)
        .await
        .refused(409, "cursor_ahead");
}

#[tokio::test]
async fn entries_are_saved_changed_replaced_retired_listed_and_followed() {
    life(rig()).await;
}

/// Runs `test` on a schema of its own in the test database, or says it was skipped.
async fn on_postgres<F: std::future::Future<Output = ()> + Send + 'static>(test: fn(Rig) -> F) {
    let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
        println!("SKIPPED: KO_TEST_DATABASE_URL is not set");
        return;
    };
    let schema = format!("ko_s235_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&base).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let mut url = url::Url::parse(&base).unwrap();
    url.query_pairs_mut()
        .append_pair("options", &format!("-c search_path={schema}"));
    let store = ko_store_pg::PgStore::connect(url.as_str())
        .await
        .unwrap()
        .with_group_commit(true);
    store.migrate().await.unwrap();
    let ran = tokio::spawn(test(rig_on(
        WorldOptions {
            store: Some(Arc::new(store)),
            ..WorldOptions::default()
        },
        Quotas::default(),
    )))
    .await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
    ran.unwrap();
}

#[tokio::test]
async fn the_same_on_postgres() {
    on_postgres(life).await;
}

#[tokio::test]
async fn a_save_sent_twice_is_stored_once() {
    let r = rig();
    r.workspace("alpha").await;
    let (_, _, lea) = r.person("op-alpha", "lea@example.com", false).await;
    let (_, _, ben) = r.person("op-alpha", "ben@example.com", false).await;
    let id = uuid::Uuid::new_v4();
    let mut body = entry("Once", "Only once.");
    body["id"] = json!(id);
    let first = r.save(&lea, body.clone()).await;
    assert_eq!(first["id"], json!(id));
    let again = r
        .t(&lea, "POST", "/v1/entries", Some(body.clone()))
        .await
        .is(200);
    assert_eq!(again, first);
    // Sent at once, several times: one entry, and everyone gets it.
    let id = uuid::Uuid::new_v4();
    let mut racing = entry("Race", "One of these.");
    racing["id"] = json!(id);
    let all = futures::future::join_all(
        (0..4).map(|_| r.t(&lea, "POST", "/v1/entries", Some(racing.clone()))),
    )
    .await;
    let made = all
        .iter()
        .filter(|x| x.status == StatusCode::CREATED)
        .count();
    assert_eq!(made, 1);
    assert!(
        all.iter().all(|x| x.json()["id"] == json!(id)),
        "{:?}",
        all[0].text()
    );
    assert_eq!(
        r.changes(&lea, 0).await["entries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Someone else's id, an id that is not an entry and one that is not an id.
    r.t(&ben, "POST", "/v1/entries", Some(body.clone()))
        .await
        .refused(409, "id_taken");
    let person = r.changes(&ben, 0).await["me"]["id"].clone();
    body["id"] = person;
    r.t(&ben, "POST", "/v1/entries", Some(body.clone()))
        .await
        .refused(409, "id_taken");
    body["id"] = json!("seven");
    r.t(&ben, "POST", "/v1/entries", Some(body))
        .await
        .refused(400, "bad_request");
}

#[tokio::test]
async fn two_changes_from_one_rev_and_only_one_lands() {
    let r = rig();
    r.workspace("alpha").await;
    let (_, _, lea) = r.person("op-alpha", "lea@example.com", false).await;
    let e = r.save(&lea, entry("Race", "Start.")).await;
    let u = uri(&e);
    let bodies = [
        json!({ "base_rev": 1, "text": "One." }),
        json!({ "base_rev": 1, "title": "Two" }),
        json!({ "base_rev": 1, "text": "Three.", "title": "Three" }),
    ];
    let all = futures::future::join_all(
        bodies
            .iter()
            .map(|b| r.t(&lea, "PATCH", &u, Some(b.clone()))),
    )
    .await;
    let landed = all.iter().filter(|x| x.status == StatusCode::OK).count();
    assert_eq!(landed, 1);
    for lost in all.iter().filter(|x| x.status != StatusCode::OK) {
        lost.refused(409, "rev_conflict");
    }
    assert_eq!(r.changes(&lea, 0).await["next"], 2);
}

#[tokio::test]
async fn bad_fields_are_refused_and_nothing_is_stored() {
    let r = rig();
    r.workspace("alpha").await;
    let (_, _, lea) = r.person("op-alpha", "lea@example.com", false).await;
    let with = |k: &str, v: Value| {
        let mut e = entry("T", "x");
        e[k] = v;
        e
    };
    for bad in [
        with("kind", json!("rule")),
        with("project", json!("  ")),
        with("project", json!("p".repeat(201))),
        with("title", json!("")),
        with("title", json!("two\nlines")),
        with("title", json!("t".repeat(201))),
        with("text", json!(" \n")),
        with("text", json!("é".repeat(32 * 1024 + 1))),
        with("date", json!("24/12/2026")),
        with("date", json!("2026-02-30")),
        with("date", json!("+2026-12-24")),
        with("source_url", json!("javascript:alert(1)")),
        with("source_url", json!("/tasks/7")),
        with("source_url", json!("https://me:secret@laelaps.example/")),
        with(
            "source_url",
            json!(format!("https://x.example/{}", "a".repeat(2000))),
        ),
        with("replaces", json!("seven")),
        // No one can say who the author is, or put a label or a place on an entry.
        with("author", json!("Jacob")),
        with("labels", json!(["confidential"])),
        with("placement", json!("personal")),
    ] {
        r.t(&lea, "POST", "/v1/entries", Some(bad))
            .await
            .refused(400, "bad_request");
    }
    let missing = with("replaces", json!(uuid::Uuid::new_v4()));
    r.t(&lea, "POST", "/v1/entries", Some(missing))
        .await
        .refused(404, "not_found");
    for q in [
        "?limit=0",
        "?limit=101",
        "?state=gone",
        "?kind=rule",
        "?page=2",
    ] {
        r.t(&lea, "GET", &format!("/v1/entries{q}"), None)
            .await
            .refused(400, "bad_request");
    }
    r.t(&lea, "GET", "/v1/entries/changes?since=-1", None)
        .await
        .refused(400, "bad_request");
    assert_eq!(r.changes(&lea, 0).await["next"], 0);
    // The most text there may be.
    r.save(&lea, entry("Long", &"a".repeat(64 * 1024))).await;
    let e = r.save(&lea, entry("T", "x")).await;
    let long = json!({ "base_rev": e["rev"], "text": "a".repeat(64 * 1024 + 1) });
    r.t(&lea, "PATCH", &uri(&e), Some(long))
        .await
        .refused(400, "bad_request");
    r.t(&lea, "PATCH", &uri(&e), Some(json!({ "title": "no base" })))
        .await
        .refused(400, "bad_request");
}

#[tokio::test]
async fn a_big_change_list_comes_in_pages_of_bounded_size() {
    let r = rig();
    r.workspace("alpha").await;
    let (_, _, lea) = r.person("op-alpha", "lea@example.com", false).await;
    for i in 0..34 {
        r.save(&lea, entry(&format!("E{i}"), &"a".repeat(64 * 1024)))
            .await;
    }
    let page = r.changes(&lea, 0).await;
    // 2 MiB of text is 32 entries of 64 KiB.
    assert_eq!(page["entries"].as_array().unwrap().len(), 32);
    assert_eq!((&page["next"], &page["more"]), (&json!(32), &json!(true)));
    let rest = r.changes(&lea, 32).await;
    assert_eq!(titles(&rest), ["E32", "E33"]);
    assert_eq!((&rest["next"], &rest["more"]), (&json!(34), &json!(false)));
}

#[tokio::test]
async fn what_happens_to_an_entry_in_the_vault_is_in_the_change_list() {
    let r = rig();
    r.workspace("alpha").await;
    let (_, session, lea) = r.person("op-alpha", "lea@example.com", false).await;
    let (_, _, ben) = r.person("op-alpha", "ben@example.com", false).await;
    let e = r.save(&lea, entry("Teumi", "First.")).await;
    let id = e["id"].as_str().unwrap();
    let vault = |method: &'static str, path: String, body: Option<Value>| {
        let (r, session) = (&r, &session);
        async move { r.send(By::Session(session), method, &path, body).await }
    };

    // An ordinary document in the Vault, for the whole workspace.
    let item = vault("GET", format!("/v1/files/{id}"), None).await.is(200);
    assert_eq!(
        (&item["name"], &item["placement"]),
        (&json!("Teumi"), &json!("company"))
    );

    // Edited there: a new version, a new rev, and a stale change from outside is refused.
    vault(
        "PUT",
        format!("/v1/files/{id}/text"),
        Some(json!({ "text": "Second.", "base_version": 1 })),
    )
    .await
    .is(200);
    let page = r.changes(&ben, 1).await;
    assert_eq!(page["entries"][0]["text"], "Second.");
    assert_eq!(page["entries"][0]["rev"], 2);
    assert_eq!(page["entries"][0]["can_edit"], false);
    let lost = r
        .t(
            &lea,
            "PATCH",
            &uri(&e),
            Some(json!({ "base_rev": 1, "text": "Mine." })),
        )
        .await
        .refused(409, "rev_conflict");
    assert_eq!(lost["current"]["text"], "Second.");

    // Restored there.
    vault(
        "POST",
        format!("/v1/files/{id}/versions/1/restore"),
        Some(json!({ "base_version": 2 })),
    )
    .await
    .is(200);
    let page = r.changes(&ben, 2).await;
    assert_eq!(page["entries"][0]["text"], "First.");
    assert_eq!(
        (&page["entries"][0]["version"], &page["next"]),
        (&json!(3), &json!(3))
    );
    // An edit there keeps to an entry's size, and a label is refused: it would hide the entry
    // from some without a word in the list.
    let long = json!({ "text": "a".repeat(64 * 1024 + 1), "base_version": 3 });
    assert_eq!(
        vault("PUT", format!("/v1/files/{id}/text"), Some(long))
            .await
            .status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let op = r
        .t(
            "op-alpha",
            "PUT",
            &format!("/v1/files/{id}/labels"),
            Some(json!({ "labels": ["confidential"] })),
        )
        .await;
    op.refused(409, "entry_labels");

    // Erased there: its id, its rev and nothing else; then it is gone everywhere.
    vault("DELETE", format!("/v1/files/{id}"), None)
        .await
        .is(200);
    let page = r.changes(&ben, 3).await;
    assert_eq!(
        page["entries"],
        json!([{ "id": id, "rev": 4, "state": "erased" }])
    );
    assert_eq!(page["next"], 4);
    assert_eq!(
        r.changes(&ben, 0).await["entries"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    r.t(&lea, "GET", &uri(&e), None)
        .await
        .refused(404, "not_found");
    assert_eq!(
        titles(
            &r.t(&lea, "GET", "/v1/entries?state=all", None)
                .await
                .is(200)
        ),
        Vec::<&str>::new()
    );
    // The purge that follows keeps the row.
    r.drain().await;
    assert_eq!(r.changes(&ben, 0).await["entries"][0]["state"], "erased");

    // A document that is not an entry is not one here.
    let doc = vault(
        "POST",
        "/v1/files/documents".to_owned(),
        Some(
            json!({ "name": "notes.md", "kind": "markdown", "text": "x", "placement": "company" }),
        ),
    )
    .await
    .is(201);
    r.t(&lea, "GET", &uri(&doc), None)
        .await
        .refused(404, "not_found");
    let ask = json!({ "base_rev": 0, "title": "x" });
    r.t(&lea, "PATCH", &uri(&doc), Some(ask))
        .await
        .refused(404, "not_found");
    let mut replaces = entry("T", "x");
    replaces["replaces"] = doc["id"].clone();
    r.t(&lea, "POST", "/v1/entries", Some(replaces))
        .await
        .refused(404, "not_found");
}

#[tokio::test]
async fn no_model_reads_an_entry() {
    let r = rig();
    let f = r.workspace("alpha").await;
    let (_, session, lea) = r.person("op-alpha", "lea@example.com", false).await;
    let e = r
        .save(&lea, entry("Teumi", "Teumi is the default agent."))
        .await;
    let id = e["id"].as_str().unwrap();
    r.t(
        &lea,
        "PATCH",
        &uri(&e),
        Some(json!({ "base_rev": 1, "text": "Teumi stays." })),
    )
    .await
    .is(200);
    r.send(
        By::Session(&session),
        "PUT",
        &format!("/v1/files/{id}/text"),
        Some(json!({ "text": "Teumi stays, always.", "base_version": 2 })),
    )
    .await
    .is(200);
    let kept = r.save(&lea, entry("Idea", "Save points.")).await;
    r.t(
        &lea,
        "POST",
        &format!("{}/retire", uri(&kept)),
        Some(json!({ "base_rev": kept["rev"] })),
    )
    .await
    .is(200);
    // Everything queued, and the repair that looks for text no one has read yet.
    r.drain().await;
    let rt = r.w.rt.tenant(f.tenant).await.unwrap();
    assert_eq!(rt.repair().await.unwrap(), 0, "nothing waits to be read");
    r.drain().await;
    assert_eq!(r.w.chat.requests().len(), 0, "a model was asked");

    // The same text in an ordinary company document is read: the check above can fail.
    r.w.script_ok(extraction(vec![]));
    r.send(
        By::Session(&session),
        "POST",
        "/v1/files/documents",
        Some(json!({ "name": "a.md", "kind": "markdown", "text": "Teumi is it.", "placement": "company" })),
    )
    .await
    .is(201);
    r.drain().await;
    assert!(!r.w.chat.requests().is_empty());
}

#[tokio::test]
async fn entries_stay_in_their_workspace() {
    let r = rig();
    r.workspace("alpha").await;
    r.workspace("beta").await;
    let (_, _, lea) = r.person("op-alpha", "lea@example.com", true).await;
    let (_, _, bo) = r.person("op-beta", "bo@example.com", true).await;
    let a = r.save(&lea, entry("Alpha only", "Alpha's text.")).await;
    let b = r.save(&bo, entry("Beta only", "Beta's text.")).await;
    // Each counts for itself.
    assert_eq!((&a["rev"], &b["rev"]), (&json!(1), &json!(1)));
    // An admin of beta: nothing of alpha, and the same answer as for an id that never was.
    let never = format!("/v1/entries/{}", uuid::Uuid::new_v4());
    for (method, path, body) in [
        ("GET", String::new(), None),
        (
            "PATCH",
            String::new(),
            Some(json!({ "base_rev": 1, "title": "Taken" })),
        ),
        ("POST", "/retire".to_owned(), Some(json!({ "base_rev": 1 }))),
    ] {
        let theirs = r
            .t(&bo, method, &format!("{}{path}", uri(&a)), body.clone())
            .await;
        let nothing = r.t(&bo, method, &format!("{never}{path}"), body).await;
        theirs.refused(404, "not_found");
        assert_eq!(theirs.body, nothing.body);
    }
    let mut over = entry("Over", "x");
    over["replaces"] = a["id"].clone();
    r.t(&bo, "POST", "/v1/entries", Some(over))
        .await
        .refused(404, "not_found");
    let file = format!("/v1/files/{}", a["id"].as_str().unwrap());
    assert_eq!(
        r.t("op-beta", "GET", &file, None).await.status,
        StatusCode::NOT_FOUND
    );
    let seen = r.changes(&bo, 0).await;
    assert_eq!(titles(&seen), ["Beta only"]);
    assert_eq!(seen["workspace"]["slug"], "beta");
    assert_eq!(
        titles(&r.t(&bo, "GET", "/v1/entries?state=all", None).await.is(200)),
        ["Beta only"]
    );
    // The same id in both is two entries.
    let mut same = entry("Same id", "Beta's own.");
    same["id"] = a["id"].clone();
    r.save(&bo, same).await;
    assert_eq!(r.t(&lea, "GET", &uri(&a), None).await.is(200), a);
}

#[tokio::test]
async fn a_token_does_what_its_owner_may_and_opens_nothing_else() {
    let r = rig();
    r.workspace("alpha").await;
    let (lea_id, lea_session, lea) = r.person("op-alpha", "lea@example.com", false).await;
    let (_, _, ben) = r.person("op-alpha", "ben@example.com", false).await;
    let (boss_id, _, boss) = r.person("op-alpha", "boss@example.com", true).await;
    let e = r.save(&lea, entry("Teumi", "Lea's.")).await;

    // Another member reads it and cannot change it; an admin can, as themselves.
    let seen = r.t(&ben, "GET", &uri(&e), None).await.is(200);
    assert_eq!(
        (&seen["can_edit"], &seen["author"]["id"]),
        (&json!(false), &json!(lea_id))
    );
    let retire = format!("{}/retire", uri(&e));
    r.t(
        &ben,
        "PATCH",
        &uri(&e),
        Some(json!({ "base_rev": 1, "text": "Ben's." })),
    )
    .await
    .refused(403, "not_uploader");
    r.t(&ben, "POST", &retire, Some(json!({ "base_rev": 1 })))
        .await
        .refused(403, "not_uploader");
    let mut over = entry("Ben's instead", "x");
    over["replaces"] = e["id"].clone();
    r.t(&ben, "POST", "/v1/entries", Some(over))
        .await
        .refused(403, "not_uploader");
    let edited = r
        .t(
            &boss,
            "PATCH",
            &uri(&e),
            Some(json!({ "base_rev": 1, "title": "Teumi (edited)" })),
        )
        .await
        .is(200);
    assert_eq!(edited["author"]["id"], json!(lea_id), "the author stays");
    assert_eq!(edited["updated_by"]["id"], json!(boss_id));

    // The admin's token is not an admin session: no other route takes it.
    let file = format!("/v1/files/{}", e["id"].as_str().unwrap());
    for (method, path) in [
        ("GET", "/v1/me"),
        ("GET", "/v1/files"),
        ("DELETE", file.as_str()),
        ("GET", "/v1/members"),
        ("GET", "/v1/me/mcp-tokens"),
        ("POST", "/v1/me/mcp-tokens"),
        ("GET", "/v1/audit"),
        ("GET", "/v1/entriesx"),
        ("GET", "/v1/entries/../me"),
        ("GET", "/v1/entries/%2e%2e/me"),
    ] {
        let s = r.t(&boss, method, path, None).await.status;
        assert!(
            s == StatusCode::UNAUTHORIZED || s == StatusCode::NOT_FOUND,
            "{method} {path}: {s}"
        );
    }
    // No token, a made-up one.
    let none = Request::builder()
        .uri("/v1/entries")
        .body(Body::empty())
        .unwrap();
    let none = r.router.clone().oneshot(none).await.unwrap();
    assert_eq!(none.status(), StatusCode::UNAUTHORIZED);
    let fake = format!("ko_mcp_{}", "A".repeat(43));
    r.t(&fake, "GET", "/v1/entries", None)
        .await
        .refused(401, "unauthorized");

    // Revoked: over at once. The person's other token goes on until the person is deactivated.
    let (id, second) = r.personal(&lea_session).await;
    r.t(&second, "GET", "/v1/entries", None).await.is(200);
    let gone = r
        .send(
            By::Session(&lea_session),
            "DELETE",
            &format!("/v1/me/mcp-tokens/{id}"),
            None,
        )
        .await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    r.t(&second, "GET", "/v1/entries", None)
        .await
        .refused(401, "unauthorized");
    r.t(&lea, "GET", "/v1/entries", None).await.is(200);
    r.t(
        "op-alpha",
        "PATCH",
        &format!("/v1/members/{lea_id}"),
        Some(json!({ "active": false })),
    )
    .await
    .is(200);
    r.t(&lea, "POST", "/v1/entries", Some(entry("Late", "x")))
        .await
        .refused(401, "unauthorized");
}

#[tokio::test]
async fn an_erased_author_leaves_the_entry_and_no_name() {
    let r = rig();
    r.workspace("alpha").await;
    let (lea_id, _, lea) = r.person("op-alpha", "lea@example.com", false).await;
    let (_, _, ben) = r.person("op-alpha", "ben@example.com", false).await;
    let e = r.save(&lea, entry("Teumi", "Lea's.")).await;
    let before = r.changes(&ben, 0).await["next"].as_u64().unwrap();
    r.t(
        "op-alpha",
        "POST",
        &format!("/v1/people/{lea_id}/erase"),
        Some(json!({})),
    )
    .await
    .is(200);
    // The working copy hears of it: the same entry, with nobody's name.
    let page = r.changes(&ben, before).await;
    assert_eq!(page["entries"][0]["id"], e["id"]);
    assert_eq!(page["entries"][0]["text"], "Lea's.");
    assert_eq!(page["entries"][0]["author"], Value::Null);
    assert_eq!(page["entries"][0]["updated_by"], Value::Null);
    assert!(!page.to_string().contains(&lea_id.to_string()));
}

#[tokio::test]
async fn an_entry_counts_against_the_storage_quota_and_the_ledger_has_no_words_of_it() {
    let r = rig_on(
        WorldOptions::default(),
        Quotas {
            storage_bytes: Some(100),
            ..Quotas::default()
        },
    );
    r.workspace("alpha").await;
    let (_, _, lea) = r.person("op-alpha", "lea@example.com", false).await;
    let e = r.save(&lea, entry("Wolfram", "Molybdenum.")).await;
    r.t(
        &lea,
        "POST",
        "/v1/entries",
        Some(entry("Big", &"a".repeat(95))),
    )
    .await
    .refused(429, "quota_exceeded");
    let big = json!({ "base_rev": 1, "text": "a".repeat(95) });
    r.t(&lea, "PATCH", &uri(&e), Some(big))
        .await
        .refused(429, "quota_exceeded");
    r.t(
        &lea,
        "PATCH",
        &uri(&e),
        Some(json!({ "base_rev": 1, "title": "Wolframite" })),
    )
    .await
    .is(200);
    let ledger = r.t("op-alpha", "GET", "/v1/audit", None).await;
    assert_eq!(ledger.status, StatusCode::OK);
    let ledger = ledger.text();
    assert!(
        ledger.contains("create_entry") && ledger.contains("update_entry"),
        "{ledger}"
    );
    for word in ["Wolfram", "Molybdenum", PROJECT, lea.as_str()] {
        assert!(!ledger.contains(word), "{word}");
    }
}

// ---------------------------------------------------------------- spec 0236

fn settings(pairs: &[(&str, &str)]) -> Result<Option<WorkspaceSettings>, String> {
    let pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    WorkspaceSettings::from_lookup(&move |name| {
        pairs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    })
}

#[test]
fn the_workspace_settings_are_off_until_an_address_is_given() {
    assert_eq!(settings(&[]), Ok(None));
    assert_eq!(
        settings(&[
            ("KO_WORKSPACE_SLUG", "real"),
            ("KO_WORKSPACE_NAME", "Real"),
            ("KO_WORKSPACE_ADMIN_EMAIL", " ")
        ]),
        Ok(None)
    );
    let s = settings(&[("KO_WORKSPACE_ADMIN_EMAIL", " Jo+Real@Example.com ")])
        .unwrap()
        .unwrap();
    assert_eq!((s.slug.as_str(), s.name.as_str()), ("main", "main"));
    assert_eq!(s.admin_email, "jo+real@example.com");
    assert!(!format!("{s:?}").contains("example.com"));
    for bad in [
        vec![("KO_WORKSPACE_ADMIN_EMAIL", "jo")],
        vec![
            ("KO_WORKSPACE_ADMIN_EMAIL", "jo@example.com"),
            ("KO_WORKSPACE_SLUG", "dev"),
        ],
        vec![
            ("KO_WORKSPACE_ADMIN_EMAIL", "jo@example.com"),
            ("KO_DEV_TENANT", "acme"),
            ("KO_WORKSPACE_SLUG", "acme"),
        ],
        vec![
            ("KO_WORKSPACE_ADMIN_EMAIL", "jo@example.com"),
            ("KO_WORKSPACE_NAME", "a\nb"),
        ],
    ] {
        let e = settings(&bad).unwrap_err();
        assert!(e.contains("KO_WORKSPACE_"), "{e}");
        assert!(!e.contains("jo@"), "{e}");
    }
}

#[tokio::test]
async fn a_second_workspace_is_made_once_beside_the_first() {
    let r = rig();
    r.workspace("dev").await;
    let (_, _, sample) = r.person("op-dev", "jo@example.com", true).await;
    r.save(&sample, entry("Sample", "Sample text.")).await;
    let want = |email: &str| WorkspaceSettings {
        slug: "real".to_owned(),
        name: "Real".to_owned(),
        admin_email: email.to_owned(),
        bootstrap_slug: "dev".to_owned(),
        move_to: None,
    };
    // An address of the sample workspace is refused and nothing is made.
    let e = ensure_workspace(&r.state, &want("jo@example.com"), Utc::now())
        .await
        .unwrap_err();
    assert_eq!(e.code, "email_in_use");
    assert!(!e.message.contains("jo@"));
    assert!(r.w.rt.registry().by_slug("real").await.unwrap().is_none());

    let mine = want("jo+real@example.com");
    let made = ensure_workspace(&r.state, &mine, Utc::now()).await.unwrap();
    assert_eq!(made, WorkspaceOutcome::Created);
    let tenant = r.w.rt.registry().by_slug("real").await.unwrap().unwrap();
    assert_eq!(tenant.name, "Real");
    assert!(tenant.domains.is_empty(), "nobody joins by mail domain");
    // Every later start: there already, one admin, and a new name is kept.
    r.w.rt
        .registry()
        .set_name(tenant.id, "Renamed")
        .await
        .unwrap();
    for _ in 0..2 {
        let again = ensure_workspace(&r.state, &mine, Utc::now()).await.unwrap();
        assert_eq!(again, WorkspaceOutcome::Existing);
    }
    assert_eq!(r.w.rt.registry().list().await.unwrap().len(), 2);
    assert_eq!(
        r.w.rt
            .registry()
            .by_slug("real")
            .await
            .unwrap()
            .unwrap()
            .name,
        "Renamed"
    );

    // The admin signs in by mail like anyone, into the new workspace, and makes a token there.
    let rt = r.w.rt.tenant(tenant.id).await.unwrap();
    let view = rt
        .graph
        .view(&rt.system_ctx(), &ko_store::Ref::main())
        .await
        .unwrap();
    let people = view.records::<ko_kernel::Person>().await.unwrap();
    assert_eq!(people.len(), 1);
    let admin = people[0].value.id;
    r.dev.insert(
        "op-real",
        Identity {
            tenant: tenant.id,
            person: admin,
        },
    );
    let session = r.session("op-real", admin).await;
    let me = r
        .send(By::Session(&session), "GET", "/v1/me", None)
        .await
        .is(200);
    assert_eq!(me["tenant"]["slug"], "real");
    assert!(me["can"].as_array().unwrap().contains(&json!("admin")));
    assert_eq!(
        me["name_from_email"], true,
        "the app asks what to call them"
    );
    let (_, token) = r.personal(&session).await;
    // Empty, and separate from the sample.
    let changes = r.changes(&token, 0).await;
    assert_eq!(
        (&changes["entries"], &changes["workspace"]["slug"]),
        (&json!([]), &json!("real"))
    );
    r.save(&token, entry("Real", "Real text.")).await;
    assert_eq!(titles(&r.changes(&sample, 0).await), ["Sample"]);
    assert_eq!(titles(&r.changes(&token, 0).await), ["Real"]);
}

#[test]
fn the_move_setting_is_an_address_of_its_own() {
    let with = |to: &'static str| {
        settings(&[
            ("KO_WORKSPACE_ADMIN_EMAIL", "jo@example.com"),
            ("KO_BOOTSTRAP_ADMIN_MOVE_TO", to),
        ])
    };
    let s = with(" Jo+Sample@Example.com ").unwrap().unwrap();
    assert_eq!(s.move_to.as_deref(), Some("jo+sample@example.com"));
    assert_eq!(s.bootstrap_slug, "dev");
    assert!(!format!("{s:?}").contains("example.com"));
    assert_eq!(with(" ").unwrap().unwrap().move_to, None);
    for bad in ["jo", "JO@example.com"] {
        let e = with(bad).unwrap_err();
        assert!(e.starts_with("KO_BOOTSTRAP_ADMIN_MOVE_TO"), "{e}");
        assert!(!e.to_lowercase().contains("jo@"), "{e}");
    }
    // Without a second workspace there is nothing to free an address for.
    assert_eq!(
        settings(&[("KO_BOOTSTRAP_ADMIN_MOVE_TO", "jo+sample@example.com")]),
        Ok(None)
    );
}

const OLD: &str = "jo@example.com";
const NEW: &str = "jo+sample@example.com";

fn move_to(to: &str) -> WorkspaceSettings {
    WorkspaceSettings {
        slug: "real".to_owned(),
        name: "Real".to_owned(),
        admin_email: OLD.to_owned(),
        bootstrap_slug: "dev".to_owned(),
        move_to: Some(to.to_owned()),
    }
}

/// The people an operator of `slug` sees: (id, email, admin).
async fn members(r: &Rig, slug: &str) -> Vec<(String, String, bool)> {
    let v = r
        .t(&format!("op-{slug}"), "GET", "/v1/members", None)
        .await
        .is(200);
    v["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["id"].as_str().unwrap().to_owned(),
                m["email"].as_str().unwrap().to_owned(),
                m["admin"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// Asks for an emailed link and signs in with it: what `/v1/me` then says.
async fn sign_in_by_mail(r: &Rig, email: &str) -> Value {
    let before = r.mailer.sent().len();
    let post = |uri: &str, body: Value| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-requested-with", "ko")
            .header(header::ORIGIN, PUBLIC)
            .header(header::HOST, "ko.example")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let started = r
        .router
        .clone()
        .oneshot(post("/auth/magic/start", json!({ "email": email })))
        .await
        .unwrap();
    assert_eq!(started.status(), StatusCode::ACCEPTED);
    let mut waited = 0;
    while r.mailer.sent().len() == before {
        waited += 1;
        assert!(waited < 500, "no mail was sent");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let mail = r.mailer.sent().pop().unwrap();
    assert_eq!(mail.to, email);
    let token: String = mail
        .text
        .split("token=")
        .nth(1)
        .unwrap()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    let done = r
        .router
        .clone()
        .oneshot(post("/auth/magic/finish", json!({ "token": token })))
        .await
        .unwrap();
    assert_eq!(done.status(), StatusCode::OK);
    let session = done
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|l| l.strip_prefix("ko_session="))
        .map(|v| v.split(';').next().unwrap().to_owned())
        .unwrap();
    r.send(By::Session(&session), "GET", "/v1/me", None)
        .await
        .is(200)
}

/// Spec 0237, on whichever store `r` runs over.
async fn moved(r: Rig) {
    r.workspace("dev").await;
    let (jo, session, token) = r.person("op-dev", OLD, true).await;
    let kept = r.save(&token, entry("Sample", "Sample text.")).await;
    let thread = r
        .send(
            By::Session(&session),
            "POST",
            "/v1/threads",
            Some(json!({ "title": "Mine alone" })),
        )
        .await
        .is(201);
    let threads = r
        .send(By::Session(&session), "GET", "/v1/threads", None)
        .await
        .is(200);
    assert!(threads.to_string().contains("Mine alone"), "{thread}");
    // An uploaded file in their own Vault, which nobody else reads.
    let upload = Request::builder()
        .method("POST")
        .uri("/v1/files")
        .header(header::COOKIE, format!("ko_session={session}"))
        .header("x-requested-with", "ko")
        .header(header::ORIGIN, PUBLIC)
        .header(header::HOST, "ko.example")
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b0")
        .body(Body::from(
            [
                "--b0",
                "Content-Disposition: form-data; name=\"placement\"",
                "",
                "personal",
                "--b0",
                "Content-Disposition: form-data; name=\"file\"; filename=\"plan.txt\"",
                "Content-Type: text/plain",
                "",
                "A private plan.",
                "--b0--",
                "",
            ]
            .join("\r\n"),
        ))
        .unwrap();
    let uploaded = r.router.clone().oneshot(upload).await.unwrap();
    assert_eq!(uploaded.status(), StatusCode::CREATED);
    let uploaded = uploaded.into_body().collect().await.unwrap().to_bytes();
    let uploaded: Value = serde_json::from_slice(&uploaded).unwrap();
    let file = format!("/v1/files/{}", uploaded["id"].as_str().unwrap());
    r.drain().await;
    let file_was = r
        .send(By::Session(&session), "GET", &file, None)
        .await
        .is(200);
    assert_eq!(file_was["placement"], "personal");
    let before = members(&r, "dev").await;
    assert!(
        before.contains(&(jo.to_string(), OLD.to_owned(), true)),
        "{before:?}"
    );
    let requests = MemoryRequests::new();
    let actor = AccessActor {
        by_email: "owner@example.com".to_owned(),
        by_tenant_slug: "dev".to_owned(),
        at: Utc::now(),
    };
    let row = |id: &str, slug: &str| DevAccessRow {
        id: id.to_owned(),
        tenant_slug: slug.to_owned(),
        email: OLD.to_owned(),
        role: "engineer".to_owned(),
        monthly_runs: None,
        added_at: Utc::now(),
        updated_at: Utc::now(),
    };
    for (id, slug) in [("da_1", "dev"), ("da_2", "other")] {
        assert!(matches!(
            requests
                .access_add(row(id, slug), actor.clone())
                .await
                .unwrap(),
            AccessOutcome::Done { .. }
        ));
    }

    // A taken address is refused and nothing changes.
    r.join("op-dev", "ann@example.com", false).await;
    let e = move_bootstrap_admin(&r.state, &requests, &move_to("ann@example.com"))
        .await
        .unwrap_err();
    assert_eq!(e.code, "move_address_in_use");
    assert!(!e.message.contains('@'));
    let as_before = members(&r, "dev").await;
    assert!(
        before.iter().all(|m| as_before.contains(m)),
        "{as_before:?}"
    );
    assert!(requests.access_find("dev", OLD).await.unwrap().is_some());

    let want = move_to(NEW);
    assert!(
        move_bootstrap_admin(&r.state, &requests, &want)
            .await
            .unwrap()
    );
    // The same person: one address changed, nobody added, still the admin.
    let after = members(&r, "dev").await;
    assert_eq!(after.len(), before.len() + 1, "only Ann joined");
    assert!(after.contains(&(jo.to_string(), NEW.to_owned(), true)));
    assert!(!after.iter().any(|(_, email, _)| email == OLD));
    // Their session, token, chat and entry are as they were.
    let me = r
        .send(By::Session(&session), "GET", "/v1/me", None)
        .await
        .is(200);
    assert_eq!(me["tenant"]["slug"], "dev");
    assert!(me["can"].as_array().unwrap().contains(&json!("admin")));
    assert_eq!(
        r.send(By::Session(&session), "GET", "/v1/threads", None)
            .await
            .is(200),
        threads
    );
    assert_eq!(r.t(&token, "GET", &uri(&kept), None).await.is(200), kept);
    // So is their private file, and its text.
    assert_eq!(
        r.send(By::Session(&session), "GET", &file, None)
            .await
            .is(200),
        file_was
    );
    let text = r
        .send(By::Session(&session), "GET", &format!("{file}/text"), None)
        .await;
    assert!(text.text().contains("A private plan."), "{}", text.text());
    // What is kept by address followed, in this workspace only.
    assert!(requests.access_find("dev", OLD).await.unwrap().is_none());
    assert!(requests.access_find("dev", NEW).await.unwrap().is_some());
    assert!(requests.access_find("other", OLD).await.unwrap().is_some());

    // The address is free: the workspace is made, and later starts change nothing.
    assert_eq!(
        ensure_workspace(&r.state, &want, Utc::now()).await.unwrap(),
        WorkspaceOutcome::Created
    );
    for _ in 0..2 {
        assert!(
            !move_bootstrap_admin(&r.state, &requests, &want)
                .await
                .unwrap()
        );
        assert_eq!(
            ensure_workspace(&r.state, &want, Utc::now()).await.unwrap(),
            WorkspaceOutcome::Existing
        );
    }
    assert_eq!(members(&r, "dev").await, after);

    // Each address opens its own workspace, and the sample's content is only in the sample.
    let sample = sign_in_by_mail(&r, NEW).await;
    assert_eq!(sample["tenant"]["slug"], "dev");
    assert_eq!(sample["person"], json!(jo));
    let real = sign_in_by_mail(&r, OLD).await;
    assert_eq!(real["tenant"]["slug"], "real");
    assert_ne!(real["person"], json!(jo));

    // A workspace without an admin whose bootstrap setting still has the old address leaves it
    // where it is now.
    r.workspace("third").await;
    assert_eq!(
        bootstrap_admin(&r.state, "third", OLD).await.unwrap(),
        Bootstrap::AddressElsewhere
    );
    assert!(members(&r, "third").await.is_empty());
}

#[tokio::test]
async fn the_sample_admin_moves_to_another_address_and_keeps_everything() {
    moved(rig()).await;
}

#[tokio::test]
async fn the_sample_admin_moves_the_same_on_postgres() {
    on_postgres(moved).await;
}
