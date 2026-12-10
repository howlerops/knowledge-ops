//! Spec 0148: `View::nodes` reads many nodes in one store call and gives, for each id, what
//! `View::node` gives; `View::search` reads its candidates through it.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{Graph, ROLE_LEAD, ROLE_MEMBER};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};

/// A `MemoryStore` that counts `get_node` calls and `get_nodes` calls (and the ids they carry).
#[derive(Default)]
struct Counting {
    inner: MemoryStore,
    node_calls: AtomicUsize,
    nodes_calls: AtomicUsize,
    nodes_ids: AtomicUsize,
}

impl Counting {
    /// (`get_node` calls, `get_nodes` calls, ids asked of `get_nodes`) since the last call.
    fn take(&self) -> (usize, usize, usize) {
        (
            self.node_calls.swap(0, Ordering::SeqCst),
            self.nodes_calls.swap(0, Ordering::SeqCst),
            self.nodes_ids.swap(0, Ordering::SeqCst),
        )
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
        self.node_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.get_node(c, at, id).await
    }
    async fn get_nodes(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ids: &[NodeId],
    ) -> Result<Vec<Option<Node>>, StoreError> {
        self.nodes_calls.fetch_add(1, Ordering::SeqCst);
        self.nodes_ids.fetch_add(ids.len(), Ordering::SeqCst);
        self.inner.get_nodes(c, at, ids).await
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
    async fn purge_history(&self, c: &TenantCtx, p: &Purge) -> Result<Purged, StoreError> {
        self.inner.purge_history(c, p).await
    }
    async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.inner.redacted_commits(c).await
    }
}

/// The nodes behind a result, for comparison (`Authorized` is not `PartialEq`).
fn plain(v: &[Option<ko_policy::Authorized<Node>>]) -> Vec<Option<Node>> {
    v.iter()
        .map(|n| n.as_ref().map(|n| (**n).clone()))
        .collect()
}

fn counted() -> (Arc<Counting>, Graph) {
    let store = Arc::new(Counting::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    (store, graph)
}

async fn put(e: &Env, nodes: Vec<Node>) {
    let mut tx = e
        .graph
        .tx(&e.system_ctx(), &BranchName::main())
        .await
        .unwrap();
    for n in nodes {
        tx.put_node(n).unwrap();
    }
    tx.commit_at(Cause::Human, "docs", Vec::new(), ts())
        .await
        .unwrap();
}

#[tokio::test]
async fn nodes_equals_node_for_each_id() {
    let (store, graph) = counted();
    let e = bootstrap_on(&graph).await;
    let lee = e.add("Lee", Some(e.admin), &[ROLE_LEAD]).await;
    let mia = e.add("Mia", Some(lee), &[ROLE_MEMBER]).await;
    let mv = graph.view(&e.ctx(mia), &main_ref()).await.unwrap();
    let private = mv.scope_for(&ScopeKind::PersonPrivate(mia)).unwrap();
    let open = doc("open", &[], &[]);
    let secret = doc("secret", &["confidential"], &[]);
    let diary = doc("diary", &[], &[private]);
    let (o, s, d) = (open.id, secret.id, diary.id);
    put(&e, vec![open, secret, diary]).await;
    let gone = NodeId::new();
    // Order, a duplicate, a missing id, a confidential node and a private one.
    let ids = [s, o, gone, d, o, s];

    for who in [mia, lee, e.admin] {
        for memo in [false, true] {
            let ctx = e.ctx(who);
            let mut many = graph.view(&ctx, &main_ref()).await.unwrap();
            let mut each = graph.view(&ctx, &main_ref()).await.unwrap();
            if memo {
                many = many.with_memo();
                each = each.with_memo();
            }
            let got = many.nodes(&ids).await.unwrap();
            assert_eq!(got.len(), ids.len());
            for (i, id) in ids.iter().enumerate() {
                let want = each.node(*id).await.unwrap();
                assert_eq!(
                    plain(&got[i..=i]),
                    plain(&[want]),
                    "{who} memo={memo} id #{i}"
                );
            }
            // The memoised view answers a second call from memory, with the same result.
            store.take();
            let again = many.nodes(&ids).await.unwrap();
            assert_eq!(plain(&again), plain(&got));
            if memo {
                assert_eq!(store.take(), (0, 0, 0), "the memo holds every id");
            }
        }
    }
    // The decision itself: Mia may not read the confidential node, may read her diary.
    let mv = graph.view(&e.ctx(mia), &main_ref()).await.unwrap();
    let got = mv.nodes(&ids).await.unwrap();
    assert!(got[0].is_none(), "confidential, no clearance");
    assert_eq!(got[1].as_ref().map(|n| n.id), Some(o));
    assert!(got[2].is_none(), "missing");
    assert_eq!(got[3].as_ref().map(|n| n.id), Some(d));
    assert!(mv.nodes(&[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn nodes_reads_only_the_ids_the_memo_does_not_hold_in_one_call() {
    let (store, graph) = counted();
    let e = bootstrap_on(&graph).await;
    let a = doc("a", &[], &[]);
    let b = doc("b", &[], &[]);
    let c = doc("c", &[], &[]);
    let (ia, ib, ic) = (a.id, b.id, c.id);
    put(&e, vec![a, b, c]).await;
    let v = graph
        .view(&e.admin_ctx(), &main_ref())
        .await
        .unwrap()
        .with_memo();
    v.node(ia).await.unwrap();
    store.take();
    let got = v.nodes(&[ia, ib, ic, ib]).await.unwrap();
    assert_eq!(got.iter().flatten().count(), 4);
    assert_eq!(store.take(), (0, 1, 2), "one call, for b and c only");
}

#[tokio::test]
async fn one_store_call_for_a_search() {
    let (store, graph) = counted();
    let e = bootstrap_on(&graph).await;
    let docs: Vec<Node> = (0..12)
        .map(|i| doc(&format!("quarterly plan {i}"), &[], &[]))
        .collect();
    put(&e, docs).await;
    let v = graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    store.take();
    let hits = v.search("quarterly", None, 12).await.unwrap();
    assert_eq!(hits.len(), 12);
    let (single, many, ids) = store.take();
    assert_eq!(single, 0, "no node by node");
    assert_eq!(many, 1, "one get_nodes for the candidates");
    assert_eq!(ids, 12);
    // Same hits and order as reading each through `node`.
    for (n, _) in &hits {
        let one = v.node(n.id).await.unwrap();
        assert_eq!(plain(&[one]), plain(&[Some(n.clone())]));
    }
}
