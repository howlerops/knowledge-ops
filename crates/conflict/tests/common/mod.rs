#![allow(clippy::unwrap_used, dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_graph::{Graph, GraphError, TextSearch};
use ko_index::{TantivyTextIndex, TextIndex, TextIndexer};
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

/// The text index behind the seam, as a host builds it (the real one lives in `ko-worker`,
/// which this crate cannot depend on): catches up to the head of `main`, then searches.
pub struct TestText {
    indexer: TextIndexer,
    index: Arc<TantivyTextIndex>,
}

impl TestText {
    pub fn new(store: Arc<dyn Store>) -> Arc<Self> {
        let index = Arc::new(TantivyTextIndex::in_memory());
        Arc::new(Self {
            indexer: TextIndexer::new(store, index.clone()),
            index,
        })
    }
    fn sys(ctx: &TenantCtx) -> TenantCtx {
        TenantCtx::new(ctx.tenant(), ctx.region().clone(), Actor::System)
    }
}

#[async_trait]
impl TextSearch for TestText {
    async fn search(
        &self,
        ctx: &TenantCtx,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, GraphError> {
        let to_graph = |e: ko_index::IndexError| {
            GraphError::Store(ko_store::StoreError::Backend(e.to_string()))
        };
        self.indexer
            .catch_up(&Self::sys(ctx))
            .await
            .map_err(to_graph)?;
        self.index
            .search(ctx.tenant(), query, types, limit)
            .await
            .map_err(to_graph)
    }

    async fn committed(&self, ctx: &TenantCtx, commit: &ko_store::Commit) {
        // Exactly what a host does: apply the commit the process just made.
        let sys = Self::sys(ctx);
        if self.index.commit(ctx.tenant()).await.unwrap().is_none() {
            return;
        }
        self.indexer.apply(&sys, commit).await.unwrap();
    }
}

/// Whether worlds search through the text index. On unless `KO_TEST_NO_TEXT` is set, so the
/// suite can be run both ways (`KO_TEST_NO_TEXT=1 cargo test -p ko-conflict`).
pub fn text_on() -> bool {
    std::env::var_os("KO_TEST_NO_TEXT").is_none()
}

/// A world whose model is the given mock.
pub async fn world_with(model: MockChat, config: DetectConfig) -> World {
    world_with_text(model, config, text_on()).await
}

/// A world with or without the text index behind its graph.
pub async fn world_with_text(model: MockChat, config: DetectConfig, text: bool) -> World {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let mut graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    if text {
        graph = graph.with_text_search(TestText::new(store));
    }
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
