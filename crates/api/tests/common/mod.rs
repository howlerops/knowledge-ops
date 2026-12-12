#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

//! Shared harness: an in-memory runtime with a scripted model, driven through the router
//! in-process (no sockets).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
use ko_api::{ApiExtras, ApiState, DevTokens, Identity, Quotas, router_with};
use ko_connectors::{Connector, ConnectorError, ExternalItem, Page};
use ko_control::{HostPolicy, MemoryMeter, MemoryRegistry, MemorySecrets, Tenant};
use ko_kernel::{Person, PersonId, Region, TenantId};
use ko_models::{ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, Purpose, Usage};
use ko_policy::PolicySet;
use ko_store::MemoryStore;
use ko_worker::{
    ConnectorSource, FixedModels, Job, JobQueue, MemoryQueue, NewTenant, NoConnectors, QueueError,
    QueuedJob, Runtime, RuntimeError, RuntimeParts, TenantModels,
};
use serde_json::{Value, json};
use tower::ServiceExt;

pub fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

pub type Script = Arc<Mutex<VecDeque<Result<Value, String>>>>;

/// A test's own model behaviour, consulted before the defaults: `Some` replaces the reply.
pub type Hook =
    Arc<Mutex<Option<Box<dyn Fn(&ChatRequest) -> Option<Result<Value, String>> + Send>>>>;

pub struct World {
    pub rt: Runtime,
    pub tokens: DevTokens,
    pub router: Router,
    pub chat: Arc<MockChat>,
    /// Scripted extraction replies, popped in order.
    pub script: Script,
    /// Ontology proposal reply.
    pub ontology_reply: Arc<Mutex<Option<Value>>>,
    /// When set, the next Answer call blocks until the sender fires or is dropped.
    pub answer_gate: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
    /// When true, Answer calls fail.
    pub answer_fails: Arc<Mutex<bool>>,
    /// See [`Hook`].
    pub hook: Hook,
    /// How far the clock of the connection-test rate limit has been moved (see [`World::advance`]).
    pub clock_offset: Arc<Mutex<std::time::Duration>>,
    /// While true, the job queue refuses every job (see [`FlakyQueue`]).
    pub queue_down: Arc<std::sync::atomic::AtomicBool>,
    /// The mounted Slack surface (with `WorldOptions::slack`), to wait for its handlers.
    pub slack_surface: Option<ko_slack::SlackSurface>,
}

/// What a test asks of the world beyond the defaults.
#[derive(Default)]
pub struct WorldOptions {
    /// Seal sources in an in-memory vault, so erasure works.
    pub vault: bool,
    /// Speech providers (the fake speech server) for voice interviews.
    pub speech: Option<String>,
    pub quotas: Quotas,
    pub connectors: Vec<Arc<dyn Connector>>,
    pub policy: HostPolicy,
    /// Mount the Slack routes (signing secret [`SLACK_SECRET`]).
    pub slack: bool,
    /// Nobody runs the queue unless the test does (`worker_inline` false).
    pub manual_worker: bool,
    /// With `slack`: the base URL of a fake Slack Web API the bot token is sent to. Without
    /// it the surface points at an address that never answers.
    pub slack_api: Option<url::Url>,
    /// The store under the runtime (spec 0085); an in-memory one when `None`.
    pub store: Option<Arc<dyn ko_store::Store>>,
    /// The tenant registry (spec 0121); a memory one when `None`. Sharing one between two worlds
    /// stands for a registry that outlives the process.
    pub registry: Option<Arc<dyn ko_control::TenantRegistry>>,
    /// The job queue (spec 0121); a memory queue (that can be told to refuse) when `None`.
    pub queue: Option<Arc<dyn JobQueue>>,
    /// The vault (spec 0121); with `vault` true and none given, an in-memory one. Sharing one
    /// between two worlds stands for a vault directory that outlives the process.
    pub vault_given: Option<Arc<ko_vault::Vault>>,
    /// The text index the runtime searches through (spec 0143); a fresh in-memory one when
    /// `None`, so the test world has the text index on.
    pub text_index: Option<Arc<dyn ko_index::TextIndex>>,
    /// No text index: search goes to the store. For a test that waits by yielding alone
    /// (`until_unfinished_is_empty`), which cannot wait for the index's blocking thread.
    pub without_text_index: bool,
    /// With `speech`: the fake speech server stands for a vendor's service (not self-hosted), so
    /// a regulated tenant may not use it (spec 0213).
    pub speech_vendor: bool,
}

trait TextIndexExt {
    fn with_text_index_unless(self, off: bool, index: Option<Arc<dyn ko_index::TextIndex>>)
    -> Self;
}

impl TextIndexExt for Runtime {
    fn with_text_index_unless(
        self,
        off: bool,
        index: Option<Arc<dyn ko_index::TextIndex>>,
    ) -> Self {
        if off {
            return self;
        }
        self.with_text_index(
            index.unwrap_or_else(|| Arc::new(ko_index::TantivyTextIndex::in_memory())),
        )
    }
}

pub const SLACK_SECRET: &str = "slack-signing-secret-for-tests";

/// A queue that can be told to refuse jobs, like a database that went away.
pub struct FlakyQueue {
    inner: MemoryQueue,
    down: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl JobQueue for FlakyQueue {
    async fn enqueue(&self, job: Job) -> Result<u64, QueueError> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(QueueError::Unavailable("connection refused".to_owned()));
        }
        self.inner.enqueue(job).await
    }
    async fn next(&self) -> Option<QueuedJob> {
        self.inner.next().await
    }
    async fn done(&self, id: u64) {
        self.inner.done(id).await
    }
    async fn failed(&self, id: u64, error: String) {
        self.inner.failed(id, error).await
    }
    async fn dead(&self) -> Vec<(QueuedJob, String)> {
        self.inner.dead().await
    }
    async fn pending(&self) -> usize {
        self.inner.pending().await
    }
    async fn unfinished(&self) -> Vec<QueuedJob> {
        self.inner.unfinished().await
    }
    async fn has_unfinished(&self, tenant: ko_kernel::TenantId) -> bool {
        self.inner.has_unfinished(tenant).await
    }
}

/// A scripted judge that agrees with the structural rule: a candidate the detector marked as
/// "same subject and attribute, different value" contradicts; everything else is left alone.
fn conflict_verdicts(req: &ko_models::ChatRequest) -> Value {
    let results: Vec<Value> = req
        .messages
        .iter()
        .flat_map(|m| m.content.lines())
        .filter(|l| l.contains(ko_conflict::STRUCTURAL_HINT))
        .filter_map(|l| l.strip_prefix('[')?.split_once(']')?.0.parse::<i64>().ok())
        .map(|i| json!({ "index": i, "relation": "contradicts", "explanation": "scripted" }))
        .collect();
    json!({ "results": results })
}

fn reply(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage {
            input_tokens: 10,
            output_tokens: 5,
        },
        model: "mock".into(),
    })
}

fn prompt(req: &ChatRequest) -> String {
    req.messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a model would see as reference data in a skill prompt, echoed back as its output.
fn skill_output(req: &ChatRequest) -> Value {
    let p = prompt(req);
    let mut out = Vec::new();
    let mut inside = false;
    for line in p.lines() {
        if line.starts_with("<reference_data") {
            inside = true;
        } else if line.starts_with("</reference_data>") {
            inside = false;
        } else if inside {
            out.push(line.to_owned());
        }
    }
    json!({ "output": out.join("\n"), "actions": [] })
}

/// The same connectors for every tenant.
pub struct AllTenants(pub Vec<Arc<dyn Connector>>);

#[async_trait::async_trait]
impl ConnectorSource for AllTenants {
    async fn connectors_for(
        &self,
        _tenant: &Tenant,
    ) -> Result<Vec<Arc<dyn Connector>>, RuntimeError> {
        Ok(self.0.clone())
    }
}

/// A connector replaying pages by cursor: the cursor is the index of the next page.
pub struct PagedConnector {
    name: &'static str,
    pages: Vec<Page>,
    pub secret: &'static str,
}

impl PagedConnector {
    pub fn new(name: &'static str, pages: Vec<Page>) -> Arc<Self> {
        Arc::new(Self {
            name,
            pages,
            secret: "ghp_SUPER_SECRET_TOKEN",
        })
    }
}

impl std::fmt::Debug for PagedConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PagedConnector(..)")
    }
}

#[async_trait::async_trait]
impl Connector for PagedConnector {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError> {
        let index: usize = cursor.and_then(|c| c.parse().ok()).unwrap_or(0);
        Ok(self.pages.get(index).cloned().unwrap_or(Page {
            items: Vec::new(),
            next_cursor: None,
            done: true,
        }))
    }
}

pub fn issue(id: &str, text: &str, restricted: bool, deleted: bool) -> ExternalItem {
    ExternalItem {
        external_id: id.to_owned(),
        kind: ko_kernel::SourceKind::Issue,
        title: Some(format!("issue {id}")),
        uri: None,
        text: text.to_owned(),
        language: "en".to_owned(),
        author_email: None,
        updated_at: ts(),
        container: None,
        restricted,
        deleted,
    }
}

const STOP: &[&str] = &[
    "what", "are", "the", "is", "of", "does", "how", "who", "which", "and", "for",
];

/// Search terms a router would pick: the question's content words.
fn terms(question: &str) -> Vec<String> {
    question
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| w.len() >= 3 && !STOP.contains(&w.as_str()))
        .collect()
}

/// A model that answers from the numbered statements it was given, like a real one would.
pub fn answer(req: &ChatRequest) -> Value {
    let p = prompt(req);
    let mut numbered: Vec<(i64, String)> = Vec::new();
    for line in p.lines() {
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some((n, tail)) = rest.split_once("] (") else {
            continue;
        };
        let Ok(n) = n.parse::<i64>() else { continue };
        let Some((_, statement)) = tail.split_once(") ") else {
            continue;
        };
        numbered.push((n, statement.to_owned()));
    }
    // Like a real model: only statements that bear on the question are answers.
    let question = p
        .lines()
        .find_map(|l| l.strip_prefix("Question: "))
        .unwrap_or_default()
        .to_owned();
    let wanted: Vec<String> = terms(&question)
        .into_iter()
        .filter(|t| t != "acme")
        .map(|t| t.chars().take(3).collect())
        .collect();
    numbered.retain(|(_, s)| {
        let s = s.to_lowercase();
        wanted.iter().any(|t| s.contains(t.as_str()))
    });
    let used: Vec<i64> = numbered.iter().map(|(n, _)| *n).collect();
    let disagreement = p.contains("Open disagreements:");
    let text = if numbered.is_empty() {
        "I do not know.".to_owned()
    } else if disagreement {
        let sides: Vec<String> = numbered.iter().map(|(n, s)| format!("{s} [{n}]")).collect();
        format!("Sources disagree: {}", sides.join(" versus "))
    } else {
        let sides: Vec<String> = numbered.iter().map(|(n, s)| format!("{s} [{n}]")).collect();
        sides.join(" ")
    };
    json!({
        "answerable": !numbered.is_empty(), "answer": text, "used": used, "confidence": 0.9
    })
}

impl World {
    pub fn new() -> Self {
        Self::with_connectors(Vec::new())
    }

    pub fn with_connectors(connectors: Vec<Arc<dyn Connector>>) -> Self {
        Self::with_options(WorldOptions {
            connectors,
            ..WorldOptions::default()
        })
    }

    /// Like [`World::new`] with the operator's rule for private model hosts given
    /// (`KO_ALLOW_PRIVATE_MODEL_HOSTS`).
    pub fn with_host_policy(policy: HostPolicy) -> Self {
        Self::with_options(WorldOptions {
            policy,
            ..WorldOptions::default()
        })
    }

    pub fn with_options(options: WorldOptions) -> Self {
        Self::build(options)
    }

    fn build(options: WorldOptions) -> Self {
        let WorldOptions {
            vault,
            speech,
            quotas,
            connectors,
            policy,
            slack,
            manual_worker,
            slack_api,
            store,
            registry: given_registry,
            queue: given_queue,
            vault_given,
            text_index,
            without_text_index,
            speech_vendor,
        } = options;
        let script: Script = Arc::default();
        let queue_script = script.clone();
        let ontology_reply: Arc<Mutex<Option<Value>>> = Arc::default();
        let ont = ontology_reply.clone();
        let answer_gate: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>> = Arc::default();
        let gate = answer_gate.clone();
        let answer_fails: Arc<Mutex<bool>> = Arc::default();
        let fails = answer_fails.clone();
        let default_reply = move |req: &ChatRequest| match req.purpose {
            Purpose::Extraction => match queue_script.lock().unwrap().pop_front() {
                Some(Ok(v)) => reply(v),
                Some(Err(m)) => Err(ModelError::Scripted(m)),
                None => Err(ModelError::Scripted("no extraction reply queued".into())),
            },
            Purpose::ConflictCheck => reply(conflict_verdicts(req)),
            Purpose::Summary => reply(json!({ "summary": "Summary [1]" })),
            Purpose::Interview => reply(json!({ "message": "Tell me more.", "done": false })),
            Purpose::Router => {
                let p = prompt(req);
                let question = p
                    .lines()
                    .find_map(|l| l.strip_prefix("Question: "))
                    .unwrap_or_default()
                    .to_owned();
                reply(json!({
                    "ack": "Looking into it.", "plan": "answer", "clarifying_question": null,
                    "search_terms": terms(&question), "types": [],
                    "standalone_question": "", "intent": "question", "noted": null
                }))
            }
            Purpose::Answer => {
                let rx = gate.lock().unwrap().take();
                if let Some(rx) = rx {
                    let _ = rx.recv();
                }
                if *fails.lock().unwrap() {
                    return Err(ModelError::Scripted("secret provider detail".into()));
                }
                reply(answer(req))
            }
            Purpose::Memory => reply(json!({ "add": [], "update": [], "remove": [] })),
            Purpose::Skill => reply(skill_output(req)),
            Purpose::Ontology => match ont.lock().unwrap().clone() {
                Some(v) => reply(v),
                None => Err(ModelError::Scripted("no ontology reply".into())),
            },
        };
        let hook: Hook = Arc::default();
        let hook_in = hook.clone();
        let chat = Arc::new(MockChat::new().with_handler(move |req| {
            if let Some(h) = hook_in.lock().unwrap().as_ref()
                && let Some(r) = h(req)
            {
                return match r {
                    Ok(v) => reply(v),
                    Err(m) => Err(ModelError::Scripted(m)),
                };
            }
            default_reply(req)
        }));
        let registry: Arc<dyn ko_control::TenantRegistry> =
            given_registry.unwrap_or_else(|| Arc::new(MemoryRegistry::new()));
        let clock_base = std::time::Instant::now();
        let clock_offset: Arc<Mutex<std::time::Duration>> = Arc::default();
        let offset = clock_offset.clone();
        // Every tenant without a setting of its own uses the scripted chat model; the connection
        // test's rate limit reads a clock the tests move by hand (no sleeping).
        let mut default_models = ModelSet::offline(chat.clone());
        if let Some(base) = &speech {
            default_models.stt = Some(Arc::new(
                ko_models::OpenAiCompatStt::new(base.clone(), None, "whisper-1")
                    .self_hosted(!speech_vendor),
            ));
            default_models.tts = Some(Arc::new(
                ko_models::OpenAiCompatTts::new(base.clone(), None, "tts-1").self_hosted(true),
            ));
        }
        let models = TenantModels::new(
            Arc::new(FixedModels(default_models)),
            registry.clone(),
            Arc::new(MemorySecrets::new()),
        )
        .with_host_policy(policy)
        .with_clock(move || clock_base + *offset.lock().unwrap());
        let queue_down: Arc<std::sync::atomic::AtomicBool> = Arc::default();
        let rt = Runtime::new(RuntimeParts {
            store: store.unwrap_or_else(|| Arc::new(MemoryStore::new())),
            registry,
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(models),
            queue: given_queue.unwrap_or_else(|| {
                Arc::new(FlakyQueue {
                    inner: MemoryQueue::new(),
                    down: queue_down.clone(),
                })
            }),
            policies: PolicySet::default_policies(),
            connectors: if connectors.is_empty() {
                Arc::new(NoConnectors)
            } else {
                Arc::new(AllTenants(connectors))
            },
            actions: ko_skills::ActionRegistry::new(),
            allowed_actions: Default::default(),
            vault: vault_given.or_else(|| vault.then(|| Arc::new(ko_vault::Vault::in_memory()))),
            index: None,
        })
        .with_text_index_unless(without_text_index, text_index)
        .with_job_retry(ko_worker::JobRetry {
            // Tests never sleep between attempts of a failed job.
            base_delay: std::time::Duration::ZERO,
            max_delay: std::time::Duration::ZERO,
            ..ko_worker::JobRetry::default()
        })
        .with_chat_retry(ko_worker::ChatRetry {
            // Tests never sleep: retries are instant and the jitter is seeded.
            sleeper: Some(Arc::new(|_| Box::pin(async {}))),
            seed: Some(1),
            ..ko_worker::ChatRetry::default()
        });
        let tokens = DevTokens::new();
        let slack_surface = slack.then(|| {
            ko_slack::SlackSurface::new(
                ko_slack::SlackConfig {
                    signing_secret: ko_auth::Secret::new(SLACK_SECRET),
                    bot_token: ko_auth::Secret::new("xoxb-test-token"),
                    // Without a fake Slack nothing reaches it: this address never answers.
                    api_base: slack_api
                        .clone()
                        .unwrap_or_else(|| url::Url::parse("http://127.0.0.1:9/").unwrap()),
                },
                rt.clone(),
                Arc::new(ko_api::ApiSlackDirectory::new(rt.clone())),
            )
        });
        let router = router_with(
            ApiState {
                runtime: rt.clone(),
                auth: Arc::new(tokens.clone()),
                worker_inline: !manual_worker,
            },
            ApiExtras {
                quotas,
                slack: slack_surface.clone(),
                ..ApiExtras::default()
            },
        );
        Self {
            rt,
            tokens,
            router,
            chat,
            script,
            ontology_reply,
            answer_gate,
            answer_fails,
            hook,
            clock_offset,
            queue_down,
            slack_surface,
        }
    }

    /// Moves the clock the model-test rate limit reads forward.
    pub fn advance(&self, by: std::time::Duration) {
        *self.clock_offset.lock().unwrap() += by;
    }

    pub fn script_ok(&self, v: Value) {
        self.script.lock().unwrap().push_back(Ok(v));
    }

    /// Provisions a tenant with an admin (token `admin-<slug>`) and the Company ontology
    /// (set directly; the m1 demo goes through the proposal flow instead).
    pub async fn tenant(&self, slug: &str) -> Fixture {
        let f = self.bare_tenant(slug).await;
        self.set_company_ontology(&f).await;
        f
    }

    /// Provisions a tenant with an admin and an empty ontology.
    pub async fn bare_tenant(&self, slug: &str) -> Fixture {
        self.provision_tenant(slug, false).await
    }

    /// A regulated tenant (see `ModelSet::validate`) with an admin and an empty ontology.
    pub async fn regulated_tenant(&self, slug: &str) -> Fixture {
        self.provision_tenant(slug, true).await
    }

    async fn provision_tenant(&self, slug: &str, regulated: bool) -> Fixture {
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
                    regulated,
                    admin,
                },
                ts(),
            )
            .await
            .unwrap();
        let token = format!("admin-{slug}");
        self.tokens.insert(
            &token,
            Identity {
                tenant: tenant.id,
                person: admin_id,
            },
        );
        Fixture {
            tenant: tenant.id,
            slug: slug.to_owned(),
            admin: admin_id,
            admin_token: token,
        }
    }

    /// Adds a member managed by `manager` (the admin by default); returns (id, token).
    pub async fn member(
        &self,
        f: &Fixture,
        name: &str,
        manager: Option<PersonId>,
        roles: &[&str],
    ) -> (PersonId, String) {
        let rt = self.rt.tenant(f.tenant).await.unwrap();
        let person = Person {
            id: PersonId::new(),
            display_name: name.to_owned(),
            email: None,
            manager: Some(manager.unwrap_or(f.admin)),
            locale: None,
        };
        let id = person.id;
        let admin_ctx = rt.ctx(ko_kernel::Actor::Person(f.admin));
        rt.graph
            .add_person(&admin_ctx, person, roles, &[])
            .await
            .unwrap();
        let token = format!("{}-{}", name.to_lowercase(), f.slug);
        self.tokens.insert(
            &token,
            Identity {
                tenant: f.tenant,
                person: id,
            },
        );
        (id, token)
    }

    pub async fn set_company_ontology(&self, f: &Fixture) {
        use ko_kernel::{Actor, BranchName, Cause, CommitMeta};
        use ko_ontology::{Ontology, PropDef, PropKind, TypeDef};
        use ko_store::Ref;
        let rt = self.rt.tenant(f.tenant).await.unwrap();
        let ctx = rt.system_ctx();
        let store = rt.graph.system_store(&ctx).unwrap();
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
        let cs = ko_ontology::changes_to(&*store, &ctx, &BranchName::main(), &target)
            .await
            .unwrap();
        let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
        store
            .commit(
                &ctx,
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

    /// A tenant-scoped source (not in anyone's personal scope) ingested straight away, so
    /// the claims it yields are readable and resolvable by everyone entitled to the tenant.
    pub async fn tenant_claim(&self, f: &Fixture, author: PersonId, text: &str, claim: Value) {
        self.tenant_extraction(f, author, text, extraction(vec![claim]))
            .await;
    }

    /// [`World::tenant_claim`] with the whole extraction reply given (other entities).
    pub async fn tenant_extraction(&self, f: &Fixture, author: PersonId, text: &str, reply: Value) {
        use ko_kernel::{
            Actor, BranchName, Cause, Record, ScopeKind, Source, SourceContent, SourceId,
            SourceKind,
        };
        use ko_store::Ref;
        use ko_worker::{Job, Worker};
        let rt = self.rt.tenant(f.tenant).await.unwrap();
        let sys = rt.ctx(Actor::System);
        let view = rt.graph.view(&sys, &Ref::main()).await.unwrap();
        let scope = view.scope_for(&ScopeKind::Tenant).unwrap();
        let mut tx = rt.graph.tx(&sys, &BranchName::main()).await.unwrap();
        let id = tx
            .add_source(
                Record::new(Source {
                    id: SourceId::new(),
                    kind: SourceKind::Message,
                    uri: None,
                    content: SourceContent::Inline {
                        text: text.to_owned(),
                        language: "en".to_owned(),
                    },
                    author: Some(author),
                    captured_at: ts(),
                })
                .with_scope(scope),
            )
            .unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), ts())
            .await
            .unwrap();
        self.script_ok(reply);
        self.rt
            .queue()
            .enqueue(Job::Ingest {
                tenant: f.tenant,
                sources: vec![id],
                cause: Cause::Human,
            })
            .await
            .unwrap();
        Worker::new(self.rt.clone()).run_until_idle(ts()).await;
    }

    pub async fn send(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Resp {
        let response = self.raw(method, uri, token, body, &[]).await;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        Resp {
            status,
            headers,
            body: bytes.to_vec(),
        }
    }

    pub async fn raw(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
        extra: &[(&str, &str)],
    ) -> axum::response::Response {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let req = match body {
            Some(b) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string()))
                .unwrap(),
            None => req.body(Body::empty()).unwrap(),
        };
        self.router.clone().oneshot(req).await.unwrap()
    }

    /// A request whose body is raw bytes with the given content type.
    pub async fn post_bytes(
        &self,
        uri: &str,
        token: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Resp {
        let req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body))
            .unwrap();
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

    pub async fn put(&self, uri: &str, token: &str, body: Value) -> Resp {
        self.send(Method::PUT, uri, Some(token), Some(body)).await
    }

    pub async fn delete(&self, uri: &str, token: &str) -> Resp {
        self.send(Method::DELETE, uri, Some(token), None).await
    }

    pub async fn get(&self, uri: &str, token: &str) -> Resp {
        self.send(Method::GET, uri, Some(token), None).await
    }

    pub async fn post(&self, uri: &str, token: &str, body: Value) -> Resp {
        self.send(Method::POST, uri, Some(token), Some(body)).await
    }

    /// POST /mcp with a JSON-RPC body.
    pub async fn rpc(&self, token: &str, body: Value) -> Resp {
        self.post("/mcp", token, body).await
    }

    /// Calls an MCP tool and returns the JSON-RPC `result`.
    pub async fn tool(&self, token: &str, name: &str, args: Value) -> Value {
        self.tool_with(token, name, args, &[]).await
    }

    pub async fn tool_with(
        &self,
        token: &str,
        name: &str,
        args: Value,
        headers: &[(&str, &str)],
    ) -> Value {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let response = self
            .raw(Method::POST, "/mcp", Some(token), Some(body), headers)
            .await;
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(v.get("error").is_none(), "{v}");
        v["result"].clone()
    }

    /// POST /v1/ask and parse the whole stream.
    pub async fn ask(&self, token: &str, question: &str) -> Vec<(String, Value)> {
        let r = self
            .post("/v1/ask", token, json!({ "question": question }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        assert!(
            r.headers[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/event-stream")
        );
        parse_sse(&r.text())
    }

    /// Runs one interview over HTTP: create, start, reply (per `(text, confidential)`), and
    /// complete. The extraction reply must be scripted by the caller first.
    pub async fn interview(&self, token: &str, topic: &str, replies: &[(&str, bool)]) -> String {
        let r = self
            .post(
                "/v1/interviews",
                token,
                json!({ "topic": topic, "mode": "text", "language": "en" }),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        let id = r.json()["id"].as_str().unwrap().to_owned();
        let r = self
            .post(&format!("/v1/interviews/{id}/start"), token, json!({}))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        for (text, confidential) in replies {
            let r = self
                .post(
                    &format!("/v1/interviews/{id}/reply?wait=25"),
                    token,
                    json!({ "text": text, "language": "en", "confidential": confidential }),
                )
                .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        }
        let r = self
            .post(
                &format!("/v1/interviews/{id}/complete?wait=25"),
                token,
                json!({}),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        id
    }
}

pub struct Fixture {
    pub tenant: TenantId,
    pub slug: String,
    pub admin: PersonId,
    pub admin_token: String,
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: axum::http::HeaderMap,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.text()))
    }
}

/// Parses an SSE body into `(event, data)` pairs. Comment lines (keep-alives) are ignored.
pub fn parse_sse(body: &str) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for block in body.split("\n\n") {
        let mut event = None;
        let mut data = Vec::new();
        for line in block.lines() {
            if let Some(e) = line.strip_prefix("event:") {
                event = Some(e.trim().to_owned());
            } else if let Some(d) = line.strip_prefix("data:") {
                data.push(d.strip_prefix(' ').unwrap_or(d).to_owned());
            }
        }
        if let Some(e) = event {
            let d = data.join("\n");
            out.push((e, serde_json::from_str(&d).unwrap_or(Value::Null)));
        }
    }
    out
}

pub fn names(events: &[(String, Value)]) -> Vec<&str> {
    events.iter().map(|(e, _)| e.as_str()).collect()
}

/// One entity and claims about it, as an extraction reply.
pub fn extraction(claims: Vec<Value>) -> Value {
    json!({
        "entities": [{ "ref": "acme", "type": "Company", "name": "Acme", "props": {} }],
        "claims": claims, "questions": []
    })
}

pub fn claim(predicate: &str, object: &str, statement: &str) -> Value {
    json!({
        "subject": "acme", "predicate": predicate, "object_ref": null,
        "object_value": object, "statement": statement, "kind": "fact", "source": 1
    })
}

// ---------------------------------------------------------------- a fake model provider

/// What the fake provider does with the next request.
#[derive(Clone, Debug, PartialEq)]
pub enum FakeMode {
    /// A working OpenAI-compatible service: answers the connection test and the engine's own
    /// calls (router, answer, memory, summary) from the scripted model.
    Working,
    /// An HTTP error whose body echoes the bearer token it received, like a careless service.
    Status(u16),
    /// A 200 whose message content is not JSON.
    NotJson,
    /// A 200 without a message.
    NoMessage,
    /// A 200 whose JSON reply does not have the requested field.
    WrongShape,
}

/// What the fake provider saw.
#[derive(Clone, Debug)]
pub struct Seen {
    pub path: String,
    /// The `Authorization` header, as received.
    pub authorization: Option<String>,
    pub body: Value,
}

struct FakeShared {
    mode: Mutex<FakeMode>,
    seen: Mutex<Vec<Seen>>,
    /// Consulted before the defaults, like [`Hook`], with the request as the engine made it.
    hook: Mutex<Option<FakeHook>>,
}

type FakeHook = Box<dyn Fn(&ChatRequest) -> Option<Result<Value, String>> + Send>;

/// An OpenAI-compatible service in this process, bound to 127.0.0.1 on a free port. For the
/// model-settings tests and `ko-server-scripted`; it never leaves the machine.
pub struct FakeProvider {
    pub base_url: String,
    shared: Arc<FakeShared>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn required_of(body: &Value) -> Vec<String> {
    body.pointer("/response_format/json_schema/schema/required")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The engine's request as the OpenAI body carried it (the purpose is read off the schema).
fn chat_request_of(body: &Value) -> ChatRequest {
    let required = required_of(body);
    let has = |k: &str| required.iter().any(|r| r == k);
    let purpose = if has("ack") {
        Purpose::Router
    } else if has("answerable") {
        Purpose::Answer
    } else if has("add") {
        Purpose::Memory
    } else if has("summary") {
        Purpose::Summary
    } else if has("results") {
        Purpose::ConflictCheck
    } else if has("entities") {
        Purpose::Extraction
    } else {
        Purpose::Summary
    };
    let mut messages = Vec::new();
    for m in body["messages"].as_array().cloned().unwrap_or_default() {
        if m["role"] == "user" || m["role"] == "assistant" {
            messages.push(ko_models::ChatMessage {
                role: if m["role"] == "user" {
                    ko_models::ChatRole::User
                } else {
                    ko_models::ChatRole::Assistant
                },
                content: m["content"].as_str().unwrap_or_default().to_owned(),
            });
        }
    }
    ChatRequest {
        purpose,
        system: None,
        messages,
        max_tokens: 1024,
        temperature: None,
        json_schema: None,
    }
}

fn scripted_content(req: &ChatRequest, required: &[String]) -> Result<Value, String> {
    if required.len() == 1 && required[0] == "ok" {
        return Ok(json!({ "ok": true }));
    }
    match req.purpose {
        Purpose::Router => {
            let p = prompt(req);
            let question = p
                .lines()
                .find_map(|l| l.strip_prefix("Question: "))
                .unwrap_or_default()
                .to_owned();
            Ok(json!({
                "ack": "Looking into it.", "plan": "answer", "clarifying_question": null,
                "search_terms": terms(&question), "types": [],
                "standalone_question": "", "intent": "question", "noted": null
            }))
        }
        Purpose::Answer => Ok(answer(req)),
        Purpose::Memory => Ok(json!({ "add": [], "update": [], "remove": [] })),
        Purpose::Summary => Ok(json!({ "summary": "Summary [1]" })),
        Purpose::ConflictCheck => Ok(conflict_verdicts(req)),
        _ => Err("the fake provider has no reply for this".to_owned()),
    }
}

async fn fake_completions(
    axum::extract::State(shared): axum::extract::State<Arc<FakeShared>>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    shared.seen.lock().unwrap().push(Seen {
        path: "/v1/chat/completions".to_owned(),
        authorization: authorization.clone(),
        body: body.clone(),
    });
    let mode = shared.mode.lock().unwrap().clone();
    let model = body["model"].as_str().unwrap_or("unknown").to_owned();
    let required = required_of(&body);
    let ok = |content: Value| {
        let text = content.to_string();
        axum::Json(json!({
            "model": model,
            "choices": [{ "message": { "role": "assistant", "content": text } }],
            "usage": { "prompt_tokens": 11, "completion_tokens": 7 }
        }))
        .into_response()
    };
    match mode {
        FakeMode::Status(code) => {
            let token = authorization
                .as_deref()
                .and_then(|a| a.strip_prefix("Bearer "))
                .unwrap_or("none");
            (
                StatusCode::from_u16(code).unwrap(),
                format!("{{\"error\":\"rejected credential {token}\"}}"),
            )
                .into_response()
        }
        FakeMode::NotJson => axum::Json(json!({
            "model": model,
            "choices": [{ "message": { "content": "hello, not json" } }]
        }))
        .into_response(),
        FakeMode::NoMessage => axum::Json(json!({ "model": model, "choices": [] })).into_response(),
        FakeMode::WrongShape => ok(json!({ "unexpected": 1 })),
        FakeMode::Working => {
            let req = chat_request_of(&body);
            let hooked = shared.hook.lock().unwrap().as_ref().and_then(|h| h(&req));
            let result = hooked.unwrap_or_else(|| scripted_content(&req, &required));
            match result {
                Ok(v) => ok(v),
                Err(m) => (StatusCode::INTERNAL_SERVER_ERROR, m).into_response(),
            }
        }
    }
}

impl FakeProvider {
    pub async fn start() -> Self {
        let shared = Arc::new(FakeShared {
            mode: Mutex::new(FakeMode::Working),
            seen: Mutex::default(),
            hook: Mutex::default(),
        });
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                axum::routing::post(fake_completions),
            )
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://{addr}"),
            shared,
            task,
        }
    }

    pub fn set_mode(&self, mode: FakeMode) {
        *self.shared.mode.lock().unwrap() = mode;
    }

    /// Replaces replies for the engine's own calls (see [`Hook`]).
    pub fn set_hook(
        &self,
        hook: impl Fn(&ChatRequest) -> Option<Result<Value, String>> + Send + 'static,
    ) {
        *self.shared.hook.lock().unwrap() = Some(Box::new(hook));
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.shared.seen.lock().unwrap().clone()
    }
}

// ---------------------------------------------------------------- a fake speech provider

struct SpeechShared {
    transcriptions: std::sync::atomic::AtomicUsize,
    speeches: std::sync::atomic::AtomicUsize,
    transcript: Mutex<String>,
    audio_back: Mutex<Vec<u8>>,
    /// The bytes of the last upload, so a test can check what reached the provider.
    last_upload_len: std::sync::atomic::AtomicUsize,
}

/// An OpenAI-compatible speech service in this process (127.0.0.1, free port): transcription
/// returns a fixed text, synthesis returns fixed bytes. It counts what it is asked, so a test can
/// show that a refused request never reached it.
pub struct FakeSpeech {
    pub base_url: String,
    shared: Arc<SpeechShared>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeSpeech {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn fake_transcribe(
    axum::extract::State(shared): axum::extract::State<Arc<SpeechShared>>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    use std::sync::atomic::Ordering;
    shared.transcriptions.fetch_add(1, Ordering::SeqCst);
    shared.last_upload_len.store(body.len(), Ordering::SeqCst);
    let text = shared.transcript.lock().unwrap().clone();
    axum::Json(json!({ "text": text, "language": "english" })).into_response()
}

async fn fake_synthesize(
    axum::extract::State(shared): axum::extract::State<Arc<SpeechShared>>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    shared
        .speeches
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let bytes = shared.audio_back.lock().unwrap().clone();
    ([(header::CONTENT_TYPE, "audio/mpeg")], bytes).into_response()
}

impl FakeSpeech {
    pub async fn start() -> Self {
        let shared = Arc::new(SpeechShared {
            transcriptions: Default::default(),
            speeches: Default::default(),
            transcript: Mutex::new("I ran the Acme onboarding in 2019.".to_owned()),
            audio_back: Mutex::new(b"FAKE-MP3-REPLY".to_vec()),
            last_upload_len: Default::default(),
        });
        let app = Router::new()
            .route(
                "/v1/audio/transcriptions",
                axum::routing::post(fake_transcribe),
            )
            .route("/v1/audio/speech", axum::routing::post(fake_synthesize))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://{addr}"),
            shared,
            task,
        }
    }

    pub fn transcription_calls(&self) -> usize {
        self.shared
            .transcriptions
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn synthesis_calls(&self) -> usize {
        self.shared
            .speeches
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn last_upload_len(&self) -> usize {
        self.shared
            .last_upload_len
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn set_transcript(&self, text: &str) {
        *self.shared.transcript.lock().unwrap() = text.to_owned();
    }

    pub fn set_reply_audio(&self, bytes: &[u8]) {
        *self.shared.audio_back.lock().unwrap() = bytes.to_vec();
    }
}

// ---------------------------------------------------------------- reading the store directly

impl World {
    /// Every source in the tenant, with its author, read as the system.
    pub async fn sources(&self, f: &Fixture) -> Vec<(ko_kernel::SourceId, Option<PersonId>)> {
        use ko_kernel::{Source, SourceId};
        use ko_store::Ref;
        let rt = self.rt.tenant(f.tenant).await.unwrap();
        let view = rt.graph.view(&rt.system_ctx(), &Ref::main()).await.unwrap();
        let mut out: Vec<(SourceId, Option<PersonId>)> = view
            .records::<Source>()
            .await
            .unwrap()
            .into_iter()
            .map(|r| {
                let r = r.into_inner();
                (r.value.id, r.value.author)
            })
            .collect();
        out.sort_by_key(|(id, _)| id.to_string());
        out
    }

    /// True when `needle` appears anywhere in the tenant's history: every node of every commit of
    /// `main`, as stored (sealed sources are ciphertext there).
    pub async fn history_contains(&self, f: &Fixture, needle: &str) -> bool {
        use ko_store::Ref;
        let rt = self.rt.tenant(f.tenant).await.unwrap();
        let sys = rt.system_ctx();
        let store = rt.graph.system_store(&sys).unwrap();
        for commit in store.log(&sys, &Ref::main(), 100_000).await.unwrap() {
            if commit.meta.message.contains(needle) {
                return true;
            }
            let at = Ref::Commit(commit.id.clone());
            for id in &commit.changed_nodes {
                if let Ok(Some(node)) = store.get_node(&sys, &at, *id).await
                    && serde_json::to_string(&node).unwrap().contains(needle)
                {
                    return true;
                }
            }
        }
        false
    }
}

/// A store whose storage can be told to refuse the purge as unsafe (spec 0082/0085), counting
/// how often it was asked and how often a purge was attempted. Over a `MemoryStore`. Hand it
/// to a world with `WorldOptions::store`.
pub mod refusing {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use chrono::{DateTime, Utc};
    use ko_kernel::*;
    use ko_store::{
        BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
        SearchHit, Store, StoreError,
    };

    /// A store whose storage can be told to refuse the purge as unsafe (spec 0082), counting how
    /// often it was asked and how often a purge was attempted. Over a `MemoryStore`.
    pub struct Refusing {
        pub inner: MemoryStore,
        pub blocked: std::sync::atomic::AtomicBool,
        pub probes: std::sync::atomic::AtomicUsize,
        pub purge_attempts: std::sync::atomic::AtomicUsize,
        /// While true, `purge_history` announces itself on `entered` and then waits for a permit
        /// on `release` (a purge that is running and takes its time).
        pub hold: std::sync::atomic::AtomicBool,
        pub entered: tokio::sync::Notify,
        pub release: tokio::sync::Semaphore,
    }

    impl Refusing {
        pub fn new(blocked: bool) -> Arc<Self> {
            Arc::new(Self {
                inner: MemoryStore::new(),
                blocked: std::sync::atomic::AtomicBool::new(blocked),
                probes: std::sync::atomic::AtomicUsize::new(0),
                purge_attempts: std::sync::atomic::AtomicUsize::new(0),
                hold: std::sync::atomic::AtomicBool::new(false),
                entered: tokio::sync::Notify::new(),
                release: tokio::sync::Semaphore::new(0),
            })
        }
        pub fn probes(&self) -> usize {
            self.probes.load(std::sync::atomic::Ordering::SeqCst)
        }
        pub fn purge_attempts(&self) -> usize {
            self.purge_attempts
                .load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl Store for Refusing {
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
            self.purge_attempts.fetch_add(1, Ordering::SeqCst);
            if self.hold.load(Ordering::SeqCst) {
                self.entered.notify_one();
                if let Ok(permit) = self.release.acquire().await {
                    permit.forget();
                }
            }
            if self.blocked.load(Ordering::SeqCst) {
                return Err(StoreError::Unsupported);
            }
            self.inner.purge_history(c, p).await
        }
        async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
            self.inner.redacted_commits(c).await
        }
        async fn purge_blocked(
            &self,
            _c: &TenantCtx,
        ) -> Result<Option<ko_store::PurgeBlock>, StoreError> {
            self.probes.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .blocked
                .load(Ordering::SeqCst)
                .then_some(ko_store::PurgeBlock::StorageCannotPurgeSafely))
        }
    }
}
