//! Spec 0107: the scope table of a commit is loaded once. Counted, not timed.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{Graph, ScopeCache};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet, Principal};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};
use ko_vault::Vault;

/// A `MemoryStore` that counts typed reads of the `Scope` type, per tenant.
#[derive(Default)]
struct Counting {
    inner: MemoryStore,
    scope_loads: Mutex<HashMap<TenantId, usize>>,
}

impl Counting {
    fn loads(&self, tenant: TenantId) -> usize {
        self.scope_loads
            .lock()
            .unwrap()
            .get(&tenant)
            .copied()
            .unwrap_or(0)
    }
}

#[async_trait]
impl Store for Counting {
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
    async fn purge_history(&self, c: &TenantCtx, p: &Purge) -> Result<Purged, StoreError> {
        self.inner.purge_history(c, p).await
    }
    async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.inner.redacted_commits(c).await
    }
}

fn counted() -> (Arc<Counting>, Graph) {
    let store = Arc::new(Counting::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    (store, graph)
}

#[tokio::test]
async fn a_hundred_views_and_ten_transactions_at_one_commit_load_scopes_once() {
    let (store, graph) = counted();
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
    let before = store.loads(e.tenant);

    for _ in 0..100 {
        graph.view(&ctx, &Ref::Commit(head.clone())).await.unwrap();
    }
    for _ in 0..10 {
        graph.tx(&ctx, &BranchName::main()).await.unwrap();
    }
    // Views by branch name resolve to the same commit and read the same entry.
    graph.view(&ctx, &Ref::main()).await.unwrap();
    assert!(
        store.loads(e.tenant) - before <= 1,
        "one load for the commit at most (bootstrap may already have cached it)"
    );
    let after_first = store.loads(e.tenant);
    for _ in 0..100 {
        graph.view(&ctx, &Ref::Commit(head.clone())).await.unwrap();
    }
    for _ in 0..10 {
        graph.tx(&ctx, &BranchName::main()).await.unwrap();
    }
    assert_eq!(store.loads(e.tenant), after_first, "no further scope load");

    // A new commit is a new key: exactly one more load, then none.
    e.put_doc(&ctx, &BranchName::main(), "a doc", &[], &[])
        .await;
    let loads = store.loads(e.tenant);
    for _ in 0..10 {
        graph.view(&ctx, &Ref::main()).await.unwrap();
        graph.tx(&ctx, &BranchName::main()).await.unwrap();
    }
    assert_eq!(store.loads(e.tenant), loads + 1);
    // The old commit is still cached.
    graph.view(&ctx, &Ref::Commit(head)).await.unwrap();
    assert_eq!(store.loads(e.tenant), loads + 1);
}

#[tokio::test]
async fn two_tenants_never_see_each_others_entry() {
    let (store, graph) = counted();
    let a = bootstrap_on(&graph).await;
    let b = bootstrap_on(&graph).await;
    let (ca, cb) = (a.admin_ctx(), b.admin_ctx());
    let (la, lb) = (store.loads(a.tenant), store.loads(b.tenant));
    let va = graph.view(&ca, &Ref::main()).await.unwrap();
    let vb = graph.view(&cb, &Ref::main()).await.unwrap();
    // Each tenant's table holds its own tenant scope and no one else's.
    assert_eq!(va.scope_for(&ScopeKind::Tenant), Some(a.boot.tenant_scope));
    assert_eq!(vb.scope_for(&ScopeKind::Tenant), Some(b.boot.tenant_scope));
    assert_ne!(a.boot.tenant_scope, b.boot.tenant_scope);
    assert!(va.scope_kind(b.boot.tenant_scope).is_none());
    assert!(vb.scope_kind(a.boot.tenant_scope).is_none());
    // Reading B did not count against A and vice versa; each tenant has one entry.
    for _ in 0..5 {
        graph.view(&ca, &Ref::main()).await.unwrap();
        graph.view(&cb, &Ref::main()).await.unwrap();
    }
    assert!(store.loads(a.tenant) - la <= 1);
    assert!(store.loads(b.tenant) - lb <= 1);
    assert!(graph.scope_cache().len_for(a.tenant) >= 1);
    assert!(graph.scope_cache().len_for(b.tenant) >= 1);
}

#[tokio::test]
async fn the_cache_is_bounded_and_evicts_the_least_recently_used() {
    let store = Arc::new(Counting::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_scope_cache(ScopeCache::new(4, 3));
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let mut commits = Vec::new();
    for i in 0..8 {
        e.put_doc(&ctx, &BranchName::main(), &format!("doc {i}"), &[], &[])
            .await;
        let c = store.resolve(&ctx, &Ref::main()).await.unwrap();
        graph.view(&ctx, &Ref::Commit(c.clone())).await.unwrap();
        commits.push(c);
        assert!(graph.scope_cache().len_for(e.tenant) <= 3);
        assert!(graph.scope_cache().len() <= 4);
    }
    // The newest is cached, the oldest was evicted and loads again.
    let loads = store.loads(e.tenant);
    graph
        .view(&ctx, &Ref::Commit(commits[7].clone()))
        .await
        .unwrap();
    assert_eq!(store.loads(e.tenant), loads);
    graph
        .view(&ctx, &Ref::Commit(commits[0].clone()))
        .await
        .unwrap();
    assert_eq!(store.loads(e.tenant), loads + 1);
}

#[tokio::test]
async fn a_purge_drops_what_was_cached_at_the_same_commit_id() {
    let store = Arc::new(Counting::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_vault(Vault::in_memory());
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let sys = e.system_ctx();

    // A source, an entity and a claim derived from it; then erase the source.
    let src = Record::new(Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: "Zebulon prefers quarterly ZQX-1".to_owned(),
            language: "en".to_owned(),
        },
        author: Some(e.admin),
        captured_at: ts(),
    });
    let sid = src.value.id;
    let mut tx = graph.tx(&ctx, &BranchName::main()).await.unwrap();
    tx.add_source(src).unwrap();
    tx.commit_at(Cause::Human, "source", Vec::new(), ts())
        .await
        .unwrap();
    let entity = Node {
        id: NodeId::new(),
        ty: TypeName::new("Company"),
        props: [("name".to_owned(), serde_json::json!("Zebulon"))]
            .into_iter()
            .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    };
    let subject = entity.id;
    let mut tx = graph.tx(&ctx, &BranchName::main()).await.unwrap();
    tx.put_node(entity).unwrap();
    tx.assert_claim(
        Claim {
            id: ClaimId::new(),
            subject,
            predicate: "prefers".into(),
            object: ClaimObject::Value(serde_json::json!("quarterly")),
            statement: "Zebulon prefers quarterly ZQX-1".into(),
            kind: ClaimKind::Fact,
            status: ClaimStatus::Active,
            belief: LogOdds::ZERO,
            confidential: false,
            asserted_at: ts(),
        },
        &[sid],
        None,
        &[],
    )
    .unwrap();
    tx.commit_at(Cause::Human, "claim", vec![sid], ts())
        .await
        .unwrap();
    graph.erase_source(&ctx, sid, ts()).await.unwrap();

    // Cache the scope table at an old commit (the first of the log).
    let old = store
        .log(&sys, &Ref::main(), usize::MAX)
        .await
        .unwrap()
        .last()
        .unwrap()
        .id
        .clone();
    graph
        .view_as(&ctx, &Ref::Commit(old.clone()), Principal::system())
        .await
        .unwrap();
    let cached = store.loads(e.tenant);
    graph
        .view_as(&ctx, &Ref::Commit(old.clone()), Principal::system())
        .await
        .unwrap();
    assert_eq!(store.loads(e.tenant), cached);

    // Another tenant's entry is not touched by this tenant's purge.
    let other = bootstrap_on(&graph).await;
    graph.view(&other.admin_ctx(), &Ref::main()).await.unwrap();
    let other_loads = store.loads(other.tenant);

    let report = graph.purge_erased(&sys, ts()).await.unwrap();
    assert_eq!(report.erasures.len(), 1);
    assert!(
        report.versions_rewritten > 0,
        "history was really rewritten"
    );

    // The same commit id is read from the rewritten store now.
    graph
        .view_as(&ctx, &Ref::Commit(old.clone()), Principal::system())
        .await
        .unwrap();
    assert_eq!(store.loads(e.tenant), cached + 1);
    graph.view(&other.admin_ctx(), &Ref::main()).await.unwrap();
    assert_eq!(store.loads(other.tenant), other_loads);
}

#[tokio::test]
async fn a_transaction_that_adds_a_scope_does_not_change_the_cached_table() {
    let (store, graph) = counted();
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let people = ScopeKind::People(std::iter::once(e.admin).collect());
    let mut tx = graph.tx(&ctx, &BranchName::main()).await.unwrap();
    let id = tx.ensure_scope(people.clone(), "mine").unwrap();
    // Not committed: the next view at the same head does not see it, and does not reload.
    let loads = store.loads(e.tenant);
    let view = graph.view(&ctx, &Ref::main()).await.unwrap();
    assert!(view.scope_kind(id).is_none());
    assert_eq!(store.loads(e.tenant), loads);
    drop(tx);
}
