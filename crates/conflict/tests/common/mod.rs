#![allow(clippy::unwrap_used, dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::{ChatRequest, ChatResponse, MockChat, Usage};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref, Store, records_of};

pub struct World {
    pub graph: Graph,
    pub tenant: TenantId,
    pub admin: PersonId,
    pub model: Arc<MockChat>,
    pub engine: ConflictEngine,
}

pub fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

pub fn main() -> BranchName {
    BranchName::main()
}

pub fn labels(ls: &[&str]) -> LabelSet {
    LabelSet::from_labels(ls.iter().map(|l| Label::new(l).unwrap()))
}

pub fn no_model() -> DetectConfig {
    DetectConfig {
        use_model: false,
        ..DetectConfig::default()
    }
}

/// A world whose model is the given mock.
pub async fn world_with(model: MockChat, config: DetectConfig) -> World {
    let graph = Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".into(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    let ctx = TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(admin_id));
    graph.bootstrap(&ctx, admin).await.unwrap();
    let model = Arc::new(model);
    let engine = ConflictEngine::new(graph.clone(), model.clone(), config);
    World {
        graph,
        tenant,
        admin: admin_id,
        model,
        engine,
    }
}

pub async fn world(config: DetectConfig) -> World {
    world_with(MockChat::new(), config).await
}

pub fn claim(subject: NodeId, predicate: &str, value: &str, statement: &str) -> Claim {
    Claim {
        id: ClaimId::new(),
        subject,
        predicate: predicate.into(),
        object: ClaimObject::Value(serde_json::json!(value)),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: ts(),
    }
}

/// A model reply carrying `json`.
pub fn reply(json: serde_json::Value) -> ChatResponse {
    ChatResponse {
        text: String::new(),
        json: Some(json),
        usage: Usage::default(),
        model: "mock".into(),
    }
}

/// The candidate statements of a ConflictCheck request, as numbered in its prompt.
pub fn candidates_of(req: &ChatRequest) -> Vec<(i64, String)> {
    req.messages[0]
        .content
        .lines()
        .filter_map(|l| {
            let rest = l.strip_prefix('[')?;
            let (idx, text) = rest.split_once("] ")?;
            Some((idx.parse().ok()?, text.to_owned()))
        })
        .collect()
}

impl World {
    pub fn ctx(&self, p: PersonId) -> TenantCtx {
        TenantCtx::new(self.tenant, Region::new("us-east"), Actor::Person(p))
    }
    pub fn admin_ctx(&self) -> TenantCtx {
        self.ctx(self.admin)
    }
    pub fn sys(&self) -> TenantCtx {
        TenantCtx::new(self.tenant, Region::new("us-east"), Actor::System)
    }
    pub fn store(&self) -> Arc<dyn Store> {
        self.graph.system_store(&self.sys()).unwrap()
    }

    pub async fn add(&self, name: &str, roles: &[&str]) -> PersonId {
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

    /// A Doc node titled `title`, optionally `owned_by` a person.
    pub async fn subject(&self, title: &str, owner: Option<PersonId>) -> NodeId {
        let id = NodeId::new();
        let node = Node {
            id,
            ty: TypeName::new("Doc"),
            props: BTreeMap::from([("title".to_owned(), serde_json::json!(title))]),
            labels: LabelSet::empty(),
            scopes: Default::default(),
        };
        let mut tx = self.graph.tx(&self.admin_ctx(), &main()).await.unwrap();
        tx.put_node(node).unwrap();
        if let Some(o) = owner {
            tx.link(OWNED_BY, id, o.into());
        }
        tx.commit_at(Cause::Human, "subject", vec![], ts())
            .await
            .unwrap();
        id
    }

    pub async fn scope(&self, name: &str) -> ScopeId {
        let mut tx = self.graph.tx(&self.admin_ctx(), &main()).await.unwrap();
        let id = tx
            .ensure_scope(ScopeKind::Team(TeamId::new()), name)
            .unwrap();
        tx.commit_at(Cause::Human, "scope", vec![], ts())
            .await
            .unwrap();
        id
    }

    /// Asserts `claim` on main as admin from a source carrying `src_labels`.
    pub async fn assert_with(
        &self,
        claim: Claim,
        src_labels: &[&str],
        scopes: &[ScopeId],
    ) -> ClaimId {
        let mut tx = self.graph.tx(&self.admin_ctx(), &main()).await.unwrap();
        let src = Source {
            id: SourceId::new(),
            kind: SourceKind::Message,
            uri: None,
            content: SourceContent::Inline {
                text: claim.statement.clone(),
                language: "en".into(),
            },
            author: None,
            captured_at: ts(),
        };
        let sid = tx
            .add_source(Record::new(src).with_labels(labels(src_labels)))
            .unwrap();
        let id = tx
            .assert_claim(claim, &[sid], Some(self.admin), scopes)
            .unwrap();
        tx.commit_at(Cause::Human, "claim", vec![], ts())
            .await
            .unwrap();
        id
    }

    pub async fn assert(&self, claim: Claim) -> ClaimId {
        self.assert_with(claim, &[], &[]).await
    }

    pub async fn head(&self) -> CommitId {
        self.store()
            .resolve(&self.sys(), &Ref::main())
            .await
            .unwrap()
    }

    pub async fn conflicts(&self) -> Vec<Record<Conflict>> {
        records_of::<Conflict>(&*self.store(), &self.sys(), &Ref::main())
            .await
            .unwrap()
    }

    pub async fn questions(&self) -> Vec<Record<Question>> {
        records_of::<Question>(&*self.store(), &self.sys(), &Ref::main())
            .await
            .unwrap()
    }

    pub async fn claim_rec(&self, id: ClaimId) -> Record<Claim> {
        ko_store::get_record::<Claim>(&*self.store(), &self.sys(), &Ref::main(), id.into())
            .await
            .unwrap()
            .unwrap()
    }

    pub async fn edges(&self, ty: &str, from: impl Into<NodeId>) -> Vec<Edge> {
        self.store()
            .edges_from(&self.sys(), &Ref::main(), from.into(), Some(ty))
            .await
            .unwrap()
    }
}
