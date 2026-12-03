#![allow(clippy::unwrap_used, dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_graph::{Bootstrap, Graph};
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, Usage};
use ko_packs::{PackBuilder, PackConfig};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{Commit, MemoryStore, Ref};

pub struct T {
    pub graph: Graph,
    pub tenant: TenantId,
    pub boot: Bootstrap,
    pub admin: PersonId,
    pub model: Arc<MockChat>,
    pub builder: PackBuilder,
}

pub fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

pub fn labels(l: &[&str]) -> LabelSet {
    LabelSet::from_labels(l.iter().map(|x| Label::new(x).unwrap()))
}

pub fn ctx_for(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

pub async fn setup() -> T {
    setup_with(PackConfig::default()).await
}

pub async fn setup_with(config: PackConfig) -> T {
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
    let boot = graph
        .bootstrap(&ctx_for(tenant, Actor::Person(admin_id)), admin)
        .await
        .unwrap();
    let model = Arc::new(MockChat::new().with_handler(|_| {
        Ok(ChatResponse {
            text: String::new(),
            json: Some(serde_json::json!({ "summary": "Summary [1]" })),
            usage: Usage::default(),
            model: "mock".into(),
        })
    }));
    let builder = PackBuilder::new(graph.clone(), model.clone(), config);
    T {
        graph,
        tenant,
        boot,
        admin: admin_id,
        model,
        builder,
    }
}

impl T {
    pub fn sys(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::System)
    }
    pub fn admin_ctx(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(self.admin))
    }
    pub fn person_ctx(&self, p: PersonId) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(p))
    }
    pub fn tenant_scope(&self) -> ScopeId {
        self.boot.tenant_scope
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

    /// A generic node of type `ty` with a `name` prop, written as the system.
    pub async fn node(&self, ty: &str, name: &str, scopes: &[ScopeId]) -> NodeId {
        let mut props = BTreeMap::new();
        props.insert("name".to_owned(), serde_json::json!(name));
        let node = Node {
            id: NodeId::new(),
            ty: TypeName::new(ty),
            props,
            labels: LabelSet::empty(),
            scopes: scopes.iter().copied().collect(),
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

    pub async fn role(&self, name: &str, clearances: &[&str]) {
        let role = Role {
            id: RoleId::new(),
            name: name.into(),
            clearances: labels(clearances),
        };
        self.put(Record::new(role)).await;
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

    /// Asserts a fact claim; labels come from a source carrying `lbls`.
    pub async fn claim(
        &self,
        subject: NodeId,
        statement: &str,
        p: f64,
        lbls: &[&str],
        scopes: &[ScopeId],
    ) -> (ClaimId, Commit) {
        self.claim_full(
            subject,
            ClaimObject::Value(serde_json::json!(1)),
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
            object,
            statement: statement.into(),
            kind,
            status: ClaimStatus::Active,
            belief: LogOdds::from_probability(p),
            confidential: false,
            asserted_at: ts(),
        };
        let id = tx.assert_claim(claim, &[sid], None, scopes).unwrap();
        let commit = tx
            .commit_at(Cause::Human, "claim", Vec::new(), ts())
            .await
            .unwrap();
        (id, commit)
    }

    /// A fact claim with its own predicate, belief and assertion time, in `scope`.
    pub async fn claim_at(
        &self,
        subject: NodeId,
        predicate: &str,
        statement: &str,
        p: f64,
        at: DateTime<Utc>,
        scope: ScopeId,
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
            captured_at: at,
        };
        let sid = tx.add_source(Record::new(src)).unwrap();
        let claim = Claim {
            id: ClaimId::new(),
            subject,
            predicate: predicate.into(),
            object: ClaimObject::Value(serde_json::json!(statement)),
            statement: statement.into(),
            kind: ClaimKind::Fact,
            status: ClaimStatus::Active,
            belief: LogOdds::from_probability(p),
            confidential: false,
            asserted_at: at,
        };
        let id = tx.assert_claim(claim, &[sid], None, &[scope]).unwrap();
        tx.commit_at(Cause::Human, "claim", Vec::new(), at)
            .await
            .unwrap();
        id
    }

    pub async fn conflict(
        &self,
        claims: &[ClaimId],
        summary: &str,
        lbls: &[&str],
        scopes: &[ScopeId],
        status: ConflictStatus,
    ) -> ConflictId {
        let c = Conflict {
            id: ConflictId::new(),
            claims: claims.to_vec(),
            status,
            owner: None,
            summary: summary.into(),
            resolution: None,
            opened_at: ts(),
        };
        let id = c.id;
        let mut rec = Record::new(c).with_labels(labels(lbls));
        rec.scopes = scopes.iter().copied().collect();
        self.put(rec).await;
        id
    }

    pub async fn head(&self) -> CommitId {
        let store = self.graph.system_store(&self.sys()).unwrap();
        store.resolve(&self.sys(), &Ref::main()).await.unwrap()
    }

    pub fn key(&self, scope: ScopeId, target: PackTarget, profile: &[&str]) -> ko_packs::PackKey {
        ko_packs::PackKey {
            scope,
            target,
            profile: labels(profile),
        }
    }

    /// Every string the model has been sent, concatenated.
    pub fn sent_text(&self) -> String {
        self.model
            .requests()
            .iter()
            .map(|r| serde_json::to_string(r).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    }
}
