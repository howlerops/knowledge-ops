#![allow(clippy::unwrap_used)]
//! The text index catches up in the background and from the log (spec 0146): a commit's caller
//! does no index work, commits that pile up while a catch-up runs make at most one more, a
//! search still sees every commit that returned before it, and nothing reads the whole tenant.
//! No sleeps: the index's writes are held and released through a channel.

mod common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{Graph, TextSearch};
use ko_index::{IndexError, TantivyTextIndex, TextDoc, TextIndex};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
    SearchHit, Store, StoreError,
};
use ko_worker::TextIndexing;
use tokio::sync::{Notify, watch};

/// A store that counts the reads a catch-up must not make.
struct Counting {
    inner: MemoryStore,
    diffs: AtomicUsize,
    listings: AtomicUsize,
    gets: AtomicUsize,
}

impl Counting {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: MemoryStore::new(),
            diffs: AtomicUsize::new(0),
            listings: AtomicUsize::new(0),
            gets: AtomicUsize::new(0),
        })
    }
    fn diffs(&self) -> usize {
        self.diffs.load(Ordering::SeqCst)
    }
    fn listings(&self) -> usize {
        self.listings.load(Ordering::SeqCst)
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
        self.diffs.fetch_add(1, Ordering::SeqCst);
        self.inner.diff(c, f, t).await
    }
    async fn get_node(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        self.gets.fetch_add(1, Ordering::SeqCst);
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
        self.listings.fetch_add(1, Ordering::SeqCst);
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

/// A text index whose writes wait while the gate is closed. `entered` is notified each time a
/// write starts to wait, so a test knows the background task is really inside the index.
struct Gated {
    inner: TantivyTextIndex,
    gate: watch::Sender<bool>,
    entered: Notify,
    waiting: AtomicUsize,
    writes: Mutex<usize>,
}

impl Gated {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: TantivyTextIndex::in_memory(),
            gate: watch::channel(true).0,
            entered: Notify::new(),
            waiting: AtomicUsize::new(0),
            writes: Mutex::new(0),
        })
    }
    fn close(&self) {
        self.gate.send_replace(false);
    }
    fn open(&self) {
        self.gate.send_replace(true);
    }
    async fn pass(&self) {
        *self.writes.lock().unwrap() += 1;
        let mut rx = self.gate.subscribe();
        if *rx.borrow() {
            return;
        }
        self.waiting.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        rx.wait_for(|open| *open).await.unwrap();
        self.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl TextIndex for Gated {
    async fn upsert(&self, t: TenantId, d: Vec<TextDoc>) -> Result<(), IndexError> {
        self.pass().await;
        self.inner.upsert(t, d).await
    }
    async fn remove(&self, t: TenantId, ids: &[NodeId]) -> Result<(), IndexError> {
        self.pass().await;
        self.inner.remove(t, ids).await
    }
    async fn search(
        &self,
        t: TenantId,
        q: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, IndexError> {
        self.inner.search(t, q, types, limit).await
    }
    async fn commit(&self, t: TenantId) -> Result<Option<CommitId>, IndexError> {
        self.inner.commit(t).await
    }
    async fn set_commit(&self, t: TenantId, at: CommitId) -> Result<(), IndexError> {
        self.pass().await;
        self.inner.set_commit(t, at).await
    }
    async fn purge(&self, t: TenantId, ids: &[NodeId]) -> Result<(), IndexError> {
        self.inner.purge(t, ids).await
    }
    async fn clear(&self, t: TenantId) -> Result<(), IndexError> {
        self.inner.clear(t).await
    }
    async fn len(&self, t: TenantId) -> Result<usize, IndexError> {
        self.inner.len(t).await
    }
}

struct Env {
    store: Arc<Counting>,
    index: Arc<Gated>,
    indexing: Arc<TextIndexing>,
    graph: Graph,
    tenant: TenantId,
    admin: PersonId,
}

fn ctx(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

/// A bootstrapped tenant whose index is built (the first search) and at head.
async fn env() -> Env {
    let store = Counting::new();
    let index = Gated::new();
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
    let e = Env {
        store,
        index,
        indexing,
        graph,
        tenant,
        admin: id,
    };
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

    async fn head(&self) -> CommitId {
        self.store
            .resolve(&ctx(self.tenant, Actor::System), &Ref::main())
            .await
            .unwrap()
    }
}

/// A failsafe so a regression that blocks the caller fails the test instead of hanging it.
async fn within<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(60), f)
        .await
        .expect("blocked")
}

#[tokio::test]
async fn committed_does_no_index_work_in_the_caller() {
    let e = env().await;
    let writes = *e.index.writes.lock().unwrap();
    e.index.close();
    // The commit returns while every index write would wait.
    let id = within(e.put("quokkaphant roams")).await;
    // The background catch-up is inside the index, held; the caller has long returned.
    within(e.index.entered.notified()).await;
    assert_eq!(e.index.waiting.load(Ordering::SeqCst), 1);
    assert_ne!(
        e.index.commit(e.tenant).await.unwrap(),
        Some(e.head().await)
    );
    e.index.open();
    e.indexing.settle().await;
    assert!(*e.index.writes.lock().unwrap() > writes);
    assert_eq!(
        e.index.commit(e.tenant).await.unwrap(),
        Some(e.head().await)
    );
    assert_eq!(e.found("quokkaphant").await, vec![id]);
    assert_eq!(e.store.diffs(), 0);
}

#[tokio::test]
async fn many_commits_while_one_catch_up_runs_make_at_most_one_more() {
    let e = env().await;
    let before = e.indexing.stats();
    e.index.close();
    e.put("first sighting").await;
    within(e.index.entered.notified()).await;
    // One catch-up is running (held inside the index). More commits arrive.
    let mut ids = Vec::new();
    for i in 0..12 {
        ids.push(e.put(&format!("later sighting number{i}")).await);
    }
    e.index.open();
    e.indexing.settle().await;
    let after = e.indexing.stats();
    let worked = (after.applied + after.rebuilt) - (before.applied + before.rebuilt);
    assert!(
        (1..=2).contains(&worked),
        "13 commits, {worked} catch-ups that did work"
    );
    assert_eq!(
        e.index.commit(e.tenant).await.unwrap(),
        Some(e.head().await)
    );
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(e.found(&format!("number{i}")).await, vec![*id]);
    }
    assert_eq!(e.store.diffs(), 0);
}

#[tokio::test]
async fn commits_announced_out_of_order_do_not_read_the_tenant() {
    let e = env().await;
    let sys = ctx(e.tenant, Actor::System);
    // Commits made behind the index's back, then announced newest first.
    let mut commits = Vec::new();
    let mut ids = Vec::new();
    for i in 0..5 {
        let mut cs = ChangeSet::new();
        let mut props = BTreeMap::new();
        props.insert(
            "title".to_owned(),
            serde_json::json!(format!("silent word{i}")),
        );
        let node = Node {
            id: NodeId::new(),
            ty: TypeName::new("Doc"),
            props,
            labels: LabelSet::empty(),
            scopes: Default::default(),
        };
        ids.push(node.id);
        cs.put_node(node);
        commits.push(
            e.store
                .commit(
                    &sys,
                    &BranchName::main(),
                    None,
                    cs,
                    CommitMeta {
                        actor: Actor::System,
                        cause: Cause::Human,
                        message: "m".into(),
                        derived_from: vec![],
                        at: ts(),
                    },
                )
                .await
                .unwrap(),
        );
    }
    let (diffs, listings) = (e.store.diffs(), e.store.listings());
    for c in commits.iter().rev() {
        e.indexing.committed(&sys, c).await;
    }
    e.indexing.settle().await;
    assert_eq!(e.store.diffs(), diffs, "no diff");
    assert_eq!(e.store.listings(), listings, "no whole-type listing");
    assert_eq!(
        e.index.commit(e.tenant).await.unwrap(),
        Some(e.head().await)
    );
    assert_eq!(
        e.indexing.stats().rebuilt,
        1,
        "only the first search built it"
    );
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(e.found(&format!("word{i}")).await, vec![*id]);
    }
    assert_eq!(e.store.diffs(), diffs);
}

#[tokio::test]
async fn a_search_sees_a_commit_that_returned_before_it() {
    let e = env().await;
    // No settle anywhere between the commit and the search.
    for i in 0..10 {
        let id = e.put(&format!("immediate probe{i}")).await;
        assert_eq!(e.found(&format!("probe{i}")).await, vec![id], "round {i}");
    }
    assert_eq!(e.store.diffs(), 0);
}

#[tokio::test]
async fn settle_leaves_nothing_running() {
    let e = env().await;
    // With nothing queued it returns at once.
    e.indexing.settle().await;
    for i in 0..6 {
        e.put(&format!("settled item{i}")).await;
    }
    e.indexing.settle().await;
    let metrics = tokio::runtime::Handle::current().metrics();
    assert_eq!(metrics.num_alive_tasks(), 0, "no task outlives settle");
    assert_eq!(
        e.index.commit(e.tenant).await.unwrap(),
        Some(e.head().await)
    );
    assert_eq!(e.index.waiting.load(Ordering::SeqCst), 0);
    let s = e.indexing.stats();
    assert!(s.applied >= 1);
    // A commit announced with the index unbuilt for another tenant does nothing and settles.
    let other = ctx(TenantId::new(), Actor::System);
    let any = e
        .store
        .get_commit(&ctx(e.tenant, Actor::System), &e.head().await)
        .await
        .unwrap();
    e.indexing.committed(&other, &any).await;
    e.indexing.settle().await;
    assert_eq!(
        e.indexing.stats(),
        s,
        "an unbuilt index is left to the first search"
    );
}
