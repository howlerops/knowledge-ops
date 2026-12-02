#![allow(clippy::unwrap_used, dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use ko_answer::{AnswerConfig, AnswerEngine};
use ko_graph::{Bootstrap, Graph};
use ko_kernel::*;
use ko_models::{ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, Purpose, Usage};
use ko_policy::{Authorizer, PolicySet};
use ko_skills::{Action, ActionRegistry, SkillEngine, SkillSettings};
use ko_store::{Commit, MemoryStore, Ref};
use serde_json::{Value, json};

pub fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

/// One hour after the fixed commit time.
pub fn later() -> DateTime<Utc> {
    ts() + chrono::Duration::hours(1)
}

pub fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
}

pub fn labels(l: &[&str]) -> LabelSet {
    LabelSet::from_labels(l.iter().map(|x| Label::new(x).unwrap()))
}

pub fn json_reply(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage::default(),
        model: "mock".into(),
    })
}

pub fn ctx_for(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

/// A test action that records its calls.
pub type Calls = Arc<Mutex<Vec<(TenantId, Value)>>>;

pub struct Recorder {
    pub name: &'static str,
    pub calls: Calls,
    pub fail: bool,
}

impl Recorder {
    pub fn new(name: &'static str) -> (Arc<Recorder>, Calls) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Recorder {
                name,
                calls: calls.clone(),
                fail: false,
            }),
            calls,
        )
    }

    pub fn failing(name: &'static str) -> (Arc<Recorder>, Calls) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Recorder {
                name,
                calls: calls.clone(),
                fail: true,
            }),
            calls,
        )
    }
}

#[async_trait]
impl Action for Recorder {
    fn name(&self) -> &'static str {
        self.name
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "title": format!("schema-of-{}", self.name) })
    }
    async fn execute(&self, tenant: TenantId, args: &Value) -> Result<String, String> {
        self.calls.lock().unwrap().push((tenant, args.clone()));
        if self.fail {
            Err("boom".into())
        } else {
            Ok(format!("done {}", self.name))
        }
    }
}

pub struct T {
    pub graph: Graph,
    pub tenant: TenantId,
    pub boot: Bootstrap,
    pub admin: PersonId,
    pub chat: Arc<MockChat>,
    pub engine: SkillEngine,
    /// What the model returns for `Purpose::Skill`.
    pub reply: Arc<Mutex<Value>>,
    /// What the model returns for `Purpose::Answer`.
    pub answer_reply: Arc<Mutex<Value>>,
}

impl T {
    pub async fn new() -> T {
        Self::build(ActionRegistry::default(), SkillSettings::default()).await
    }

    pub async fn build(actions: ActionRegistry, settings: SkillSettings) -> T {
        let graph = Graph::new(
            Arc::new(MemoryStore::new()),
            Arc::new(Authorizer::new(PolicySet::default_policies())),
        );
        let tenant = TenantId::new();
        let admin = Person {
            id: PersonId::new(),
            display_name: "Ada Lovelace".into(),
            email: None,
            manager: None,
            locale: None,
        };
        let admin_id = admin.id;
        let boot = graph
            .bootstrap(&ctx_for(tenant, Actor::Person(admin_id)), admin)
            .await
            .unwrap();
        let reply = Arc::new(Mutex::new(json!({ "output": "ok", "actions": [] })));
        let r2 = reply.clone();
        let answer_reply = Arc::new(Mutex::new(json!({
            "answerable": true, "answer": "Here is the answer [1].",
            "used": [1], "confidence": 0.9
        })));
        let a2 = answer_reply.clone();
        let chat = Arc::new(MockChat::new().with_handler(
            move |req: &ChatRequest| match req.purpose {
                Purpose::Skill => json_reply(r2.lock().unwrap().clone()),
                Purpose::Router => json_reply(json!({
                    "ack": "On it.", "plan": "answer", "clarifying_question": null,
                    "search_terms": ["Acme"], "types": []
                })),
                Purpose::Answer => json_reply(a2.lock().unwrap().clone()),
                _ => Err(ModelError::Scripted("unexpected purpose".into())),
            },
        ));
        let models = ModelSet::offline(chat.clone());
        let answers = AnswerEngine::new(graph.clone(), models.clone(), AnswerConfig::default());
        let engine = SkillEngine::new(graph.clone(), models, answers, actions, settings);
        T {
            graph,
            tenant,
            boot,
            admin: admin_id,
            chat,
            engine,
            reply,
            answer_reply,
        }
    }

    pub fn set_answer_reply(&self, v: Value) {
        *self.answer_reply.lock().unwrap() = v;
    }

    pub fn set_reply(&self, v: Value) {
        *self.reply.lock().unwrap() = v;
    }

    pub fn sys(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::System)
    }
    pub fn admin_ctx(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(self.admin))
    }
    pub fn ctx(&self, p: PersonId) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(p))
    }

    pub async fn add_person(&self, name: &str, roles: &[&str]) -> PersonId {
        let p = Person {
            id: PersonId::new(),
            display_name: name.into(),
            email: None,
            manager: Some(self.admin),
            locale: None,
        };
        let id = p.id;
        self.graph
            .add_person(&self.admin_ctx(), p, roles, &[])
            .await
            .unwrap();
        id
    }

    pub async fn role(&self, name: &str) -> RoleId {
        let v = self.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        v.records::<Role>()
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.value.name == name)
            .unwrap()
            .value
            .id
    }

    pub async fn view_of(&self, p: PersonId) -> ko_graph::View {
        self.graph.view(&self.ctx(p), &Ref::main()).await.unwrap()
    }

    pub async fn sys_view(&self) -> ko_graph::View {
        self.graph.view(&self.sys(), &Ref::main()).await.unwrap()
    }

    pub async fn private_scope(&self, p: PersonId) -> ScopeId {
        self.sys_view()
            .await
            .scope_for(&ScopeKind::PersonPrivate(p))
            .unwrap()
    }

    pub async fn node(&self, ty: &str, name: &str) -> NodeId {
        let mut props = BTreeMap::new();
        props.insert("name".to_owned(), json!(name));
        let node = Node {
            id: NodeId::new(),
            ty: TypeName::new(ty),
            props,
            labels: LabelSet::empty(),
            scopes: Default::default(),
        };
        let id = node.id;
        let mut tx = self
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

    pub async fn put<K: KernelType>(&self, record: Record<K>) -> Commit {
        let mut tx = self
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        tx.put(record).unwrap();
        tx.commit_at(Cause::Human, "put", Vec::new(), ts())
            .await
            .unwrap()
    }

    /// A fact claim about `subject`; its source carries `lbls`; `scopes` empty means unscoped.
    pub async fn claim(
        &self,
        subject: NodeId,
        statement: &str,
        lbls: &[&str],
        scopes: &[ScopeId],
    ) -> (ClaimId, Commit) {
        self.claim_with_cause(subject, statement, lbls, scopes, Cause::Human)
            .await
    }

    pub async fn claim_with_cause(
        &self,
        subject: NodeId,
        statement: &str,
        lbls: &[&str],
        scopes: &[ScopeId],
        cause: Cause,
    ) -> (ClaimId, Commit) {
        let mut tx = self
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
        let sid = tx
            .add_source(Record::new(src).with_labels(labels(lbls)))
            .unwrap();
        let claim = Claim {
            id: ClaimId::new(),
            subject,
            predicate: "p".into(),
            object: ClaimObject::Value(json!(1)),
            statement: statement.into(),
            kind: ClaimKind::Fact,
            status: ClaimStatus::Active,
            belief: LogOdds::from_probability(0.9),
            confidential: false,
            asserted_at: ts(),
        };
        let id = tx.assert_claim(claim, &[sid], None, scopes).unwrap();
        let commit = tx
            .commit_at(cause, "claim", Vec::new(), ts())
            .await
            .unwrap();
        (id, commit)
    }

    pub async fn conflict(&self, summary: &str, lbls: &[&str]) -> Commit {
        let c = Conflict {
            id: ConflictId::new(),
            claims: Vec::new(),
            status: ConflictStatus::Open,
            owner: None,
            summary: summary.into(),
            resolution: None,
            opened_at: ts(),
        };
        self.put(Record::new(c).with_labels(labels(lbls))).await
    }

    pub async fn question(&self, text: &str, lbls: &[&str]) -> Commit {
        let q = Question {
            id: QuestionId::new(),
            text: text.into(),
            status: QuestionStatus::Open,
            priority: 0.5,
            target: None,
        };
        self.put(Record::new(q).with_labels(labels(lbls))).await
    }

    pub async fn count(&self, ty: &str) -> usize {
        self.sys_view()
            .await
            .nodes_of_type(&TypeName::new(ty))
            .await
            .unwrap()
            .len()
    }

    /// Every request sent to the model, serialised.
    pub fn sent_text(&self) -> String {
        self.chat
            .requests()
            .iter()
            .map(|r| serde_json::to_string(r).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn skill_requests(&self) -> Vec<ChatRequest> {
        self.chat
            .requests()
            .into_iter()
            .filter(|r| r.purpose == Purpose::Skill)
            .collect()
    }

    pub async fn head(&self) -> Commit {
        let store = self.graph.system_store(&self.sys()).unwrap();
        store
            .log(&self.sys(), &Ref::main(), 1)
            .await
            .unwrap()
            .remove(0)
    }
}

pub fn skill(name: &str, roles: Vec<RoleId>, tools: &[&str]) -> Skill {
    Skill {
        id: SkillId::new(),
        name: name.into(),
        instructions: "Summarise what matters for Acme.".into(),
        tools: tools.iter().map(|t| (*t).to_owned()).collect(),
        triggers: vec![Trigger::OnDemand],
        delivery: vec![Delivery::App],
        actions: Vec::new(),
        audience_roles: roles,
        enabled: true,
    }
}
