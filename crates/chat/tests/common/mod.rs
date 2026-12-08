#![allow(clippy::unwrap_used, dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use ko_answer::{AnswerConfig, AnswerEngine, CollectSteps, Step};
use ko_chat::{Asked, ChatConfig, ChatEngine, ChatError, Thread, ThreadId};
use ko_graph::{Bootstrap, Graph};
use ko_kernel::*;
use ko_models::{ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, Purpose, Usage};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref};
use serde_json::{Value, json};

pub fn ts(n: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap() + Duration::seconds(n)
}

pub fn labels(l: &[&str]) -> LabelSet {
    LabelSet::from_labels(l.iter().map(|x| Label::new(x).unwrap()))
}

pub fn reply(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage::default(),
        model: "mock".into(),
    })
}

/// A scripted curator: the request text in, the reply out (`None` fails the call).
pub type MemoryFn = Box<dyn Fn(&str) -> Option<Value> + Send + Sync>;

/// What the mock model says, per purpose. Tests change it between asks.
pub struct Script {
    /// Message -> router reply.
    pub router: Box<dyn Fn(&str) -> Value + Send + Sync>,
    pub answer: Value,
    /// Cite the numbered statements containing this text (the first statement when empty).
    pub cite: String,
    pub answer_fails: bool,
    /// `None`: the summary request fails.
    pub summary: Option<String>,
    /// `None`: the memory request fails.
    pub memory: Option<Value>,
    /// When set, answers memory requests instead of `memory`.
    pub memory_fn: Option<MemoryFn>,
}

pub fn router_reply(standalone: &str, intent: &str, noted: Value, terms: &[&str]) -> Value {
    json!({
        "ack": "Got it.", "plan": "answer", "clarifying_question": null,
        "search_terms": terms, "types": [],
        "standalone_question": standalone, "intent": intent, "noted": noted
    })
}

fn words(message: &str) -> Vec<String> {
    message
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(str::to_owned)
        .collect()
}

impl Default for Script {
    fn default() -> Self {
        Self {
            router: Box::new(|m| {
                let w = words(m);
                let terms: Vec<&str> = w.iter().map(String::as_str).collect();
                router_reply(m, "question", Value::Null, &terms)
            }),
            answer: json!({
                "answerable": true, "answer": "Here you go [1].", "used": [1], "confidence": 0.9
            }),
            cite: String::new(),
            answer_fails: false,
            summary: Some("SUMMARYMARK of the earlier turns".into()),
            memory: Some(json!({ "add": [], "update": [], "remove": [] })),
            memory_fn: None,
        }
    }
}

pub struct W {
    pub graph: Graph,
    pub tenant: TenantId,
    pub boot: Bootstrap,
    pub admin: PersonId,
    pub chat: Arc<MockChat>,
    pub script: Arc<Mutex<Script>>,
    pub engine: ChatEngine,
}

pub fn ctx_for(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

fn message_of(req: &ChatRequest) -> String {
    req.messages[0]
        .content
        .lines()
        .find_map(|l| l.strip_prefix("Question: "))
        .unwrap_or_default()
        .to_owned()
}

impl W {
    pub async fn new() -> W {
        Self::with_config(ChatConfig::default()).await
    }

    pub async fn with_config(config: ChatConfig) -> W {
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
        let script = Arc::new(Mutex::new(Script::default()));
        let s = script.clone();
        let chat = Arc::new(MockChat::new().with_handler(move |req| {
            let s = s.lock().unwrap();
            match req.purpose {
                Purpose::Router => reply((s.router)(&message_of(req))),
                Purpose::Answer if s.answer_fails => {
                    Err(ModelError::Scripted("answer down".into()))
                }
                Purpose::Answer => {
                    let mut out = s.answer.clone();
                    if !s.cite.is_empty() {
                        let used: Vec<usize> = req.messages[0]
                            .content
                            .lines()
                            .filter(|l| l.contains(&s.cite))
                            .filter_map(|l| l.strip_prefix('[')?.split(']').next()?.parse().ok())
                            .collect();
                        out["used"] = json!(used);
                    }
                    reply(out)
                }
                Purpose::Summary => match &s.summary {
                    Some(t) => reply(json!({ "summary": t })),
                    None => Err(ModelError::Scripted("summary down".into())),
                },
                Purpose::Memory if s.memory_fn.is_some() => {
                    let prompt = req.messages[0].content.as_str();
                    match s.memory_fn.as_ref().and_then(|f| f(prompt)) {
                        Some(v) => reply(v),
                        None => Err(ModelError::Scripted("memory down".into())),
                    }
                }
                Purpose::Memory => match &s.memory {
                    Some(v) => reply(v.clone()),
                    None => Err(ModelError::Scripted("memory down".into())),
                },
                _ => Err(ModelError::Scripted("unexpected purpose".into())),
            }
        }));
        let models = ModelSet::offline(chat.clone());
        let answers = AnswerEngine::new(graph.clone(), models.clone(), AnswerConfig::default());
        let engine = ChatEngine::new(graph.clone(), models, answers, config);
        W {
            graph,
            tenant,
            boot,
            admin: admin_id,
            chat,
            script,
            engine,
        }
    }

    pub fn sys(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::System)
    }
    pub fn admin_ctx(&self) -> TenantCtx {
        self.ctx(self.admin)
    }
    pub fn ctx(&self, p: PersonId) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(p))
    }

    /// A person managed by the admin.
    pub async fn person(&self, name: &str, roles: &[&str]) -> PersonId {
        self.person_under(name, roles, self.admin).await
    }

    pub async fn person_under(&self, name: &str, roles: &[&str], manager: PersonId) -> PersonId {
        let p = Person {
            id: PersonId::new(),
            display_name: name.into(),
            email: None,
            manager: Some(manager),
            locale: None,
        };
        let id = p.id;
        self.graph
            .add_person(&self.admin_ctx(), p, roles, &[])
            .await
            .unwrap();
        id
    }

    pub fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.script.lock().unwrap()
    }

    pub async fn entity(&self, ty: &str, name: &str) -> NodeId {
        let node = Node {
            id: NodeId::new(),
            ty: TypeName::new(ty),
            props: BTreeMap::from([("name".to_owned(), json!(name))]),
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
        tx.commit_at(Cause::Human, "node", Vec::new(), ts(0))
            .await
            .unwrap();
        id
    }

    /// A fact claim (probability 0.9) whose source carries `lbls`; `scopes` empty = unscoped.
    pub async fn claim(
        &self,
        subject: NodeId,
        predicate: &str,
        value: &str,
        statement: &str,
        lbls: &[&str],
        scopes: &[ScopeId],
    ) -> ClaimId {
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
            captured_at: ts(0),
        };
        let sid = tx
            .add_source(Record::new(src).with_labels(labels(lbls)))
            .unwrap();
        let id = tx
            .assert_claim(
                Claim {
                    id: ClaimId::new(),
                    subject,
                    predicate: predicate.into(),
                    object: ClaimObject::Value(json!(value)),
                    statement: statement.into(),
                    kind: ClaimKind::Fact,
                    status: ClaimStatus::Active,
                    belief: LogOdds::from_probability(0.9),
                    confidential: false,
                    asserted_at: ts(0),
                },
                &[sid],
                None,
                scopes,
            )
            .unwrap();
        tx.commit_at(Cause::Human, "claim", Vec::new(), ts(0))
            .await
            .unwrap();
        id
    }

    pub async fn private_scope(&self, p: PersonId) -> ScopeId {
        let v = self.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        v.scope_for(&ScopeKind::PersonPrivate(p)).unwrap()
    }

    pub async fn thread(&self, owner: PersonId) -> Thread {
        self.engine
            .create_thread(&self.ctx(owner), None, ts(1))
            .await
            .unwrap()
    }

    pub async fn ask_at(
        &self,
        who: PersonId,
        thread: ThreadId,
        message: &str,
        at: i64,
    ) -> Result<(Asked, Vec<Step>), ChatError> {
        let sink = CollectSteps::new();
        let asked = self
            .engine
            .ask(&self.ctx(who), thread, message, &sink, ts(at))
            .await?;
        Ok((asked, sink.steps()))
    }

    pub async fn ask(&self, who: PersonId, thread: ThreadId, message: &str) -> Asked {
        self.ask_at(who, thread, message, 10).await.unwrap().0
    }

    pub fn request_count(&self) -> usize {
        self.chat.requests().len()
    }

    /// Everything sent to a model since request number `mark`: system prompts and messages.
    pub fn sent_since(&self, mark: usize) -> String {
        self.chat.requests()[mark..]
            .iter()
            .map(|r| serde_json::to_string(r).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Like `sent_since`, without the system's own summarisation requests (which cover the
    /// whole thread and whose result is labelled with everything it covers).
    pub fn sent_for_asking_since(&self, mark: usize) -> String {
        self.chat.requests()[mark..]
            .iter()
            .filter(|r| r.purpose != Purpose::Summary)
            .map(|r| serde_json::to_string(r).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn requests_since(&self, mark: usize, purpose: Purpose) -> Vec<ChatRequest> {
        self.chat.requests()[mark..]
            .iter()
            .filter(|r| r.purpose == purpose)
            .cloned()
            .collect()
    }

    /// Nodes of a type as the system sees them.
    pub async fn nodes(&self, ty: &str) -> Vec<Node> {
        let v = self.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        v.nodes_of_type(&TypeName::new(ty))
            .await
            .unwrap()
            .into_iter()
            .map(|n| n.into_inner())
            .collect()
    }

    pub async fn sees(&self, who: PersonId, id: NodeId) -> bool {
        let v = self.graph.view(&self.ctx(who), &Ref::main()).await.unwrap();
        v.node(id).await.unwrap().is_some()
    }
}

/// Expects `Answered` and returns its citations' statements.
pub fn cited(asked: &Asked) -> Vec<String> {
    match &asked.turn.outcome {
        ko_answer::Outcome::Answered(a) => {
            a.citations.iter().map(|c| c.statement.clone()).collect()
        }
        other => panic!("expected Answered, got {other:?}"),
    }
}
