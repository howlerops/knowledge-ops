//! Spec 0125: building a pack does not read the whole tenant. Counted, not timed.
//!
//! A store wrapper logs every call. The calls `build` makes for a pack that is still current
//! are the same on a tenant with 10 unrelated records as on one with 2,000, none is a `diff`,
//! and none is a whole-type listing (spec 0129 took away the Conflict listing, spec 0137 the Claim
//! listing).

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, Usage};
use ko_packs::{PackBuilder, PackConfig};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError, get_record,
};

#[derive(Default)]
struct Logging {
    inner: MemoryStore,
    log: Mutex<Vec<String>>,
}

impl Logging {
    fn note(&self, s: String) {
        self.log.lock().unwrap().push(s);
    }
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }
}

#[async_trait]
impl Store for Logging {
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
        self.note("resolve".into());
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
        self.note("commit".into());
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
        self.note("get_commit".into());
        self.inner.get_commit(c, id).await
    }
    async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
        self.note("log".into());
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
        self.note("diff".into());
        self.inner.diff(c, f, t).await
    }
    async fn get_node(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        self.note("get_node".into());
        self.inner.get_node(c, at, id).await
    }
    async fn get_edge(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        self.note("get_edge".into());
        self.inner.get_edge(c, at, id).await
    }
    async fn nodes_by_type(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        self.note(format!("nodes_by_type {}", ty.as_str()));
        self.inner.nodes_by_type(c, at, ty).await
    }
    async fn nodes_by_prop(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.note(format!("nodes_by_prop {} {key}", ty.as_str()));
        self.inner.nodes_by_prop(c, at, ty, key, value).await
    }
    async fn nodes_by_prop_path(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        path: &[&str],
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.note(format!(
            "nodes_by_prop_path {} {}",
            ty.as_str(),
            path.join(".")
        ));
        self.inner.nodes_by_prop_path(c, at, ty, path, value).await
    }
    async fn edges_from(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.note("edges_from".into());
        self.inner.edges_from(c, at, n, ty).await
    }
    async fn edges_to(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.note("edges_to".into());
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
        self.note("search_text".into());
        self.inner.search_text(c, at, q, t, l).await
    }
    async fn purge_history(&self, c: &TenantCtx, p: &Purge) -> Result<Purged, StoreError> {
        self.inner.purge_history(c, p).await
    }
    async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.inner.redacted_commits(c).await
    }
}

struct World {
    t: T,
    store: Arc<Logging>,
    scope: ScopeId,
    target: NodeId,
    claim: ClaimId,
    key: ko_packs::PackKey,
}

/// A tenant with one target node, two claims about it and a built pack, then `filler` unrelated
/// nodes written after the pack (so the head has moved since `built_from`).
async fn world(filler: usize) -> World {
    let store = Arc::new(Logging::default());
    let graph = Graph::new(
        store.clone(),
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
    let builder = PackBuilder::new(graph.clone(), model.clone(), PackConfig::default());
    let t = T {
        graph,
        tenant,
        boot,
        admin: admin_id,
        model,
        builder,
    };
    let scope = t.tenant_scope();
    let target = t.node("Team", "Alpha", &[scope]).await;
    let (claim, _) = t.claim(target, "alpha one", 0.9, &[], &[scope]).await;
    let _ = t.claim(target, "alpha two", 0.8, &[], &[scope]).await;
    let key = t.key(scope, PackTarget::Node(target), &[]);
    t.builder
        .build(&t.sys(), &key, ts())
        .await
        .unwrap()
        .unwrap();
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    for i in 0..filler {
        tx.put_node(Node {
            id: NodeId::new(),
            ty: TypeName::new("Doc"),
            props: [("name".to_owned(), serde_json::json!(format!("doc {i}")))].into(),
            labels: LabelSet::empty(),
            scopes: [scope].into_iter().collect(),
        })
        .unwrap();
    }
    tx.commit_at(Cause::Human, "filler", Vec::new(), ts())
        .await
        .unwrap();
    World {
        t,
        store,
        scope,
        target,
        claim,
        key,
    }
}

/// The calls of one `build` of the world's pack.
async fn build_calls(w: &World) -> Vec<String> {
    w.store.take();
    w.t.builder
        .build(&w.t.sys(), &w.key, ts())
        .await
        .unwrap()
        .unwrap();
    w.store.take()
}

#[tokio::test]
async fn a_current_pack_costs_the_same_on_a_small_and_a_large_tenant() {
    let small = world(10).await;
    let large = world(2_000).await;
    let (a, b) = (build_calls(&small).await, build_calls(&large).await);
    assert_eq!(a, b, "same calls on 10 and on 2,000 unrelated records");
    assert!(!a.iter().any(|c| c == "diff"), "no snapshot diff: {a:?}");
    // Spec 0137: no listing at all. The claims about the node come from `subject`, the claims
    // naming it as object from `object.node`, the conflicts from the `claims` property, once per
    // candidate claim (two here).
    assert!(
        !a.iter().any(|c| c.starts_with("nodes_by_type")),
        "no whole-type listing: {a:?}"
    );
    let reads: Vec<&String> = a
        .iter()
        .filter(|c| c.starts_with("nodes_by_prop"))
        .collect();
    assert_eq!(
        reads,
        vec![
            "nodes_by_prop Claim subject",
            "nodes_by_prop_path Claim object.node",
            "nodes_by_prop Conflict claims",
            "nodes_by_prop Conflict claims",
        ],
        "{a:?}"
    );
    // The model was not asked again: the pack was found current.
    assert_eq!(small.t.model.requests().len(), 1);
    assert_eq!(large.t.model.requests().len(), 1);
}

#[tokio::test]
async fn a_current_pack_is_found_current_and_nothing_is_written() {
    let w = world(50).await;
    let head = w.t.head().await;
    let before = get_record::<Pack>(
        &*w.t.graph.system_store(&w.t.sys()).unwrap(),
        &w.t.sys(),
        &Ref::main(),
        w.key.pack_id().into(),
    )
    .await
    .unwrap()
    .unwrap();
    build_calls(&w).await;
    assert_eq!(w.t.head().await, head);
    assert_eq!(w.t.model.requests().len(), 1);
    let again =
        w.t.builder
            .build(&w.t.sys(), &w.key, ts())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(again, before.value);
}

#[tokio::test]
async fn a_changed_cited_claim_makes_the_pack_stale() {
    let w = world(50).await;
    let store = w.t.graph.system_store(&w.t.sys()).unwrap();
    let mut rec = get_record::<Claim>(&*store, &w.t.sys(), &Ref::main(), w.claim.into())
        .await
        .unwrap()
        .unwrap();
    rec.value.belief = LogOdds::from_probability(0.85);
    w.t.put(rec).await;
    let calls = build_calls(&w).await;
    assert!(!calls.iter().any(|c| c == "diff"));
    assert_eq!(w.t.model.requests().len(), 2);
}

#[tokio::test]
async fn a_changed_target_node_makes_the_pack_stale() {
    let w = world(50).await;
    let store = w.t.graph.system_store(&w.t.sys()).unwrap();
    let mut node = store
        .get_node(&w.t.sys(), &Ref::main(), w.target)
        .await
        .unwrap()
        .unwrap();
    node.props
        .insert("name".to_owned(), serde_json::json!("Alpha renamed"));
    let mut tx = w.t.graph.tx(&w.t.sys(), &BranchName::main()).await.unwrap();
    tx.put_node(node).unwrap();
    tx.commit_at(Cause::Human, "rename", Vec::new(), ts())
        .await
        .unwrap();
    let calls = build_calls(&w).await;
    assert!(!calls.iter().any(|c| c == "diff"));
    assert_eq!(w.t.model.requests().len(), 2);
}

#[tokio::test]
async fn a_changed_listed_conflict_makes_the_pack_stale() {
    let w = world(50).await;
    let store = w.t.graph.system_store(&w.t.sys()).unwrap();
    let claims = ko_store::records_of::<Claim>(&*store, &w.t.sys(), &Ref::main())
        .await
        .unwrap();
    let conflict = Conflict {
        id: ConflictId::new(),
        claims: claims.iter().map(|c| c.value.id).collect(),
        status: ConflictStatus::Open,
        owner: None,
        summary: "they disagree".into(),
        resolution: None,
        opened_at: ts(),
    };
    let cid = conflict.id;
    w.t.put(Record::new(conflict).with_scope(w.scope)).await;
    // Listing the conflict changes the pack's open conflicts: rebuilt.
    build_calls(&w).await;
    assert_eq!(w.t.model.requests().len(), 2);
    // Current again.
    build_calls(&w).await;
    assert_eq!(w.t.model.requests().len(), 2);
    // The listed conflict changes while the citations and conflict ids stay the same: rebuilt.
    let mut rec = get_record::<Conflict>(&*store, &w.t.sys(), &Ref::main(), cid.into())
        .await
        .unwrap()
        .unwrap();
    rec.value.summary = "they still disagree".into();
    w.t.put(rec).await;
    let calls = build_calls(&w).await;
    assert!(!calls.iter().any(|c| c == "diff"));
    assert_eq!(w.t.model.requests().len(), 3);
}

/// A Goal pack on a tenant that also holds `filler` unrelated claims and conflicts.
async fn goal_world(filler: usize) -> (World, ko_packs::PackKey) {
    let w = world(1).await;
    let scope = w.scope;
    let goal = GoalId::new();
    w.t.put(
        Record::new(Goal {
            id: goal,
            kind: GoalKind::Goal,
            title: "Grow".into(),
            description: String::new(),
            parent: None,
        })
        .with_scope(scope),
    )
    .await;
    let mut tx = w.t.graph.tx(&w.t.sys(), &BranchName::main()).await.unwrap();
    tx.link(SERVES_GOAL, w.target, goal.into());
    tx.commit_at(Cause::Human, "link", Vec::new(), ts())
        .await
        .unwrap();
    let mut tx = w.t.graph.tx(&w.t.sys(), &BranchName::main()).await.unwrap();
    for i in 0..filler {
        let claim = Claim {
            id: ClaimId::new(),
            subject: NodeId::new(),
            predicate: "p".into(),
            object: ClaimObject::Value(serde_json::json!(i)),
            statement: format!("unrelated {i}"),
            kind: ClaimKind::Fact,
            status: ClaimStatus::Active,
            belief: LogOdds::from_probability(0.9),
            confidential: false,
            asserted_at: ts(),
        };
        tx.put(Record::new(claim.clone()).with_scope(scope))
            .unwrap();
        tx.put(
            Record::new(Conflict {
                id: ConflictId::new(),
                claims: vec![claim.id],
                status: ConflictStatus::Open,
                owner: None,
                summary: "x".into(),
                resolution: None,
                opened_at: ts(),
            })
            .with_scope(scope),
        )
        .unwrap();
    }
    tx.commit_at(Cause::Human, "filler", Vec::new(), ts())
        .await
        .unwrap();
    let key = w.t.key(scope, PackTarget::Goal(goal), &[]);
    w.t.builder
        .build(&w.t.sys(), &key, ts())
        .await
        .unwrap()
        .unwrap();
    (w, key)
}

#[tokio::test]
async fn a_goal_pack_costs_the_same_on_a_small_and_a_large_tenant() {
    let (small, small_key) = goal_world(10).await;
    let (large, large_key) = goal_world(2_000).await;
    let (a, b) = (
        goal_calls(&small, &small_key).await,
        goal_calls(&large, &large_key).await,
    );
    assert_eq!(a, b, "same calls on 10 and on 2,000 unrelated claims");
    assert!(!a.iter().any(|c| c == "diff"), "{a:?}");
    assert!(
        !a.iter().any(|c| c.starts_with("nodes_by_type")),
        "no whole-type listing: {a:?}"
    );
    assert!(
        a.contains(&"nodes_by_prop Claim subject".to_owned()),
        "{a:?}"
    );
    assert!(
        a.contains(&"nodes_by_prop Conflict claims".to_owned()),
        "{a:?}"
    );
}

async fn goal_calls(w: &World, key: &ko_packs::PackKey) -> Vec<String> {
    w.store.take();
    w.t.builder
        .build(&w.t.sys(), key, ts())
        .await
        .unwrap()
        .unwrap();
    w.store.take()
}

/// Spec 0137: planning a pack for a node reads claims by subject and by object node, so it makes
/// the same calls whether the tenant holds 10 or 2,000 claims that have nothing to do with it,
/// and none is a listing of Claim (or of anything).
#[tokio::test]
async fn a_node_pack_makes_the_same_calls_with_10_and_2000_unrelated_claims() {
    async fn with_claims(n: usize) -> Vec<String> {
        let w = world(1).await;
        let mut tx = w.t.graph.tx(&w.t.sys(), &BranchName::main()).await.unwrap();
        for i in 0..n {
            let claim = Claim {
                id: ClaimId::new(),
                subject: NodeId::new(),
                predicate: "p".into(),
                // Half of them name some other node as object: nested, but not this node.
                object: if i % 2 == 0 {
                    ClaimObject::Node(NodeId::new())
                } else {
                    ClaimObject::Value(serde_json::json!(i))
                },
                statement: format!("unrelated {i}"),
                kind: ClaimKind::Fact,
                status: ClaimStatus::Active,
                belief: LogOdds::from_probability(0.9),
                confidential: false,
                asserted_at: ts(),
            };
            tx.put(Record::new(claim).with_scope(w.scope)).unwrap();
        }
        tx.commit_at(Cause::Human, "filler", Vec::new(), ts())
            .await
            .unwrap();
        build_calls(&w).await
    }
    let (a, b) = (with_claims(10).await, with_claims(2_000).await);
    assert_eq!(a, b, "same calls on 10 and on 2,000 unrelated claims");
    assert!(
        !a.iter().any(|c| c.starts_with("nodes_by_type")),
        "no whole-type listing: {a:?}"
    );
    assert!(!a.iter().any(|c| c == "diff"), "{a:?}");
    assert!(a.contains(&"nodes_by_prop Claim subject".to_owned()));
    assert!(a.contains(&"nodes_by_prop_path Claim object.node".to_owned()));
}
