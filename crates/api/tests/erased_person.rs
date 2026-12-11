#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0189: an erased person cannot save, and a write refused because its source was erased
//! answers plainly. Routes are driven over HTTP; the graph guarantee itself is in
//! `crates/graph/tests/person_erased.rs`.

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::http::StatusCode;
use common::*;
use ko_graph::{Graph, PERSON_ERASED_TYPE};
use ko_kernel::{Label, LabelSet, Node, PersonId, TypeName};
use serde_json::json;

const BOUNDARY: &str = "XBOUNDARYX";
const UNKNOWN: &str = "00000000-0000-7000-8000-000000000000";

fn multipart(name: &str, bytes: &[u8]) -> (String, Vec<u8>) {
    let mut body = Vec::new();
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

/// The marker as `erase_person` writes it: the graph only looks for this id and type.
fn marker(person: PersonId) -> Node {
    Node {
        id: Graph::person_marker_id(person),
        ty: TypeName::new(PERSON_ERASED_TYPE),
        props: [("erased_at_ms".to_owned(), json!(0))]
            .into_iter()
            .collect(),
        labels: LabelSet::from_labels([Label::new("internal").unwrap()]),
        scopes: Default::default(),
    }
}

/// Refused as an erased person. The erase route also revokes her credentials (spec 0196), so
/// a token it could revoke answers 401; one it could not answers 403 `person_erased`.
fn is_person_erased(r: &Resp) -> bool {
    r.status == StatusCode::UNAUTHORIZED
        || (r.status == StatusCode::FORBIDDEN && r.json()["code"] == "person_erased")
}

async fn erase(w: &World, f: &Fixture, who: PersonId) -> Resp {
    w.post(
        &format!("/v1/people/{who}/erase"),
        &f.admin_token,
        json!({}),
    )
    .await
}

fn vault_world() -> World {
    World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    })
}

#[tokio::test]
async fn an_erased_person_is_refused_on_every_route_that_saves() {
    let w = vault_world();
    let f = w.tenant("acme").await;
    let (mia, mia_t) = w.member(&f, "Mia", None, &["member"]).await;
    let (_, dan_t) = w.member(&f, "Dan", None, &["member"]).await;

    // What Mia has before: a thread, an interview she started, a file.
    let thread = w
        .post("/v1/threads", &mia_t, json!({ "title": "Renewals" }))
        .await;
    assert_eq!(thread.status, StatusCode::CREATED, "{}", thread.text());
    let thread = thread.json()["id"].as_str().unwrap().to_owned();
    let iv = w
        .post(
            "/v1/interviews",
            &mia_t,
            json!({ "topic": "renewals", "mode": "text", "language": "en" }),
        )
        .await;
    assert_eq!(iv.status, StatusCode::CREATED, "{}", iv.text());
    let iv = iv.json()["id"].as_str().unwrap().to_owned();
    let (ct, body) = multipart("terms.txt", b"Acme pays net 30.");
    let file = w.post_bytes("/v1/files", &mia_t, &ct, body).await;
    assert_eq!(file.status, StatusCode::CREATED, "{}", file.text());
    let file = file.json()["id"].as_str().unwrap().to_owned();

    let done = erase(&w, &f, mia).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.text());

    // Every route family that saves for the caller: 403 `person_erased`.
    let (ct, body) = multipart("again.txt", b"Acme pays net 45.");
    let upload = w.post_bytes("/v1/files", &mia_t, &ct, body).await;
    let voice = w
        .post_bytes(
            &format!("/v1/interviews/{iv}/voice"),
            &mia_t,
            "audio/wav",
            vec![0; 16],
        )
        .await;
    let refused: Vec<(&str, Resp)> = vec![
        (
            "create interview",
            w.post(
                "/v1/interviews",
                &mia_t,
                json!({ "topic": "x", "mode": "text", "language": "en" }),
            )
            .await,
        ),
        (
            "start interview",
            w.post(&format!("/v1/interviews/{iv}/start"), &mia_t, json!({}))
                .await,
        ),
        (
            "reply",
            w.post(
                &format!("/v1/interviews/{iv}/reply"),
                &mia_t,
                json!({ "text": "ZQX-LATE" }),
            )
            .await,
        ),
        ("voice", voice),
        (
            "ask in thread",
            w.post(
                &format!("/v1/threads/{thread}/ask"),
                &mia_t,
                json!({ "message": "ZQX-LATE" }),
            )
            .await,
        ),
        (
            "save capture",
            w.post(&format!("/v1/captures/{UNKNOWN}/save"), &mia_t, json!({}))
                .await,
        ),
        (
            "correct",
            w.post(
                &format!("/v1/turns/{UNKNOWN}/corrections"),
                &mia_t,
                json!({ "claim": UNKNOWN, "correction": "ZQX-LATE" }),
            )
            .await,
        ),
        (
            "memory",
            w.post("/v1/memory", &mia_t, json!({ "text": "ZQX-LATE" }))
                .await,
        ),
        ("upload", upload),
        (
            "perception",
            w.post(
                &format!("/v1/files/{file}/perceptions"),
                &mia_t,
                json!({ "text": "ZQX-LATE" }),
            )
            .await,
        ),
        (
            "attach to interview",
            w.post(
                &format!("/v1/interviews/{iv}/attachments"),
                &mia_t,
                json!({ "item": file }),
            )
            .await,
        ),
        (
            "attach to conflict",
            w.post(
                &format!("/v1/conflicts/{UNKNOWN}/evidence"),
                &mia_t,
                json!({ "item": file }),
            )
            .await,
        ),
    ];
    for (what, r) in &refused {
        assert!(is_person_erased(r), "{what}: {} {}", r.status, r.text());
        assert!(!r.text().contains("ZQX-LATE"), "{what} echoed the text");
    }
    // MCP is refused at the door too (spec 0196: the HTTP request, before any tool runs).
    for (tool, args) in [
        (
            "propose_claim",
            json!({ "subject": UNKNOWN, "predicate": "p", "value": "v", "statement": "ZQX-LATE" }),
        ),
        ("attach_file", json!({ "id": file, "thread": thread })),
    ] {
        let res = w
            .rpc(
                &mia_t,
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": tool, "arguments": args }
                }),
            )
            .await;
        assert!(
            is_person_erased(&res),
            "{tool}: {} {}",
            res.status,
            res.text()
        );
    }

    // Nothing of hers was saved: the only sources are the ones the erase tombstoned.
    assert!(!w.history_contains(&f, "ZQX-LATE").await);
    // Spec 0196: she cannot read either (the directory entry stays, her credentials do not
    // work), and nobody else is affected.
    let me = w.get("/v1/me", &mia_t).await;
    assert!(is_person_erased(&me), "{} {}", me.status, me.text());
    let r = w
        .post("/v1/memory", &dan_t, json!({ "text": "Dan likes tea" }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let r = w
        .post(
            "/v1/interviews",
            &dan_t,
            json!({ "topic": "x", "mode": "text", "language": "en" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

#[tokio::test]
async fn a_person_erased_with_nothing_saved_is_refused_too() {
    let w = vault_world();
    let f = w.tenant("acme").await;
    let (mia, mia_t) = w.member(&f, "Mia", None, &["member"]).await;
    assert_eq!(erase(&w, &f, mia).await.status, StatusCode::OK);
    let r = w
        .post("/v1/memory", &mia_t, json!({ "text": "late" }))
        .await;
    assert!(is_person_erased(&r), "{} {}", r.status, r.text());
    // Erasing again is still fine (idempotent).
    assert_eq!(erase(&w, &f, mia).await.status, StatusCode::OK);
}

/// The early answer is not the guarantee: here the marker lands after the route's check and
/// before its commit. The commit loses the head race, begins again, and the graph refuses.
#[tokio::test]
async fn a_save_that_loses_the_race_to_the_erase_is_refused_by_the_graph() {
    let store = Arc::new(armed::Armed::new());
    let w = World::with_options(WorldOptions {
        vault: true,
        store: Some(store.clone()),
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let (mia, mia_t) = w.member(&f, "Mia", None, &["member"]).await;
    let iv = w
        .post(
            "/v1/interviews",
            &mia_t,
            json!({ "topic": "renewals", "mode": "text", "language": "en" }),
        )
        .await;
    let iv = iv.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .post(&format!("/v1/interviews/{iv}/start"), &mia_t, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    store.arm("interview reply", marker(mia));
    let r = w
        .post(
            &format!("/v1/interviews/{iv}/reply"),
            &mia_t,
            json!({ "text": "ZQX-RACE" }),
        )
        .await;
    assert_eq!(store.fired.load(Ordering::SeqCst), 1);
    assert!(is_person_erased(&r), "{} {}", r.status, r.text());
    assert!(!w.history_contains(&f, "ZQX-RACE").await);
    // The reply's source was never stored.
    let stored = w.sources(&f).await;
    assert!(stored.iter().all(|(_, a)| *a != Some(mia)), "{stored:?}");
}

/// The error mapping of every wrapper a write can come back in.
#[test]
fn the_two_refusals_map_through_every_engine_error() {
    use ko_api::ApiError;
    use ko_chat::ChatError;
    use ko_files::FilesError;
    use ko_graph::GraphError;
    use ko_interview::InterviewError;
    use ko_vault::VaultError;
    use ko_worker::RuntimeError;

    let person = PersonId::new();
    let erased = || GraphError::person_erased(person);
    let shredded = || GraphError::Vault(VaultError::Shredded);
    assert!(erased().is_person_erased() && !erased().is_source_erased());
    assert!(shredded().is_source_erased() && !shredded().is_person_erased());
    assert_eq!(erased().erased_person(), Some(person));

    let check = |e: ApiError, status: StatusCode, code: &str| {
        assert_eq!((e.status, e.code), (status, code), "{e:?}");
        // Fixed text: no id in it.
        assert!(!e.message.contains(&person.to_string()));
    };
    let forbidden = StatusCode::FORBIDDEN;
    let conflict = StatusCode::CONFLICT;
    check(erased().into(), forbidden, "person_erased");
    check(shredded().into(), conflict, "source_erased");
    check(
        ChatError::Graph(erased()).into(),
        forbidden,
        "person_erased",
    );
    check(
        ChatError::Graph(shredded()).into(),
        conflict,
        "source_erased",
    );
    check(
        InterviewError::Graph(erased()).into(),
        forbidden,
        "person_erased",
    );
    check(
        InterviewError::Graph(shredded()).into(),
        conflict,
        "source_erased",
    );
    check(
        FilesError::Graph(erased()).into(),
        forbidden,
        "person_erased",
    );
    check(
        FilesError::Graph(shredded()).into(),
        conflict,
        "source_erased",
    );
    check(
        FilesError::Vault(VaultError::Shredded).into(),
        conflict,
        "source_erased",
    );
    check(
        RuntimeError::Graph(erased()).into(),
        forbidden,
        "person_erased",
    );
    check(
        RuntimeError::Graph(shredded()).into(),
        conflict,
        "source_erased",
    );
    check(
        RuntimeError::Vault(VaultError::Shredded).into(),
        conflict,
        "source_erased",
    );
    check(
        RuntimeError::Chat(ChatError::Graph(shredded())).into(),
        conflict,
        "source_erased",
    );
    check(
        RuntimeError::Interview(InterviewError::Graph(erased())).into(),
        forbidden,
        "person_erased",
    );
    check(
        RuntimeError::Files(FilesError::Graph(shredded())).into(),
        conflict,
        "source_erased",
    );
    // Another vault failure is still a 500, and a plain head race is still a retryable 409.
    let other: ApiError = GraphError::Vault(VaultError::Corrupt).into();
    assert_eq!(other.status, StatusCode::INTERNAL_SERVER_ERROR);
    let moved: ApiError = GraphError::Store(ko_store::StoreError::HeadMoved {
        expected: "a".into(),
        actual: "b".into(),
    })
    .into();
    assert_eq!(moved.code, "head_moved");
}

// ------------------------------------------------------------------ sign-in

mod signin {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use chrono::{DateTime, Utc};
    use http_body_util::BodyExt;
    use ko_api::{ApiState, DevTokens, SESSION_COOKIE, SignIn, router};
    use ko_auth::testkit::FakeOidc;
    use ko_auth::{Clock, ManualClock, MemorySessions, OidcClient, SessionConfig};
    use ko_control::MemorySecrets;
    use ko_kernel::{Actor, PersonId, Region};
    use ko_models::{MockChat, ModelSet};
    use ko_worker::{NewTenant, Runtime};
    use serde_json::{Value, json};
    use tower::ServiceExt;

    const PUBLIC: &str = "https://ko.example";

    struct Reply {
        status: StatusCode,
        headers: axum::http::HeaderMap,
        body: Vec<u8>,
    }

    impl Reply {
        fn location(&self) -> String {
            self.headers
                .get(header::LOCATION)
                .map(|v| v.to_str().unwrap().to_owned())
                .unwrap_or_default()
        }

        fn cookie(&self, name: &str) -> Option<String> {
            self.headers
                .get_all(header::SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .find(|l| l.starts_with(&format!("{name}=")))
                .and_then(|l| l.split(';').next()?.split_once('=').map(|x| x.1.to_owned()))
                .filter(|v| !v.is_empty())
        }
    }

    struct Rig {
        clock: ManualClock,
        rt: Runtime,
        router: axum::Router,
        _fake: FakeOidc,
        tenant: ko_kernel::TenantId,
        admin: PersonId,
    }

    async fn rig() -> Rig {
        let clock = ManualClock::new(DateTime::from_timestamp(1_800_000_000, 0).unwrap());
        let rt = Runtime::in_memory(ModelSet::offline(Arc::new(MockChat::new())));
        let admin = ko_kernel::Person {
            id: PersonId::new(),
            display_name: "Admin".to_owned(),
            email: Some("admin@alpha.example".to_owned()),
            manager: None,
            locale: None,
        };
        let admin_id = admin.id;
        let t = rt
            .provision(
                NewTenant {
                    slug: "alpha".to_owned(),
                    name: "alpha".to_owned(),
                    region: Region::new("dev"),
                    domains: vec!["alpha.example".to_owned()],
                    regulated: false,
                    admin,
                },
                DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            )
            .await
            .unwrap();
        let fake = FakeOidc::start(Arc::new(clock.clone())).await;
        fake.set_identity("admin@alpha.example", "Admin", true);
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
            .with_sessions(Arc::new(sessions));
        let router = router(ApiState {
            runtime: rt.clone(),
            auth: sign_in.wrap(Some(Arc::new(DevTokens::new()))),
            worker_inline: true,
        });
        Rig {
            clock,
            rt,
            router,
            _fake: fake,
            tenant: t.id,
            admin: admin_id,
        }
    }

    impl Rig {
        async fn send(
            &self,
            method: &str,
            uri: &str,
            headers: &[(&str, String)],
            body: Option<Value>,
        ) -> Reply {
            let mut b = Request::builder().method(method).uri(uri);
            for (k, v) in headers {
                b = b.header(*k, v);
            }
            let body = match body {
                Some(v) => {
                    b = b.header("content-type", "application/json");
                    Body::from(v.to_string())
                }
                None => Body::empty(),
            };
            let response = self
                .router
                .clone()
                .oneshot(b.body(body).unwrap())
                .await
                .unwrap();
            let (status, headers) = (response.status(), response.headers().clone());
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

        /// The browser's trip through the provider; returns the callback's reply.
        async fn sign_in(&self) -> Reply {
            let login = self.send("GET", "/auth/login?return_to=/", &[], None).await;
            assert_eq!(login.status, StatusCode::FOUND);
            let ko_login = login.cookie("ko_login").expect("login cookie");
            let http = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let r = http.get(login.location()).send().await.unwrap();
            let back = reqwest::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap();
            let uri = format!("{}?{}", back.path(), back.query().unwrap());
            self.send(
                "GET",
                &uri,
                &[("cookie", format!("ko_login={ko_login}"))],
                None,
            )
            .await
        }
    }

    #[tokio::test]
    async fn an_erased_person_gets_no_new_session_and_an_old_one_cannot_save() {
        let r = rig().await;
        // Before the erase: signs in, reads, saves.
        let done = r.sign_in().await;
        assert_eq!(done.status, StatusCode::FOUND);
        let cookie = done.cookie(SESSION_COOKIE).expect("a session");
        let jar = [("cookie", format!("{SESSION_COOKIE}={cookie}"))];
        let ui = [
            ("cookie", format!("{SESSION_COOKIE}={cookie}")),
            ("x-requested-with", "ko".to_owned()),
            ("origin", PUBLIC.to_owned()),
        ];
        let saved = r
            .send(
                "POST",
                "/v1/memory",
                &ui,
                Some(json!({ "text": "likes tea" })),
            )
            .await;
        assert_eq!(
            saved.status,
            StatusCode::CREATED,
            "{}",
            String::from_utf8_lossy(&saved.body)
        );

        let rt = r.rt.tenant(r.tenant).await.unwrap();
        rt.graph
            .erase_person(&rt.ctx(Actor::System), r.admin, Utc::now())
            .await
            .unwrap();

        // Spec 0196: the session that existed is refused too, reads included ...
        let read = r.send("GET", "/v1/me", &jar, None).await;
        assert_eq!(read.status, StatusCode::FORBIDDEN);
        assert_eq!(
            serde_json::from_slice::<Value>(&read.body).unwrap()["code"],
            "person_erased"
        );
        // ... and saves nothing.
        let late = r
            .send("POST", "/v1/memory", &ui, Some(json!({ "text": "late" })))
            .await;
        assert_eq!(late.status, StatusCode::FORBIDDEN);
        let body: Value = serde_json::from_slice(&late.body).unwrap();
        assert_eq!(body["code"], "person_erased", "{body}");
        // A new sign-in is refused, and no session is opened.
        let again = r.sign_in().await;
        assert_eq!(again.status, StatusCode::FOUND);
        assert_eq!(again.location(), "/?signin_error=person_erased");
        assert!(again.cookie(SESSION_COOKIE).is_none());
        // Restored (system only), at the session clock's time: signing in works again, the
        // session from before stays dead (spec 0196).
        r.clock.advance(chrono::Duration::seconds(60));
        assert!(
            rt.graph
                .restore_person(&rt.ctx(Actor::System), r.admin, r.clock.now())
                .await
                .unwrap()
        );
        r.clock.advance(chrono::Duration::seconds(60));
        assert_eq!(
            r.send("GET", "/v1/me", &jar, None).await.status,
            StatusCode::UNAUTHORIZED
        );
        let back = r.sign_in().await;
        assert!(back.cookie(SESSION_COOKIE).is_some(), "{}", back.location());
        // The new session saves; the old cookie (`ui`) is dead and is not the one to use.
        let fresh = back.cookie(SESSION_COOKIE).unwrap();
        let ui = [
            ("cookie", format!("{SESSION_COOKIE}={fresh}")),
            ("x-requested-with", "ko".to_owned()),
            ("origin", PUBLIC.to_owned()),
        ];
        let ok = r
            .send("POST", "/v1/memory", &ui, Some(json!({ "text": "back" })))
            .await;
        assert_eq!(ok.status, StatusCode::CREATED);
    }
}

/// A store that, before the first commit whose message starts with a prefix, commits the
/// person-erased marker: the request passed its early check and then lost the head race to
/// the erase (spec 0189).
mod armed {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    use chrono::{DateTime, Utc};
    use ko_kernel::*;
    use ko_store::{
        BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
        SearchHit, Store, StoreError,
    };

    pub struct Armed {
        inner: MemoryStore,
        armed: Mutex<Option<(String, Node)>>,
        pub fired: AtomicUsize,
    }

    impl Armed {
        pub fn new() -> Self {
            Self {
                inner: MemoryStore::new(),
                armed: Mutex::new(None),
                fired: AtomicUsize::new(0),
            }
        }

        pub fn arm(&self, prefix: &str, marker: Node) {
            *self.armed.lock().unwrap() = Some((prefix.to_owned(), marker));
        }
    }

    #[async_trait::async_trait]
    impl Store for Armed {
        async fn create_graph(&self, c: &TenantCtx, m: CommitMeta) -> Result<Commit, StoreError> {
            self.inner.create_graph(c, m).await
        }
        async fn graph_exists(&self, c: &TenantCtx) -> Result<bool, StoreError> {
            self.inner.graph_exists(c).await
        }
        async fn branches(&self, c: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
            self.inner.branches(c).await
        }
        async fn create_branch(
            &self,
            c: &TenantCtx,
            n: &BranchName,
            f: &Ref,
        ) -> Result<BranchInfo, StoreError> {
            self.inner.create_branch(c, n, f).await
        }
        async fn delete_branch(&self, c: &TenantCtx, n: &BranchName) -> Result<(), StoreError> {
            self.inner.delete_branch(c, n).await
        }
        async fn resolve(&self, c: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
            self.inner.resolve(c, at).await
        }
        async fn commit(
            &self,
            c: &TenantCtx,
            b: &BranchName,
            h: Option<&CommitId>,
            ch: ChangeSet,
            m: CommitMeta,
        ) -> Result<Commit, StoreError> {
            let fire = {
                let mut armed = self.armed.lock().unwrap();
                match armed.as_ref() {
                    Some((prefix, _)) if m.message.starts_with(prefix.as_str()) => armed.take(),
                    _ => None,
                }
            };
            if let Some((_, marker)) = fire {
                // The erase's marker lands first, as a request that already passed its early
                // check commits: the head moves under it.
                let mut changes = ChangeSet::new();
                changes.put_node(marker);
                let meta = CommitMeta {
                    actor: Actor::System,
                    cause: Cause::Human,
                    message: "person erased".to_owned(),
                    derived_from: Vec::new(),
                    at: m.at,
                };
                self.inner.commit(c, b, None, changes, meta).await?;
                self.fired.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            self.inner.commit(c, b, h, ch, m).await
        }
        async fn merge(
            &self,
            c: &TenantCtx,
            s: &BranchName,
            t: &BranchName,
            r: &[MergeResolution],
            m: CommitMeta,
        ) -> Result<MergeOutcome, StoreError> {
            self.inner.merge(c, s, t, r, m).await
        }
        async fn get_commit(&self, c: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
            self.inner.get_commit(c, id).await
        }
        async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
            self.inner.log(c, at, l).await
        }
        async fn commit_at(
            &self,
            c: &TenantCtx,
            b: &BranchName,
            at: DateTime<Utc>,
        ) -> Result<Option<CommitId>, StoreError> {
            self.inner.commit_at(c, b, at).await
        }
        async fn diff(&self, c: &TenantCtx, f: &Ref, t: &Ref) -> Result<Diff, StoreError> {
            self.inner.diff(c, f, t).await
        }
        async fn get_node(
            &self,
            c: &TenantCtx,
            at: &Ref,
            id: NodeId,
        ) -> Result<Option<Node>, StoreError> {
            self.inner.get_node(c, at, id).await
        }
        async fn get_edge(
            &self,
            c: &TenantCtx,
            at: &Ref,
            id: EdgeId,
        ) -> Result<Option<Edge>, StoreError> {
            self.inner.get_edge(c, at, id).await
        }
        async fn nodes_by_type(
            &self,
            c: &TenantCtx,
            at: &Ref,
            ty: &TypeName,
        ) -> Result<Vec<Node>, StoreError> {
            self.inner.nodes_by_type(c, at, ty).await
        }
        async fn edges_from(
            &self,
            c: &TenantCtx,
            at: &Ref,
            n: NodeId,
            ty: Option<&str>,
        ) -> Result<Vec<Edge>, StoreError> {
            self.inner.edges_from(c, at, n, ty).await
        }
        async fn edges_to(
            &self,
            c: &TenantCtx,
            at: &Ref,
            n: NodeId,
            ty: Option<&str>,
        ) -> Result<Vec<Edge>, StoreError> {
            self.inner.edges_to(c, at, n, ty).await
        }
        async fn search_text(
            &self,
            c: &TenantCtx,
            at: &Ref,
            q: &str,
            t: Option<&[TypeName]>,
            l: usize,
        ) -> Result<Vec<SearchHit>, StoreError> {
            self.inner.search_text(c, at, q, t, l).await
        }
        async fn purge_history(
            &self,
            c: &TenantCtx,
            p: &ko_store::Purge,
        ) -> Result<ko_store::Purged, StoreError> {
            self.inner.purge_history(c, p).await
        }
        async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
            self.inner.redacted_commits(c).await
        }
        async fn purge_blocked(
            &self,
            c: &TenantCtx,
        ) -> Result<Option<ko_store::PurgeBlock>, StoreError> {
            self.inner.purge_blocked(c).await
        }
    }
}
