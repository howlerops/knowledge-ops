#![allow(clippy::unwrap_used)]
//! Spec 0167: the text index is not rebuilt whole while writers are active. A job runs in a read
//! scope that remembers the head of `main` (spec 0155, as `PgStore` does); another task commits
//! and searches meanwhile. The job's catch-up must read the real head: no rebuild (the index never
//! moves back to the job's old head), every commit made before a search is found by it, and the
//! claims the job itself wrote are found by its own searches (conflict detection relies on that).
//! No sleeps: the interleaving is made by awaiting each step.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_graph::Graph;
use ko_index::{TantivyTextIndex, TextIndex};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
    SearchHit, Store, StoreError, job_reads,
};
use ko_worker::TextIndexing;

struct Scoping {
    inner: MemoryStore,
    diffs: AtomicUsize,
}

#[async_trait]
impl Store for Scoping {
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
        match at {
            // As `PgStore::resolve` (spec 0155): inside a job read scope the head is the one
            // the scope remembered, until a commit attempt in the scope forgets it.
            Ref::Branch(b) if job_reads::is_active() => {
                job_reads::head_memo(c.tenant(), b.as_str(), || self.inner.resolve(c, at)).await
            }
            _ => self.inner.resolve(c, at).await,
        }
    }
    async fn commit(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        h: Option<&CommitId>,
        ch: ChangeSet,
        m: CommitMeta,
    ) -> Result<Commit, StoreError> {
        let _moved = job_reads::head_guard(c.tenant(), b.as_str());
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
        self.diffs.fetch_add(1, Ordering::SeqCst);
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
}

struct Env {
    store: Arc<Scoping>,
    index: Arc<TantivyTextIndex>,
    indexing: Arc<TextIndexing>,
    graph: Graph,
    tenant: TenantId,
    admin: PersonId,
}

fn ctx(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

/// A bootstrapped tenant whose index is built (the first search) and at head.
async fn env() -> Arc<Env> {
    let store = Arc::new(Scoping {
        inner: MemoryStore::new(),
        diffs: AtomicUsize::new(0),
    });
    let index = Arc::new(TantivyTextIndex::in_memory());
    let dyn_store: Arc<dyn Store> = store.clone();
    let indexing = Arc::new(TextIndexing::new(dyn_store.clone(), index.clone()));
    let graph = Graph::new(
        dyn_store,
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_text_search(indexing.clone());
    let tenant = TenantId::new();
    let admin = admin_person("Ada");
    let id = admin.id;
    graph
        .bootstrap(&ctx(tenant, Actor::Person(id)), admin)
        .await
        .unwrap();
    let e = Arc::new(Env {
        store,
        index,
        indexing,
        graph,
        tenant,
        admin: id,
    });
    assert!(e.found("anything").await.is_empty());
    e.indexing.settle().await;
    e
}

impl Env {
    async fn put(&self, title: &str) -> NodeId {
        let mut props = BTreeMap::new();
        props.insert("title".to_owned(), serde_json::json!(title));
        let node = Node {
            id: NodeId::new(),
            ty: TypeName::new("Doc"),
            props,
            labels: LabelSet::empty(),
            scopes: Default::default(),
        };
        let id = node.id;
        let c = ctx(self.tenant, Actor::Person(self.admin));
        let mut tx = self.graph.tx(&c, &BranchName::main()).await.unwrap();
        tx.put_node(node).unwrap();
        tx.commit_at(Cause::Human, "doc", Vec::new(), ts())
            .await
            .unwrap();
        id
    }

    async fn found(&self, q: &str) -> Vec<NodeId> {
        let v = self
            .graph
            .view(&ctx(self.tenant, Actor::Person(self.admin)), &Ref::main())
            .await
            .unwrap();
        v.search(q, None, 20)
            .await
            .unwrap()
            .into_iter()
            .map(|(n, _)| n.id)
            .collect()
    }

    async fn job_head(&self) -> CommitId {
        self.store
            .resolve(&ctx(self.tenant, Actor::System), &Ref::main())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn a_job_in_a_read_scope_never_makes_the_index_rebuild_or_go_back() {
    let e = env().await;
    let before = e.indexing.stats();
    let mut job_claims = Vec::new();
    let mut other_claims = Vec::new();

    job_reads::scope(async {
        for i in 0..6 {
            // The job writes (its commit forgets the remembered head), then reads the head:
            // that head is remembered for the rest of the job.
            // (A write on a stale head loses the race and the job reruns with a fresh scope;
            // here the head is forgotten, as that rerun would.)
            job_reads::forget_head(e.tenant, "main");
            let mine = e.put(&format!("jobclaim{i} alpha")).await;
            job_claims.push(mine);
            let remembered = e.job_head().await;
            // Another task commits and searches; the index follows it.
            let other = {
                let e = e.clone();
                tokio::spawn(async move {
                    let id = e.put(&format!("otherclaim{i} beta")).await;
                    assert_eq!(e.found(&format!("otherclaim{i}")).await, vec![id]);
                    id
                })
                .await
                .unwrap()
            };
            other_claims.push(other);
            // Still the old head for the job.
            assert_eq!(e.job_head().await, remembered);
            // The job searches (conflict detection does). Its view is its remembered head, so
            // the other task's claim is not in it (the index may know it; the view drops it);
            // its own claims are, all of them.
            assert!(e.found(&format!("otherclaim{i}")).await.is_empty(), "{i}");
            assert_eq!(e.found(&format!("jobclaim{i}")).await, vec![mine], "{i}");
            assert_eq!(e.found("alpha").await.len(), i + 1, "{i}");
        }
    })
    .await;

    let after = e.indexing.stats();
    assert_eq!(after.rebuilt, before.rebuilt, "no rebuild");
    assert!(after.applied > before.applied, "catch-ups applied changes");
    // The index is at the real head, never set back.
    let head = e.job_head().await;
    assert_eq!(e.index.commit(e.tenant).await.unwrap(), Some(head));
    e.indexing.settle().await;
    for (i, (m, o)) in job_claims.iter().zip(&other_claims).enumerate() {
        assert_eq!(e.found(&format!("jobclaim{i}")).await, vec![*m]);
        assert_eq!(e.found(&format!("otherclaim{i}")).await, vec![*o]);
    }
    assert_eq!(e.indexing.stats().rebuilt, before.rebuilt);
    assert_eq!(e.store.diffs.load(Ordering::SeqCst), 0);
}

/// A commit made by the job itself, in its scope, is found by the job's next search.
#[tokio::test]
async fn a_job_finds_the_claims_it_just_wrote() {
    let e = env().await;
    job_reads::scope(async {
        e.job_head().await;
        let id = e.put("selfwritten quokka").await;
        assert_eq!(e.found("quokka").await, vec![id]);
        let id2 = e.put("selfwritten wombat").await;
        assert_eq!(e.found("wombat").await, vec![id2]);
        assert_eq!(e.found("selfwritten").await.len(), 2);
    })
    .await;
    assert_eq!(
        e.indexing.stats().rebuilt,
        1,
        "only the first search built it"
    );
}
