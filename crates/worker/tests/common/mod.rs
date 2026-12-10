#![allow(clippy::unwrap_used, dead_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use ko_connectors::{Connector, ConnectorError, ExternalItem, Page};
use ko_control::{MemoryMeter, MemoryRegistry, Meter, Metric, Tenant};
use ko_graph::Graph;
use ko_index::EmbeddingIndex;
use ko_kernel::*;
use ko_models::{ChatResponse, Embedder, MockChat, ModelError, ModelSet, Purpose, Usage};
use ko_ontology::{Ontology, PropDef, PropKind, TypeDef};
use ko_policy::PolicySet;
use ko_skills::{Action, ActionRegistry};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
    SearchHit, Store, StoreError,
};
use ko_vault::Vault;
use ko_worker::{
    ChatRetry, ConnectorSource, FixedModels, MemoryQueue, NewTenant, NoConnectors, Runtime,
    RuntimeError, RuntimeParts, TenantRuntime,
};
use serde_json::{Value, json};

pub fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

pub fn far_future() -> DateTime<Utc> {
    Utc::now() + chrono::Duration::days(1)
}

pub fn epoch() -> DateTime<Utc> {
    DateTime::from_timestamp(0, 0).unwrap()
}

pub const INPUT: u64 = 10;
pub const OUTPUT: u64 = 5;

/// One scripted extraction reply: Ok(json) or Err(message).
pub type Script = Arc<Mutex<VecDeque<Result<Value, String>>>>;

pub struct Env {
    pub rt: Runtime,
    pub store: Arc<MemoryStore>,
    pub meter: Arc<MemoryMeter>,
    pub queue: MemoryQueue,
    pub chat: Arc<MockChat>,
    pub script: Script,
    /// Ontology proposal reply.
    pub ontology_reply: Arc<Mutex<Option<Value>>>,
    /// Reply of every skill run: `{ output, actions }`.
    pub skill_reply: Arc<Mutex<Value>>,
    /// Reply of every router call (chat tests set intent, noted and search terms).
    pub router_reply: Arc<Mutex<Value>>,
    /// When not empty, the answer cites the numbered statement containing this text.
    pub cite: Arc<Mutex<String>>,
    /// Every request made with `Purpose::Interview`, in order.
    pub interview_requests: Arc<Mutex<Vec<ko_models::ChatRequest>>>,
    /// While true, interview calls fail.
    pub interview_fails: Arc<std::sync::atomic::AtomicBool>,
    pub registry: Arc<MemoryRegistry>,
    pub models: ModelSet,
    /// Shared by every runtime of this env, so sealed sources open in all of them.
    pub vault: Arc<Vault>,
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

/// What a test wires into the runtime.
#[derive(Default)]
pub struct Setup {
    pub connectors: Vec<Arc<dyn Connector>>,
    pub actions: ActionRegistry,
    pub allowed: Vec<&'static str>,
    pub regulated_actions: Vec<&'static str>,
    pub index: Option<(Arc<dyn EmbeddingIndex>, Arc<dyn Embedder>)>,
    /// The text index every runtime of the env searches through (spec 0143). `None`: a fresh
    /// in-memory one per runtime, so a test world has the text index on by default.
    pub text: Option<Arc<dyn ko_index::TextIndex>>,
}

/// A connector replaying pages by cursor: the cursor is the index of the next page.
pub struct PagedConnector {
    pages: Vec<Page>,
    /// Pulls from this index on fail.
    pub fail_from: Option<usize>,
    pub pulls: Mutex<Vec<Option<String>>>,
}

impl PagedConnector {
    pub fn new(pages: Vec<Page>) -> Arc<Self> {
        Arc::new(Self {
            pages,
            fail_from: None,
            pulls: Mutex::default(),
        })
    }

    pub fn failing_from(pages: Vec<Page>, fail_from: usize) -> Arc<Self> {
        Arc::new(Self {
            pages,
            fail_from: Some(fail_from),
            pulls: Mutex::default(),
        })
    }

    pub fn pull_count(&self) -> usize {
        self.pulls.lock().unwrap().len()
    }
}

#[async_trait::async_trait]
impl Connector for PagedConnector {
    fn name(&self) -> &'static str {
        "scripted"
    }

    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError> {
        self.pulls.lock().unwrap().push(cursor.map(str::to_owned));
        let index: usize = cursor.and_then(|c| c.parse().ok()).unwrap_or(0);
        if self.fail_from.is_some_and(|f| index >= f) {
            return Err(ConnectorError::Http("boom".to_owned()));
        }
        Ok(self.pages.get(index).cloned().unwrap_or(Page {
            items: Vec::new(),
            next_cursor: None,
            done: true,
        }))
    }
}

pub fn item(id: &str, text: &str) -> ExternalItem {
    ExternalItem {
        external_id: id.to_owned(),
        kind: SourceKind::Issue,
        title: Some(format!("issue {id}")),
        uri: None,
        text: text.to_owned(),
        language: "en".to_owned(),
        author_email: None,
        updated_at: ts(),
        container: None,
        restricted: false,
        deleted: false,
    }
}

/// `n` pages of one item each, chained by index cursors; the last one is `done`.
pub fn chain(n: usize) -> Vec<Page> {
    (0..n)
        .map(|i| Page {
            items: vec![item(
                &format!("i{i}"),
                &format!("Issue {i} says Acme pays net 30."),
            )],
            next_cursor: Some((i + 1).to_string()),
            done: i + 1 == n,
        })
        .collect()
}

/// An outbound action that records its calls.
pub struct Recorder {
    pub calls: Mutex<Vec<Value>>,
}

impl Recorder {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::default(),
        })
    }
}

#[async_trait::async_trait]
impl Action for Recorder {
    fn name(&self) -> &'static str {
        "notify"
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    async fn execute(&self, _tenant: TenantId, args: &Value) -> Result<String, String> {
        self.calls.lock().unwrap().push(args.clone());
        Ok("sent".to_owned())
    }
}

/// An extraction reply with no claims.
pub fn empty_extraction() -> Value {
    json!({ "entities": [], "claims": [], "questions": [] })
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
            input_tokens: INPUT,
            output_tokens: OUTPUT,
        },
        model: "mock".into(),
    })
}

/// Retries without waiting: tests never sleep.
pub fn instant_retries() -> ChatRetry {
    ChatRetry {
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        seed: Some(1),
        ..ChatRetry::default()
    }
}

pub fn env() -> Env {
    env_with(Setup::default())
}

pub fn env_with(setup: Setup) -> Env {
    let script: Script = Arc::default();
    let skill_reply: Arc<Mutex<Value>> =
        Arc::new(Mutex::new(json!({ "output": "Digest", "actions": [] })));
    let skill = skill_reply.clone();
    let queue_script = script.clone();
    let router_reply: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({
        "ack": "Looking.", "plan": "answer", "clarifying_question": null,
        "search_terms": ["acme", "payment"], "types": [],
        "standalone_question": "", "intent": "question", "noted": null
    })));
    let router = router_reply.clone();
    let cite: Arc<Mutex<String>> = Arc::default();
    let cite_in = cite.clone();
    let ontology_reply: Arc<Mutex<Option<Value>>> = Arc::default();
    let ont = ontology_reply.clone();
    let interview_requests: Arc<Mutex<Vec<ko_models::ChatRequest>>> = Arc::default();
    let interview_log = interview_requests.clone();
    let interview_fails: Arc<std::sync::atomic::AtomicBool> = Arc::default();
    let interview_down = interview_fails.clone();
    let chat = Arc::new(MockChat::new().with_handler(move |req| match req.purpose {
        Purpose::Extraction => match queue_script.lock().unwrap().pop_front() {
            Some(Ok(v)) => reply(v),
            Some(Err(m)) => Err(ModelError::Scripted(m)),
            None => Err(ModelError::Scripted("no extraction reply queued".into())),
        },
        Purpose::ConflictCheck => reply(conflict_verdicts(req)),
        Purpose::Summary => reply(json!({ "summary": "Summary [1]" })),
        Purpose::Interview => {
            let mut log = interview_log.lock().unwrap();
            log.push(req.clone());
            if interview_down.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(ModelError::Scripted("interview model is down".into()));
            }
            reply(json!({ "message": format!("Question {}.", log.len()), "done": false }))
        }
        Purpose::Router => reply(router.lock().unwrap().clone()),
        Purpose::Answer => {
            let wanted = cite_in.lock().unwrap().clone();
            let n = req
                .messages
                .iter()
                .flat_map(|m| m.content.lines())
                .filter(|l| !wanted.is_empty() && l.contains(&wanted))
                .find_map(|l| l.strip_prefix('[')?.split_once(']')?.0.parse::<i64>().ok())
                .unwrap_or(1);
            reply(json!({
                "answerable": true, "answer": format!("Here you go [{n}]."),
                "used": [n], "confidence": 0.9
            }))
        }
        Purpose::Memory => reply(json!({ "add": [], "update": [], "remove": [] })),
        Purpose::Skill => reply(skill.lock().unwrap().clone()),
        Purpose::Ontology => match ont.lock().unwrap().clone() {
            Some(v) => reply(v),
            None => Err(ModelError::Scripted("no ontology reply".into())),
        },
    }));
    let store = Arc::new(MemoryStore::new());
    let meter = Arc::new(MemoryMeter::new());
    let queue = MemoryQueue::new();
    let registry = Arc::new(MemoryRegistry::new());
    let models = ModelSet::offline(chat.clone());
    let mut env = Env {
        rt: Runtime::in_memory(models.clone()),
        store,
        meter,
        queue,
        chat,
        script,
        ontology_reply,
        skill_reply,
        router_reply,
        cite,
        interview_requests,
        interview_fails,
        registry,
        models,
        vault: Arc::new(Vault::in_memory()),
    };
    env.rt = env.runtime(setup);
    env
}

pub fn admin_person(name: &str) -> Person {
    Person {
        id: PersonId::new(),
        display_name: name.to_owned(),
        email: None,
        manager: None,
        locale: None,
    }
}

impl Env {
    /// A runtime over this env's shared store, registry, meter and queue.
    pub fn runtime(&self, setup: Setup) -> Runtime {
        self.runtime_over(self.store.clone(), setup)
    }

    /// A runtime over this env's store, registry and meter with another job queue.
    pub fn runtime_with_queue(&self, queue: Arc<dyn ko_worker::JobQueue>) -> Runtime {
        Runtime::new(RuntimeParts {
            store: self.store.clone(),
            registry: self.registry.clone(),
            meter: self.meter.clone(),
            models: Arc::new(FixedModels(self.models.clone())),
            queue,
            policies: PolicySet::default_policies(),
            connectors: Arc::new(NoConnectors),
            actions: Default::default(),
            allowed_actions: Default::default(),
            vault: Some(self.vault.clone()),
            index: None,
        })
        .with_text_index(Arc::new(ko_index::TantivyTextIndex::in_memory()))
        .with_chat_retry(instant_retries())
    }

    /// Like [`Env::runtime`] over another store (one that cannot purge, say).
    pub fn runtime_over(&self, store: Arc<dyn Store>, setup: Setup) -> Runtime {
        let regulated: BTreeSet<String> = setup
            .regulated_actions
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        Runtime::new(RuntimeParts {
            store,
            registry: self.registry.clone(),
            meter: self.meter.clone(),
            models: Arc::new(FixedModels(self.models.clone())),
            queue: Arc::new(self.queue.clone()),
            policies: PolicySet::default_policies(),
            connectors: if setup.connectors.is_empty() {
                Arc::new(NoConnectors)
            } else {
                Arc::new(AllTenants(setup.connectors))
            },
            actions: setup.actions,
            allowed_actions: setup.allowed.iter().map(|s| (*s).to_owned()).collect(),
            vault: Some(self.vault.clone()),
            index: setup.index,
        })
        .with_text_index(
            setup
                .text
                .unwrap_or_else(|| Arc::new(ko_index::TantivyTextIndex::in_memory())),
        )
        .with_regulated_actions(regulated)
        .with_chat_retry(instant_retries())
    }

    pub fn script_ok(&self, v: Value) {
        self.script.lock().unwrap().push_back(Ok(v));
    }

    pub fn script_err(&self, m: &str) {
        self.script.lock().unwrap().push_back(Err(m.to_owned()));
    }

    /// Provisions a tenant with an admin and the Company/Contract ontology.
    pub async fn tenant(&self, slug: &str) -> T {
        self.tenant_with(slug, false).await
    }

    pub async fn tenant_with(&self, slug: &str, regulated: bool) -> T {
        self.tenant_on(slug, regulated, &*self.store).await
    }

    /// Like [`Env::tenant_with`] when the runtime is over a store other than `self.store`
    /// (the ontology is written to `store`).
    pub async fn tenant_on(&self, slug: &str, regulated: bool, store: &dyn Store) -> T {
        let admin = admin_person("Ada");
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
        let rt = self.rt.tenant(tenant.id).await.unwrap();
        let t = T {
            rt,
            admin: admin_id,
        };
        t.set_ontology(store, vec![company()]).await;
        t
    }

    pub async fn totals(&self, tenant: TenantId) -> BTreeMap<Metric, u64> {
        self.meter.totals(tenant, epoch(), far_future()).await
    }
}

pub struct T {
    pub rt: TenantRuntime,
    pub admin: PersonId,
}

impl T {
    pub fn id(&self) -> TenantId {
        self.rt.tenant.id
    }

    pub fn sys(&self) -> TenantCtx {
        self.rt.system_ctx()
    }

    pub fn admin_ctx(&self) -> TenantCtx {
        self.rt.ctx(Actor::Person(self.admin))
    }

    pub fn rt_ctx(&self, person: PersonId) -> TenantCtx {
        self.rt.ctx(Actor::Person(person))
    }

    pub fn graph(&self) -> &Graph {
        &self.rt.graph
    }

    pub fn store(&self) -> Arc<dyn Store> {
        self.rt.graph.system_store(&self.sys()).unwrap()
    }

    pub async fn add_person(&self, name: &str, roles: &[&str]) -> PersonId {
        let mut p = admin_person(name);
        p.manager = Some(self.admin);
        let id = p.id;
        self.rt
            .graph
            .add_person(&self.admin_ctx(), p, roles, &[])
            .await
            .unwrap();
        id
    }

    pub async fn role(&self, name: &str) -> RoleId {
        self.all::<Role>()
            .await
            .into_iter()
            .find(|r| r.value.name == name)
            .unwrap()
            .value
            .id
    }

    /// The person's delivered skill runs, newest first.
    pub async fn inbox(&self, person: PersonId) -> Vec<ko_skills::SkillRun> {
        let ctx = self.rt.ctx(Actor::Person(person));
        let view = self.rt.graph.view(&ctx, &Ref::main()).await.unwrap();
        self.rt.skills.inbox(&view, 50).await.unwrap()
    }

    pub async fn tenant_scope(&self) -> ScopeId {
        let v = self.rt.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        v.scope_for(&ScopeKind::Tenant).unwrap()
    }

    pub async fn set_ontology(&self, store: &dyn Store, types: Vec<TypeDef>) {
        let ctx = self.sys();
        let target = Ontology {
            types,
            relations: Vec::new(),
        };
        let cs = ko_ontology::changes_to(store, &ctx, &BranchName::main(), &target)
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

    /// The person's private scope.
    pub async fn private_scope(&self, person: PersonId) -> ScopeId {
        let v = self.rt.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        v.scope_for(&ScopeKind::PersonPrivate(person)).unwrap()
    }

    /// A source on main in `scope` with `labels` (spec 0111: visibility of a source).
    pub async fn source_in(&self, text: &str, scope: ScopeId, labels: &[&str]) -> SourceId {
        self.source_with(text, None, scope, labels).await
    }

    /// Like [`T::source_in`] with an author.
    pub async fn source_with(
        &self,
        text: &str,
        author: Option<PersonId>,
        scope: ScopeId,
        labels: &[&str],
    ) -> SourceId {
        let source = Source {
            id: SourceId::new(),
            kind: SourceKind::InterviewTurn,
            uri: None,
            content: SourceContent::Inline {
                text: text.to_owned(),
                language: "en".to_owned(),
            },
            author,
            captured_at: ts(),
        };
        let labels = LabelSet::from_labels(labels.iter().map(|l| Label::new(l).unwrap()));
        let mut tx = self
            .rt
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        let id = tx
            .add_source(Record::new(source).with_scope(scope).with_labels(labels))
            .unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), ts())
            .await
            .unwrap();
        id
    }

    /// A tenant-scoped source on main.
    pub async fn source(&self, text: &str, author: Option<PersonId>) -> SourceId {
        let scope = self.tenant_scope().await;
        let source = Source {
            id: SourceId::new(),
            kind: SourceKind::InterviewTurn,
            uri: None,
            content: SourceContent::Inline {
                text: text.to_owned(),
                language: "en".to_owned(),
            },
            author,
            captured_at: ts(),
        };
        let mut tx = self
            .rt
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        let id = tx
            .add_source(Record::new(source).with_scope(scope))
            .unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), ts())
            .await
            .unwrap();
        id
    }

    pub async fn claims(&self) -> Vec<Record<Claim>> {
        ko_store::records_of::<Claim>(&*self.store(), &self.sys(), &Ref::main())
            .await
            .unwrap()
    }

    pub async fn all<K: KernelType>(&self) -> Vec<Record<K>> {
        ko_store::records_of::<K>(&*self.store(), &self.sys(), &Ref::main())
            .await
            .unwrap()
    }
}

fn company() -> TypeDef {
    TypeDef {
        name: "Company".to_owned(),
        description: "Company description".to_owned(),
        props: vec![PropDef {
            name: "name".to_owned(),
            kind: PropKind::Text,
            required: true,
            description: String::new(),
        }],
        serves_goals: Vec::new(),
        half_life_days: None,
    }
}

pub fn acme_entity() -> Value {
    json!({ "ref": "acme", "type": "Company", "name": "Acme", "props": {} })
}

pub fn acme_claim(predicate: &str, object: &str, statement: &str, source: i64) -> Value {
    json!({
        "subject": "acme", "predicate": predicate, "object_ref": null,
        "object_value": object, "statement": statement, "kind": "fact", "source": source
    })
}

pub fn extraction(claims: Vec<Value>) -> Value {
    json!({ "entities": [acme_entity()], "claims": claims, "questions": [] })
}

/// A store that cannot purge (the trait defaults), over a `MemoryStore`.
pub struct NoPurge(pub MemoryStore);

#[async_trait::async_trait]
impl Store for NoPurge {
    async fn create_graph(&self, c: &TenantCtx, m: CommitMeta) -> Result<Commit, StoreError> {
        self.0.create_graph(c, m).await
    }
    async fn graph_exists(&self, c: &TenantCtx) -> Result<bool, StoreError> {
        self.0.graph_exists(c).await
    }
    async fn branches(&self, c: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        self.0.branches(c).await
    }
    async fn create_branch(
        &self,
        c: &TenantCtx,
        n: &BranchName,
        f: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        self.0.create_branch(c, n, f).await
    }
    async fn delete_branch(&self, c: &TenantCtx, n: &BranchName) -> Result<(), StoreError> {
        self.0.delete_branch(c, n).await
    }
    async fn resolve(&self, c: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        self.0.resolve(c, at).await
    }
    async fn commit(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        h: Option<&CommitId>,
        ch: ChangeSet,
        m: CommitMeta,
    ) -> Result<Commit, StoreError> {
        self.0.commit(c, b, h, ch, m).await
    }
    async fn merge(
        &self,
        c: &TenantCtx,
        s: &BranchName,
        t: &BranchName,
        r: &[MergeResolution],
        m: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        self.0.merge(c, s, t, r, m).await
    }
    async fn get_commit(&self, c: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        self.0.get_commit(c, id).await
    }
    async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
        self.0.log(c, at, l).await
    }
    async fn commit_at(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        self.0.commit_at(c, b, at).await
    }
    async fn diff(&self, c: &TenantCtx, f: &Ref, t: &Ref) -> Result<Diff, StoreError> {
        self.0.diff(c, f, t).await
    }
    async fn get_node(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        self.0.get_node(c, at, id).await
    }
    async fn get_edge(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        self.0.get_edge(c, at, id).await
    }
    async fn nodes_by_type(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        self.0.nodes_by_type(c, at, ty).await
    }
    async fn edges_from(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.0.edges_from(c, at, n, ty).await
    }
    async fn edges_to(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.0.edges_to(c, at, n, ty).await
    }
    async fn search_text(
        &self,
        c: &TenantCtx,
        at: &Ref,
        q: &str,
        t: Option<&[TypeName]>,
        l: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        self.0.search_text(c, at, q, t, l).await
    }
}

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
    /// Spec 0190: the next `purge_history` fails before it rewrites anything (a purge that dies
    /// at that step); the flag is cleared by the failure.
    pub fail_purge_once: std::sync::atomic::AtomicBool,
    /// Spec 0190: the next commit that records a purge fails (a purge that dies after the
    /// history was rewritten and before it was recorded); cleared by the failure.
    pub fail_record_once: std::sync::atomic::AtomicBool,
    /// Spec 0190: false makes the history reads answer `Unsupported`, as a store that has none.
    pub history_reads: std::sync::atomic::AtomicBool,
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
            fail_purge_once: std::sync::atomic::AtomicBool::new(false),
            fail_record_once: std::sync::atomic::AtomicBool::new(false),
            history_reads: std::sync::atomic::AtomicBool::new(true),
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
        if m.message.starts_with("purged erased text")
            && self.fail_record_once.swap(false, Ordering::SeqCst)
        {
            return Err(StoreError::Backend("interrupted".to_owned()));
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
        self.purge_attempts.fetch_add(1, Ordering::SeqCst);
        if self.fail_purge_once.swap(false, Ordering::SeqCst) {
            return Err(StoreError::Backend("interrupted".to_owned()));
        }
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
    async fn node_versions(
        &self,
        c: &TenantCtx,
        ids: &[NodeId],
    ) -> Result<Vec<ko_store::NodeVersion>, StoreError> {
        if !self.history_reads.load(Ordering::SeqCst) {
            return Err(StoreError::Unsupported);
        }
        self.inner.node_versions(c, ids).await
    }
    async fn node_versions_mentioning(
        &self,
        c: &TenantCtx,
        ids: &[NodeId],
    ) -> Result<Vec<ko_store::NodeVersion>, StoreError> {
        if !self.history_reads.load(Ordering::SeqCst) {
            return Err(StoreError::Unsupported);
        }
        self.inner.node_versions_mentioning(c, ids).await
    }
    async fn edges_to_ever(
        &self,
        c: &TenantCtx,
        to: &[NodeId],
        ty: &str,
    ) -> Result<Vec<Edge>, StoreError> {
        if !self.history_reads.load(Ordering::SeqCst) {
            return Err(StoreError::Unsupported);
        }
        self.inner.edges_to_ever(c, to, ty).await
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

/// Commits and scope-table loads seen by a store, per tenant. Counted, never timed.
pub struct CountingStore {
    pub inner: Arc<MemoryStore>,
    commits: Mutex<Vec<(TenantId, String)>>,
    scope_loads: Mutex<BTreeMap<TenantId, usize>>,
    /// While true, every commit waits for ever (a job that hangs).
    pub hang: std::sync::atomic::AtomicBool,
    /// While true, a commit the pack builder makes fails with a backend error (store trouble).
    pub fail_pack_commits: std::sync::atomic::AtomicBool,
    /// Another writer, run just before each commit the pack builder makes, oldest first (spec
    /// 0170): the commit then finds the head moved, as when saves keep arriving.
    pub racers: Mutex<std::collections::VecDeque<Racer>>,
    /// Another writer, run just before each commit an ingest job makes (its extraction, its
    /// conflict detection and its belief scoring), oldest first (spec 0172).
    pub ingest_racers: Mutex<std::collections::VecDeque<Racer>>,
    /// Every commit attempt an ingest job made, by message: the ones that lost and the ones
    /// that landed.
    pub ingest_attempts: Mutex<Vec<String>>,
}

/// A writer for [`CountingStore::racers`].
pub type Racer =
    Box<dyn FnOnce() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send>;

impl CountingStore {
    pub fn new(inner: Arc<MemoryStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            commits: Mutex::default(),
            scope_loads: Mutex::default(),
            hang: std::sync::atomic::AtomicBool::new(false),
            fail_pack_commits: std::sync::atomic::AtomicBool::new(false),
            racers: Mutex::default(),
            ingest_racers: Mutex::default(),
            ingest_attempts: Mutex::default(),
        })
    }

    /// Commit attempts of an ingest job whose message starts with `prefix`.
    pub fn ingest_attempts_of(&self, prefix: &str) -> usize {
        self.ingest_attempts
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.starts_with(prefix))
            .count()
    }

    /// Forgets what was counted so far.
    pub fn reset(&self) {
        self.commits.lock().unwrap().clear();
        self.scope_loads.lock().unwrap().clear();
    }

    /// Commits made since the last reset, as (tenant, message).
    pub fn commits(&self) -> Vec<(TenantId, String)> {
        self.commits.lock().unwrap().clone()
    }

    pub fn commit_count(&self) -> usize {
        self.commits.lock().unwrap().len()
    }

    /// Commits by the first word of their message.
    pub fn commits_by_step(&self) -> BTreeMap<String, usize> {
        let mut out = BTreeMap::new();
        for (_, m) in self.commits.lock().unwrap().iter() {
            let step = m.split_whitespace().next().unwrap_or("").to_owned();
            *out.entry(step).or_insert(0) += 1;
        }
        out
    }

    /// Typed reads of the `Scope` type for the tenant since the last reset.
    pub fn scope_loads(&self, tenant: TenantId) -> usize {
        self.scope_loads
            .lock()
            .unwrap()
            .get(&tenant)
            .copied()
            .unwrap_or(0)
    }
}

#[async_trait::async_trait]
impl Store for CountingStore {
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
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if self.fail_pack_commits.load(Ordering::SeqCst)
            && matches!(&m.cause, Cause::System { job } if job == "packs")
        {
            return Err(StoreError::Backend("the store is down".into()));
        }
        if matches!(&m.cause, Cause::System { job } if job == "packs") {
            let racer = self.racers.lock().unwrap().pop_front();
            if let Some(racer) = racer {
                racer().await;
            }
        }
        if [
            "extract knowledge",
            "detect conflicts",
            "recompute claim beliefs",
        ]
        .iter()
        .any(|p| m.message.starts_with(p))
        {
            self.ingest_attempts.lock().unwrap().push(m.message.clone());
            let racer = self.ingest_racers.lock().unwrap().pop_front();
            if let Some(racer) = racer {
                racer().await;
            }
        }
        let message = m.message.clone();
        let commit = self.inner.commit(c, b, h, ch, m).await?;
        self.commits.lock().unwrap().push((c.tenant(), message));
        Ok(commit)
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
        if ty.as_str() == "Scope" {
            *self
                .scope_loads
                .lock()
                .unwrap()
                .entry(c.tenant())
                .or_default() += 1;
        }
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
}

/// The text of a source as the extraction prompt quotes it: `(number, text)` per source.
pub fn quoted_sources(prompt: &str) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    let mut lines = prompt.lines();
    while let Some(line) = lines.next() {
        let Some(n) = line
            .strip_prefix('[')
            .and_then(|r| r.split_once("] (language"))
            .and_then(|(n, _)| n.parse::<i64>().ok())
        else {
            continue;
        };
        let mut text = String::new();
        for l in lines.by_ref() {
            if l == "<<<source" {
                continue;
            }
            if l == "source>>>" {
                break;
            }
            text.push_str(l);
        }
        out.push((n, text));
    }
    out
}

/// A model for saved facts: a source "Fact K: Acme attr_K is value_K." yields one claim
/// (`attr_K` of Acme); a source containing "POISON" makes the whole extraction request fail.
/// Every other purpose that ingest uses answers like the common mock.
pub fn fact_chat() -> Arc<MockChat> {
    fact_chat_observed().0
}

/// Like [`fact_chat`], also recording the lane every call was made in (`ko_models::current_lane`).
/// (purpose, lane) of each model call.
pub type LaneLog = Arc<Mutex<Vec<(String, ko_models::Lane)>>>;

pub fn fact_chat_observed() -> (Arc<MockChat>, LaneLog) {
    let lanes: LaneLog = Arc::default();
    let seen = lanes.clone();
    let chat = Arc::new(MockChat::new().with_handler(move |req| {
        seen.lock()
            .unwrap()
            .push((format!("{:?}", req.purpose), ko_models::current_lane()));
        match req.purpose {
            Purpose::Extraction => {
                let prompt: String = req
                    .messages
                    .iter()
                    .map(|m| m.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let sources = quoted_sources(&prompt);
                if sources.iter().any(|(_, t)| t.contains("POISON")) {
                    return Err(ModelError::Scripted("extraction refused".into()));
                }
                let claims: Vec<Value> = sources
                    .iter()
                    .filter_map(|(n, t)| {
                        let k = t
                            .strip_prefix("Fact ")?
                            .split(':')
                            .next()?
                            .trim()
                            .to_owned();
                        Some(acme_claim(
                            &format!("attr_{k}"),
                            &format!("value_{k}"),
                            &format!("Acme attr_{k} is value_{k}."),
                            *n,
                        ))
                    })
                    .collect();
                reply(extraction(claims))
            }
            Purpose::ConflictCheck => reply(conflict_verdicts(req)),
            Purpose::Summary => reply(json!({ "summary": "Summary [1]" })),
            _ => Err(ModelError::Scripted("unexpected purpose".into())),
        }
    }));
    (chat, lanes)
}

impl Env {
    /// Swaps in `chat` as the model of every runtime built from here on and returns the env
    /// with its runtime over a counting store of the env's store.
    pub fn counted(mut self, chat: Arc<MockChat>) -> (Self, Arc<CountingStore>) {
        let counting = CountingStore::new(self.store.clone());
        self.chat = chat.clone();
        self.models = ModelSet::offline(chat);
        self.rt = self.runtime_over(counting.clone(), Setup::default());
        (self, counting)
    }
}

/// Model requests made so far, by purpose (its `Debug` name).
pub fn calls_by_purpose(chat: &MockChat) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for r in chat.requests() {
        *out.entry(format!("{:?}", r.purpose)).or_insert(0) += 1;
    }
    out
}
