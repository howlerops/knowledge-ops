#![allow(clippy::unwrap_used, dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_answer::{AnswerConfig, AnswerEngine, AskContext, Asked, CollectSteps, Outcome, Step};
use ko_graph::{Bootstrap, Graph};
use ko_kernel::*;
use ko_models::{ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, Purpose, Usage};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{Commit, MemoryStore, Ref};
use serde_json::{Value, json};

pub fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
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

pub fn router_reply(ack: &str, terms: &[&str]) -> Value {
    json!({
        "ack": ack, "plan": "answer", "clarifying_question": null,
        "search_terms": terms, "types": []
    })
}

pub fn answer_reply(used: &[i64], confidence: f64) -> Value {
    json!({ "answerable": true, "answer": "Here is the answer [1].", "used": used, "confidence": confidence })
}

pub struct T {
    pub graph: Graph,
    pub tenant: TenantId,
    pub boot: Bootstrap,
    pub admin: PersonId,
    pub chat: Arc<MockChat>,
    pub engine: AnswerEngine,
}

pub fn ctx_for(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

impl T {
    /// A tenant with admin "Ada Lovelace" and a mock model driven by `handler`.
    pub async fn with_handler(
        handler: impl Fn(&ChatRequest) -> Result<ChatResponse, ModelError> + Send + Sync + 'static,
    ) -> T {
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
        let chat = Arc::new(MockChat::new().with_handler(handler));
        let engine = AnswerEngine::new(
            graph.clone(),
            ModelSet::offline(chat.clone()),
            AnswerConfig::default(),
        );
        T {
            graph,
            tenant,
            boot,
            admin: admin_id,
            chat,
            engine,
        }
    }

    /// Router and compose replies are fixed.
    pub async fn scripted(router: Value, answer: Value) -> T {
        Self::with_handler(move |req| match req.purpose {
            Purpose::Router => json_reply(router.clone()),
            Purpose::Answer => json_reply(answer.clone()),
            _ => Err(ModelError::Scripted("unexpected purpose".into())),
        })
        .await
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

    pub async fn private_scope(&self, p: PersonId) -> ScopeId {
        let v = self.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        v.scope_for(&ScopeKind::PersonPrivate(p)).unwrap()
    }

    pub async fn profile_scope(&self, p: PersonId) -> ScopeId {
        let v = self.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        v.scope_for(&ScopeKind::PersonProfile(p)).unwrap()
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

    pub async fn link(&self, ty: &str, from: impl Into<NodeId>, to: impl Into<NodeId>) {
        let mut tx = self
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        tx.link(ty, from.into(), to.into());
        tx.commit_at(Cause::Human, "link", Vec::new(), ts())
            .await
            .unwrap();
    }

    /// A fact claim about `subject`; the source carries `lbls`; `scopes` empty means unscoped.
    pub async fn claim(
        &self,
        subject: NodeId,
        statement: &str,
        p: f64,
        lbls: &[&str],
        scopes: &[ScopeId],
    ) -> ClaimId {
        self.claim_full(
            subject,
            ClaimObject::Value(json!(1)),
            statement,
            p,
            ClaimKind::Fact,
            lbls,
            scopes,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn claim_full(
        &self,
        subject: NodeId,
        object: ClaimObject,
        statement: &str,
        p: f64,
        kind: ClaimKind,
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
            captured_at: ts(),
        };
        let sid = tx
            .add_source(Record::new(src).with_labels(labels(lbls)))
            .unwrap();
        let claim = Claim {
            id: ClaimId::new(),
            subject,
            predicate: "p".into(),
            object,
            statement: statement.into(),
            kind,
            status: ClaimStatus::Active,
            belief: LogOdds::from_probability(p),
            confidential: false,
            asserted_at: ts(),
        };
        let id = tx.assert_claim(claim, &[sid], None, scopes).unwrap();
        tx.commit_at(Cause::Human, "claim", Vec::new(), ts())
            .await
            .unwrap();
        id
    }

    pub async fn conflict(&self, claims: &[ClaimId], summary: &str, lbls: &[&str]) -> ConflictId {
        let c = Conflict {
            id: ConflictId::new(),
            claims: claims.to_vec(),
            status: ConflictStatus::Open,
            owner: None,
            summary: summary.into(),
            resolution: None,
            opened_at: ts(),
        };
        let id = c.id;
        self.put(Record::new(c).with_labels(labels(lbls))).await;
        id
    }

    pub async fn pack(
        &self,
        target: PackTarget,
        summary: &str,
        citations: &[ClaimId],
        lbls: &[&str],
    ) -> PackId {
        let p = Pack {
            id: PackId::new(),
            scope: self.boot.tenant_scope,
            target,
            label_set: labels(lbls),
            summary: summary.into(),
            citations: citations.to_vec(),
            open_conflicts: Vec::new(),
            built_at: ts(),
            built_from: CommitId::new("test"),
        };
        let id = p.id;
        self.put(Record::new(p).with_scope(self.boot.tenant_scope))
            .await;
        id
    }

    pub async fn ask(
        &self,
        ctx: &TenantCtx,
        q: &str,
    ) -> (Result<Outcome, ko_answer::AnswerError>, Vec<Step>) {
        let sink = CollectSteps::new();
        let out = self.engine.ask(ctx, q, &sink, ts()).await;
        (out, sink.steps())
    }

    pub async fn ask_with(
        &self,
        ctx: &TenantCtx,
        message: &str,
        context: &AskContext,
    ) -> (Result<Asked, ko_answer::AnswerError>, Vec<Step>) {
        let sink = CollectSteps::new();
        let out = self
            .engine
            .ask_with(ctx, message, context, &sink, ts())
            .await;
        (out, sink.steps())
    }

    /// Everything sent to the model, serialised.
    pub fn sent_text(&self) -> String {
        self.chat
            .requests()
            .iter()
            .map(|r| serde_json::to_string(r).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn requests_for(&self, purpose: Purpose) -> Vec<ChatRequest> {
        self.chat
            .requests()
            .into_iter()
            .filter(|r| r.purpose == purpose)
            .collect()
    }

    pub async fn questions(&self) -> Vec<Question> {
        let v = self.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        v.records::<Question>()
            .await
            .unwrap()
            .into_iter()
            .map(|q| q.value.clone())
            .collect()
    }
}

pub fn tools(steps: &[Step]) -> Vec<ko_answer::ToolName> {
    steps
        .iter()
        .filter_map(|s| match s {
            Step::Tool { tool, .. } => Some(*tool),
            _ => None,
        })
        .collect()
}

pub fn answered(o: Outcome) -> ko_answer::Answered {
    match o {
        Outcome::Answered(a) => a,
        other => panic!("expected Answered, got {other:?}"),
    }
}
