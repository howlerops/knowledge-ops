#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

//! Shared harness: an in-memory runtime with a scripted model, a fake Slack Web API on a
//! local server, and the surface driven in-process through its router.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode, header};
use axum::routing::post;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use ko_auth::{ManualClock, Secret};
use ko_kernel::*;
use ko_models::{ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, Purpose, Usage};
use ko_slack::{SlackConfig, SlackDirectory, SlackSurface, router};
use ko_store::Ref;
use ko_worker::{NewTenant, Runtime, TenantRuntime};
use serde_json::{Value, json};
use sha2::Sha256;
use tower::ServiceExt;
use url::Url;

pub const SIGNING_SECRET: &str = "shh-signing-secret-123";
pub const BOT_TOKEN: &str = "xoxb-very-secret-token";

pub fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

// ---- the fake Slack Web API ----------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Call {
    pub method: String,
    pub auth: String,
    pub body: Value,
}

#[derive(Clone)]
pub struct FakeSlack {
    pub calls: Arc<Mutex<Vec<Call>>>,
    /// When set, every call answers `{ok: false, error: <this>}`.
    pub fail: Arc<Mutex<Option<String>>>,
    /// When set, every call answers this HTTP status with an empty body.
    pub status: Arc<Mutex<Option<u16>>>,
    /// When set, `chat.delete` alone answers `{ok: false, error: <this>}`.
    pub fail_delete: Arc<Mutex<Option<String>>>,
    counter: Arc<AtomicU64>,
    /// Files Slack would serve, by name, and the `Authorization` header of each fetch.
    pub files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    pub file_fetches: Arc<Mutex<Vec<(String, String)>>>,
    pub base: Url,
}

async fn slack_file(
    State(s): State<FakeSlack>,
    Path(name): Path<String>,
    headers: axum::http::HeaderMap,
) -> (StatusCode, Vec<u8>) {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    s.file_fetches.lock().unwrap().push((name.clone(), auth));
    match s.files.lock().unwrap().get(&name) {
        Some(bytes) => (StatusCode::OK, bytes.clone()),
        None => (StatusCode::NOT_FOUND, Vec::new()),
    }
}

async fn slack_method(
    State(s): State<FakeSlack>,
    Path(method): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> (StatusCode, axum::Json<Value>) {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    s.calls.lock().unwrap().push(Call {
        method: method.clone(),
        auth,
        body: body.clone(),
    });
    if let Some(code) = *s.status.lock().unwrap() {
        return (StatusCode::from_u16(code).unwrap(), axum::Json(Value::Null));
    }
    if method == "chat.delete"
        && let Some(err) = s.fail_delete.lock().unwrap().clone()
    {
        return (
            StatusCode::OK,
            axum::Json(json!({ "ok": false, "error": err })),
        );
    }
    if let Some(err) = s.fail.lock().unwrap().clone() {
        return (
            StatusCode::OK,
            axum::Json(json!({ "ok": false, "error": err })),
        );
    }
    let n = s.counter.fetch_add(1, Ordering::SeqCst);
    let reply = match method.as_str() {
        "chat.postMessage" => json!({ "ok": true, "ts": format!("1700000100.{n:06}") }),
        "chat.update" => json!({ "ok": true, "ts": body["ts"] }),
        "conversations.open" => {
            json!({ "ok": true, "channel": { "id": format!("D{}", body["users"].as_str().unwrap_or("")) } })
        }
        _ => json!({ "ok": true }),
    };
    (StatusCode::OK, axum::Json(reply))
}

impl FakeSlack {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let fake = FakeSlack {
            calls: Arc::default(),
            fail: Arc::default(),
            status: Arc::default(),
            fail_delete: Arc::default(),
            counter: Arc::default(),
            files: Arc::default(),
            file_fetches: Arc::default(),
            base: Url::parse(&format!("http://127.0.0.1:{port}/api/")).unwrap(),
        };
        let app = Router::new()
            .route("/api/{method}", post(slack_method))
            .route("/files/{name}", axum::routing::get(slack_file))
            .with_state(fake.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        fake
    }

    /// Makes `bytes` fetchable and returns the private URL Slack would put in the event.
    pub fn serve_file(&self, name: &str, bytes: &[u8]) -> String {
        self.files
            .lock()
            .unwrap()
            .insert(name.to_owned(), bytes.to_vec());
        self.base
            .join(&format!("../files/{name}"))
            .unwrap()
            .to_string()
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    pub fn of(&self, method: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|c| c.method == method)
            .collect()
    }

    pub fn posts(&self) -> Vec<Call> {
        self.of("chat.postMessage")
    }

    pub fn updates(&self) -> Vec<Call> {
        self.of("chat.update")
    }

    /// Everything Slack was told, as one string.
    pub fn everything(&self) -> String {
        self.calls()
            .iter()
            .map(|c| c.body.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn config(&self) -> SlackConfig {
        SlackConfig {
            signing_secret: Secret::new(SIGNING_SECRET),
            bot_token: Secret::new(BOT_TOKEN),
            api_base: self.base.clone(),
        }
    }
}

// ---- the directory ---------------------------------------------------------------------------

#[derive(Default)]
pub struct Dir {
    teams: Mutex<BTreeMap<String, TenantId>>,
    users: Mutex<BTreeMap<(TenantId, String), PersonId>>,
}

#[async_trait::async_trait]
impl SlackDirectory for Dir {
    async fn tenant_for_team(&self, team_id: &str) -> Option<TenantId> {
        self.teams.lock().unwrap().get(team_id).copied()
    }

    async fn person_for_user(&self, tenant: TenantId, slack_user_id: &str) -> Option<PersonId> {
        self.users
            .lock()
            .unwrap()
            .get(&(tenant, slack_user_id.to_owned()))
            .copied()
    }
}

// ---- the scripted model ----------------------------------------------------------------------

pub struct Script {
    /// Cite the numbered statements containing this text; none matching = not answerable.
    pub cite: String,
    /// The interviewer says it is done.
    pub interview_done: bool,
    /// Reply of every skill run.
    pub skill: Value,
    /// The router returns the message unchanged as the standalone question (a model that did
    /// not resolve "it" from the history), so only the follow-up guard can supply a subject.
    pub router_echo: bool,
}

fn reply(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage::default(),
        model: "mock".into(),
    })
}

fn words(message: &str) -> Vec<String> {
    message
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(str::to_owned)
        .collect()
}

pub fn prompt_of(req: &ChatRequest) -> String {
    req.messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

fn handler(script: &Script, req: &ChatRequest) -> Result<ChatResponse, ModelError> {
    match req.purpose {
        Purpose::Router => {
            let message = req.messages[0]
                .content
                .lines()
                .find_map(|l| l.strip_prefix("Question: "))
                .unwrap_or_default()
                .to_owned();
            // Like a real router: a follow-up is rewritten with the question before it.
            let previous = req.messages[0]
                .content
                .lines()
                .rev()
                .find_map(|l| l.strip_prefix("User: "))
                .map(str::to_owned);
            let standalone = match &previous {
                Some(p) if !script.router_echo => format!("{message} ({p})"),
                _ => message.clone(),
            };
            reply(json!({
                "ack": "Looking into it.", "plan": "answer", "clarifying_question": null,
                "search_terms": words(&standalone), "types": [],
                "standalone_question": standalone, "intent": "question", "noted": null
            }))
        }
        Purpose::Answer => {
            let used: Vec<i64> = req
                .messages
                .iter()
                .flat_map(|m| m.content.lines())
                .filter(|l| l.starts_with('[') && l.contains(&script.cite))
                .filter_map(|l| l.strip_prefix('[')?.split(']').next()?.parse().ok())
                .collect();
            if used.is_empty() {
                return reply(json!({
                    "answerable": false, "answer": "", "used": [], "confidence": 0.0
                }));
            }
            let marks: Vec<String> = used.iter().map(|n| format!("[{n}]")).collect();
            reply(json!({
                "answerable": true,
                "answer": format!("Here you go {}.", marks.join(" ")),
                "used": used, "confidence": 0.9
            }))
        }
        Purpose::Interview => reply(json!({
            "message": "Tell me more.", "done": script.interview_done
        })),
        Purpose::Skill => reply(script.skill.clone()),
        Purpose::Memory => reply(json!({ "add": [], "update": [], "remove": [] })),
        Purpose::Summary => reply(json!({ "summary": "Summary" })),
        _ => Err(ModelError::Scripted("unexpected purpose".into())),
    }
}

// ---- the world -------------------------------------------------------------------------------

pub struct World {
    pub rt: Runtime,
    pub chat: Arc<MockChat>,
    pub script: Arc<Mutex<Script>>,
    pub slack: FakeSlack,
    pub clock: ManualClock,
    pub dir: Arc<Dir>,
    pub surface: SlackSurface,
    pub router: Router,
}

pub struct T {
    pub id: TenantId,
    pub admin: PersonId,
    pub rt: TenantRuntime,
}

impl World {
    pub async fn new() -> Self {
        let script = Arc::new(Mutex::new(Script {
            cite: String::new(),
            interview_done: false,
            skill: json!({ "output": "ok", "actions": [] }),
            router_echo: false,
        }));
        let s = script.clone();
        let chat =
            Arc::new(MockChat::new().with_handler(move |req| handler(&s.lock().unwrap(), req)));
        let rt = Runtime::in_memory(ModelSet::offline(chat.clone()));
        let slack = FakeSlack::start().await;
        let clock = ManualClock::new(ts());
        let dir = Arc::new(Dir::default());
        let surface = SlackSurface::new(slack.config(), rt.clone(), dir.clone())
            .with_clock(Arc::new(clock.clone()));
        let router = router(surface.clone());
        Self {
            rt,
            chat,
            script,
            slack,
            clock,
            dir,
            surface,
            router,
        }
    }

    /// A restart: a fresh surface (no memory of its own) over the same runtime, directory,
    /// clock and Slack. Anything it still knows must have been kept in the graph.
    pub fn new_surface(&mut self) {
        self.surface = SlackSurface::new(self.slack.config(), self.rt.clone(), self.dir.clone())
            .with_clock(Arc::new(self.clock.clone()));
        self.router = router(self.surface.clone());
    }

    pub fn cite(&self, text: &str) {
        self.script.lock().unwrap().cite = text.to_owned();
    }

    /// A tenant with an admin; `team` is its Slack workspace.
    pub async fn tenant(&self, slug: &str, team: &str) -> T {
        let admin = Person {
            id: PersonId::new(),
            display_name: "Ada Admin".to_owned(),
            email: None,
            manager: None,
            locale: None,
        };
        let admin_id = admin.id;
        let tenant = self
            .rt
            .provision(
                NewTenant {
                    slug: slug.to_owned(),
                    name: slug.to_owned(),
                    region: Region::new("us-east"),
                    domains: vec![format!("{slug}.example")],
                    regulated: false,
                    admin,
                },
                ts(),
            )
            .await
            .unwrap();
        self.dir
            .teams
            .lock()
            .unwrap()
            .insert(team.to_owned(), tenant.id);
        T {
            id: tenant.id,
            admin: admin_id,
            rt: self.rt.tenant(tenant.id).await.unwrap(),
        }
    }

    /// A member (managed by the admin) who is the Slack user `slack_user`.
    pub async fn member(&self, t: &T, name: &str, slack_user: &str) -> PersonId {
        let person = Person {
            id: PersonId::new(),
            display_name: name.to_owned(),
            email: None,
            manager: Some(t.admin),
            locale: None,
        };
        let id = person.id;
        t.rt.graph
            .add_person(&t.ctx(Actor::Person(t.admin)), person, &["member"], &[])
            .await
            .unwrap();
        self.dir
            .users
            .lock()
            .unwrap()
            .insert((t.id, slack_user.to_owned()), id);
        id
    }

    // ---- requests ----

    pub fn sign(&self, timestamp: i64, body: &[u8]) -> String {
        sign_with(SIGNING_SECRET, timestamp, body)
    }

    pub async fn raw(
        &self,
        path: &str,
        body: &[u8],
        content_type: &str,
        headers: &[(&str, String)],
    ) -> (StatusCode, Vec<u8>) {
        let mut req = Request::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_TYPE, content_type);
        for (k, v) in headers {
            req = req.header(*k, v.as_str());
        }
        let response = self
            .router
            .clone()
            .oneshot(req.body(Body::from(body.to_vec())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, bytes.to_vec())
    }

    /// A correctly signed request at the clock's time.
    pub async fn signed(
        &self,
        path: &str,
        body: &[u8],
        content_type: &str,
    ) -> (StatusCode, Vec<u8>) {
        let t = self.clock.now_ts();
        self.raw(
            path,
            body,
            content_type,
            &[
                ("x-slack-request-timestamp", t.to_string()),
                ("x-slack-signature", self.sign(t, body)),
            ],
        )
        .await
    }

    /// Posts an event, then waits for its handler.
    pub async fn event(&self, body: Value) -> StatusCode {
        let (status, _) = self
            .signed(
                "/slack/events",
                body.to_string().as_bytes(),
                "application/json",
            )
            .await;
        self.surface.drain().await;
        status
    }

    pub async fn command(&self, form: &[(&str, &str)]) -> (StatusCode, Value) {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let (status, bytes) = self
            .signed(
                "/slack/commands",
                body.as_bytes(),
                "application/x-www-form-urlencoded",
            )
            .await;
        self.surface.drain().await;
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    pub fn model_requests(&self) -> Vec<ChatRequest> {
        self.chat.requests()
    }

    /// Everything any model was sent from request number `mark` on.
    pub fn sent_since(&self, mark: usize) -> String {
        self.chat.requests()[mark..]
            .iter()
            .map(|r| serde_json::to_string(r).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub trait ClockExt {
    fn now_ts(&self) -> i64;
}

impl ClockExt for ManualClock {
    fn now_ts(&self) -> i64 {
        use ko_auth::Clock;
        self.now().timestamp()
    }
}

pub fn sign_with(secret: &str, timestamp: i64, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("v0:{timestamp}:").as_bytes());
    mac.update(body);
    format!("v0={}", hex::encode(mac.finalize().into_bytes()))
}

/// An `app_mention` or direct-message event payload.
#[allow(clippy::too_many_arguments)]
pub fn event(
    id: &str,
    team: &str,
    user: &str,
    channel: &str,
    text: &str,
    ts: &str,
    thread_ts: Option<&str>,
    dm: bool,
) -> Value {
    let mut ev = json!({
        "type": if dm { "message" } else { "app_mention" },
        "user": user, "channel": channel, "text": text, "ts": ts,
    });
    if dm {
        ev["channel_type"] = json!("im");
    }
    if let Some(t) = thread_ts {
        ev["thread_ts"] = json!(t);
    }
    json!({ "type": "event_callback", "team_id": team, "event_id": id, "event": ev })
}

/// A message event with files shared in it: `(name, mimetype, url, size)` each.
#[allow(clippy::too_many_arguments)]
pub fn file_event(
    id: &str,
    team: &str,
    user: &str,
    channel: &str,
    text: &str,
    ts: &str,
    dm: bool,
    files: &[(&str, &str, &str, u64)],
) -> Value {
    let mut body = event(id, team, user, channel, text, ts, None, dm);
    let list: Vec<Value> = files
        .iter()
        .map(|(name, mime, url, size)| {
            json!({
                "id": format!("F{name}"), "name": name, "mimetype": mime,
                "url_private_download": url, "size": size,
            })
        })
        .collect();
    body["event"]["files"] = json!(list);
    if dm {
        body["event"]["subtype"] = json!("file_share");
    }
    body
}

impl T {
    pub fn ctx(&self, actor: Actor) -> TenantCtx {
        self.rt.ctx(actor)
    }

    pub fn sys(&self) -> TenantCtx {
        self.rt.system_ctx()
    }

    pub async fn entity(&self, name: &str) -> NodeId {
        let node = Node {
            id: NodeId::new(),
            ty: TypeName::new("Company"),
            props: BTreeMap::from([("name".to_owned(), json!(name))]),
            labels: LabelSet::empty(),
            scopes: Default::default(),
        };
        let id = node.id;
        let mut tx = self
            .rt
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        tx.put_node(node).unwrap();
        tx.commit_at(Cause::Human, "node", Vec::new(), ts())
            .await
            .unwrap();
        id
    }

    /// A fact claim (probability 0.9) readable by everyone, or only inside `scopes`.
    pub async fn claim(
        &self,
        subject: NodeId,
        predicate: &str,
        statement: &str,
        scopes: &[ScopeId],
    ) -> ClaimId {
        let mut tx = self
            .rt
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        let src = Source {
            id: SourceId::new(),
            kind: SourceKind::Other("test".into()),
            uri: None,
            content: SourceContent::Inline {
                text: "x".into(),
                language: "en".into(),
            },
            author: None,
            captured_at: ts(),
        };
        let sid = tx.add_source(Record::new(src)).unwrap();
        let id = tx
            .assert_claim(
                Claim {
                    id: ClaimId::new(),
                    subject,
                    predicate: predicate.into(),
                    object: ClaimObject::Value(json!(statement)),
                    statement: statement.into(),
                    kind: ClaimKind::Fact,
                    status: ClaimStatus::Active,
                    belief: LogOdds::from_probability(0.9),
                    confidential: false,
                    asserted_at: ts(),
                },
                &[sid],
                None,
                scopes,
            )
            .unwrap();
        tx.commit_at(Cause::Human, "claim", Vec::new(), ts())
            .await
            .unwrap();
        id
    }

    pub async fn private_scope(&self, p: PersonId) -> ScopeId {
        let v = self.rt.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        v.scope_for(&ScopeKind::PersonPrivate(p)).unwrap()
    }

    pub async fn open_conflict(&self, claims: Vec<ClaimId>, owner: Option<PersonId>) {
        let mut tx = self
            .rt
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        tx.put(Record::new(Conflict {
            id: ConflictId::new(),
            claims,
            status: ConflictStatus::Open,
            owner,
            summary: "renewal month".into(),
            resolution: None,
            opened_at: ts(),
        }))
        .unwrap();
        tx.commit_at(Cause::Human, "conflict", Vec::new(), ts())
            .await
            .unwrap();
    }

    pub async fn all<K: KernelType>(&self) -> Vec<Record<K>> {
        ko_store::records_of::<K>(
            &*self.rt.graph.system_store(&self.sys()).unwrap(),
            &self.sys(),
            &Ref::main(),
        )
        .await
        .unwrap()
    }

    pub async fn head(&self) -> CommitId {
        self.rt
            .graph
            .system_store(&self.sys())
            .unwrap()
            .resolve(&self.sys(), &Ref::main())
            .await
            .unwrap()
    }
}
