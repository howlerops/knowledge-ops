//! Spec 0107: the ontology of a commit is read from the store once. Counted, not timed.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_kernel::*;
use ko_ontology::*;
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};

/// A `MemoryStore` that counts typed reads of the ontology types, per tenant.
#[derive(Default)]
struct Counting {
    inner: MemoryStore,
    reads: Mutex<HashMap<TenantId, usize>>,
}

impl Counting {
    fn reads(&self, tenant: TenantId) -> usize {
        self.reads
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
        if ty.as_str() == ONTOLOGY_TYPE || ty.as_str() == ONTOLOGY_RELATION {
            *self.reads.lock().unwrap().entry(c.tenant()).or_default() += 1;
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

async fn counted() -> (Counting, TenantCtx) {
    let store = Counting::default();
    let ctx = ctx();
    store.create_graph(&ctx, meta(0)).await.unwrap();
    (store, ctx)
}

#[tokio::test]
async fn repeated_loads_at_one_commit_read_the_store_once() {
    let (store, ctx) = counted().await;
    let o = sample();
    write(&store.inner, &ctx, &BranchName::main(), &o, 1).await;
    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();

    let before = store.reads(ctx.tenant());
    for _ in 0..100 {
        assert_eq!(
            load(&store, &ctx, &Ref::Commit(head.clone()))
                .await
                .unwrap(),
            o
        );
        // By branch name: resolved to the same commit, same entry.
        assert_eq!(load(&store, &ctx, &Ref::main()).await.unwrap(), o);
    }
    // One load = one typed read for types and one for relations.
    assert_eq!(store.reads(ctx.tenant()) - before, 2);

    // A new commit is a new key.
    let mut o2 = o.clone();
    o2.types.push(ty("Supplier", vec![]));
    o2 = o2.sorted();
    write(&store.inner, &ctx, &BranchName::main(), &o2, 2).await;
    let before = store.reads(ctx.tenant());
    for _ in 0..10 {
        assert_eq!(load(&store, &ctx, &Ref::main()).await.unwrap(), o2);
    }
    assert_eq!(store.reads(ctx.tenant()) - before, 2);
    // The old commit is still served, without a read, and is still the old ontology.
    assert_eq!(load(&store, &ctx, &Ref::Commit(head)).await.unwrap(), o);
    assert_eq!(store.reads(ctx.tenant()) - before, 2);
}

#[tokio::test]
async fn tenants_never_share_an_entry() {
    let store = Counting::default();
    let (a, b) = (ctx(), ctx());
    for c in [&a, &b] {
        store.create_graph(c, meta(0)).await.unwrap();
    }
    write(&store.inner, &a, &BranchName::main(), &sample(), 1).await;
    // B has an ontology of its own (empty); A's must not leak into it, whatever was read first.
    assert_eq!(load(&store, &a, &Ref::main()).await.unwrap(), sample());
    assert_eq!(
        load(&store, &b, &Ref::main()).await.unwrap(),
        Ontology::empty()
    );
    assert_eq!(load(&store, &a, &Ref::main()).await.unwrap(), sample());
    assert_eq!(store.reads(a.tenant()), 2);
    assert_eq!(store.reads(b.tenant()), 2);
}

#[tokio::test]
async fn forgetting_a_tenant_forces_a_reload_and_leaves_others() {
    let store = Counting::default();
    let (a, b) = (ctx(), ctx());
    for c in [&a, &b] {
        store.create_graph(c, meta(0)).await.unwrap();
        load(&store, c, &Ref::main()).await.unwrap();
    }
    assert_eq!((store.reads(a.tenant()), store.reads(b.tenant())), (2, 2));
    forget_cached(&a);
    load(&store, &a, &Ref::main()).await.unwrap();
    load(&store, &b, &Ref::main()).await.unwrap();
    assert_eq!((store.reads(a.tenant()), store.reads(b.tenant())), (4, 2));
}
