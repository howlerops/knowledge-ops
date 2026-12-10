#![allow(clippy::unwrap_used)]
//! `TextIndexer::catch_up` reads the log, never the store's diff (spec 0146).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_index::{CatchUp, TantivyTextIndex, TextIndex, TextIndexer};
use ko_kernel::*;
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
    SearchHit, Store, StoreError,
};
use serde_json::json;

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn meta(message: &str) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: message.into(),
        derived_from: vec![],
        at: ts(),
    }
}

fn node(text: &str) -> Node {
    let mut props = BTreeMap::new();
    props.insert("statement".to_owned(), json!(text));
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Claim"),
        props,
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

/// A store that counts `diff`, `get_node`, `get_nodes` (calls, and ids asked for) and `log` calls
/// and the largest log window asked for.
struct Counting {
    inner: MemoryStore,
    diffs: AtomicUsize,
    gets: AtomicUsize,
    many: AtomicUsize,
    many_ids: AtomicUsize,
    logs: AtomicUsize,
    widest: AtomicUsize,
}

impl Counting {
    fn new() -> Self {
        Self {
            inner: MemoryStore::new(),
            diffs: AtomicUsize::new(0),
            gets: AtomicUsize::new(0),
            many: AtomicUsize::new(0),
            many_ids: AtomicUsize::new(0),
            logs: AtomicUsize::new(0),
            widest: AtomicUsize::new(0),
        }
    }
    fn reset(&self) {
        for c in [
            &self.gets,
            &self.many,
            &self.many_ids,
            &self.logs,
            &self.widest,
        ] {
            c.store(0, Ordering::SeqCst);
        }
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
        self.logs.fetch_add(1, Ordering::SeqCst);
        self.widest.fetch_max(l, Ordering::SeqCst);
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
    async fn get_nodes(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ids: &[NodeId],
    ) -> Result<Vec<Option<Node>>, StoreError> {
        self.many.fetch_add(1, Ordering::SeqCst);
        self.many_ids.fetch_add(ids.len(), Ordering::SeqCst);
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
}

struct Fx {
    tenant: TenantId,
    ctx: TenantCtx,
    store: Arc<Counting>,
    index: Arc<TantivyTextIndex>,
    indexer: TextIndexer,
}

async fn fx() -> Fx {
    let tenant = TenantId::new();
    let ctx = TenantCtx::new(tenant, Region::new("us-east"), Actor::System);
    let store = Arc::new(Counting::new());
    store.create_graph(&ctx, meta("root")).await.unwrap();
    let index = Arc::new(TantivyTextIndex::in_memory());
    let indexer = TextIndexer::new(store.clone(), index.clone());
    Fx {
        tenant,
        ctx,
        store,
        index,
        indexer,
    }
}

impl Fx {
    async fn commit(&self, cs: ChangeSet) -> Commit {
        self.store
            .commit(&self.ctx, &BranchName::main(), None, cs, meta("c"))
            .await
            .unwrap()
    }
    async fn put(&self, nodes: &[&Node]) -> Commit {
        let mut cs = ChangeSet::new();
        for n in nodes {
            cs.put_node((*n).clone());
        }
        self.commit(cs).await
    }
    async fn hits(&self, q: &str) -> Vec<NodeId> {
        self.index
            .search(self.tenant, q, None, 500)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.0)
            .collect()
    }
    fn diffs(&self) -> usize {
        self.store.diffs.load(Ordering::SeqCst)
    }
}

#[tokio::test]
async fn catch_up_reads_only_what_changed() {
    let f = fx().await;
    let nodes: Vec<Node> = (0..200).map(|i| node(&format!("steady item{i}"))).collect();
    let mut cs = ChangeSet::new();
    for n in &nodes {
        cs.put_node(n.clone());
    }
    f.commit(cs).await;
    assert_eq!(
        f.indexer.catch_up(&f.ctx).await.unwrap(),
        CatchUp::Rebuilt(200)
    );

    // Three commits touching four distinct nodes (one of them twice).
    let mut a = nodes[3].clone();
    a.props.insert("statement".into(), json!("changed alpha"));
    f.put(&[&a]).await;
    let mut a2 = a.clone();
    a2.props
        .insert("statement".into(), json!("changed alpha again"));
    let mut b = nodes[40].clone();
    b.props.insert("statement".into(), json!("changed beta"));
    f.put(&[&a2, &b]).await;
    let fresh = node("brand new gamma");
    let mut cs = ChangeSet::new();
    cs.put_node(fresh.clone());
    cs.delete_node(nodes[100].id);
    f.commit(cs).await;

    f.store.reset();
    assert_eq!(
        f.indexer.catch_up(&f.ctx).await.unwrap(),
        CatchUp::Applied(4)
    );
    assert_eq!(f.store.gets.load(Ordering::SeqCst), 0, "no node by node");
    assert_eq!(f.store.many.load(Ordering::SeqCst), 1);
    assert_eq!(f.store.many_ids.load(Ordering::SeqCst), 4);
    assert_eq!(f.diffs(), 0, "diff was never called");
    assert_eq!(f.hits("gamma").await, vec![fresh.id]);
    assert_eq!(f.hits("beta").await, vec![b.id]);
    assert_eq!(f.hits("again").await, vec![a2.id]);
    assert!(f.hits("item100").await.is_empty());
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 200);
    assert_eq!(f.indexer.catch_up(&f.ctx).await.unwrap(), CatchUp::Current);
}

#[tokio::test]
async fn catch_up_removes_a_deleted_node() {
    let f = fx().await;
    let keep = node("keeper words");
    let gone = node("doomed words");
    f.put(&[&keep, &gone]).await;
    f.indexer.catch_up(&f.ctx).await.unwrap();
    assert_eq!(f.hits("doomed").await, vec![gone.id]);

    let mut cs = ChangeSet::new();
    cs.delete_node(gone.id);
    f.commit(cs).await;
    assert_eq!(
        f.indexer.catch_up(&f.ctx).await.unwrap(),
        CatchUp::Applied(1)
    );
    assert!(f.hits("doomed").await.is_empty());
    assert_eq!(f.hits("keeper").await, vec![keep.id]);
    assert_eq!(f.diffs(), 0);
}

#[tokio::test]
async fn catch_up_over_many_commits_widens_the_window() {
    let f = fx().await;
    f.put(&[&node("start here")]).await;
    f.indexer.catch_up(&f.ctx).await.unwrap();
    let mut added = Vec::new();
    for i in 0..150 {
        let n = node(&format!("later number{i}"));
        f.put(&[&n]).await;
        added.push(n.id);
    }
    f.store.reset();
    assert_eq!(
        f.indexer.catch_up(&f.ctx).await.unwrap(),
        CatchUp::Applied(150)
    );
    assert!(
        f.store.logs.load(Ordering::SeqCst) >= 2,
        "the first window of 64 was not enough"
    );
    assert_eq!(f.store.widest.load(Ordering::SeqCst), 512);
    assert_eq!(f.store.gets.load(Ordering::SeqCst), 0, "no node by node");
    assert_eq!(f.store.many.load(Ordering::SeqCst), 1);
    assert_eq!(f.store.many_ids.load(Ordering::SeqCst), 150);
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 151);
    assert_eq!(f.hits("number149").await, vec![added[149]]);
    assert_eq!(f.diffs(), 0);
}

#[tokio::test]
async fn catch_up_rebuilds_when_its_commit_is_not_in_the_log() {
    let f = fx().await;
    let n = node("present word");
    f.put(&[&n]).await;
    // An index whose recorded commit this store has never seen.
    f.index
        .set_commit(f.tenant, CommitId::new("no-such-commit"))
        .await
        .unwrap();
    assert_eq!(
        f.indexer.catch_up(&f.ctx).await.unwrap(),
        CatchUp::Rebuilt(1)
    );
    assert_eq!(f.hits("present").await, vec![n.id]);
    let head = f.store.resolve(&f.ctx, &Ref::main()).await.unwrap();
    assert_eq!(f.index.commit(f.tenant).await.unwrap(), Some(head));
    assert_eq!(f.diffs(), 0);
}

#[tokio::test]
async fn catch_up_after_a_merge_sees_what_the_merge_brought() {
    let f = fx().await;
    let base = node("base text");
    f.put(&[&base]).await;
    f.indexer.catch_up(&f.ctx).await.unwrap();

    let side = BranchName::new("side").unwrap();
    f.store
        .create_branch(&f.ctx, &side, &Ref::main())
        .await
        .unwrap();
    let on_side = node("side only words");
    let mut cs = ChangeSet::new();
    cs.put_node(on_side.clone());
    f.store
        .commit(&f.ctx, &side, None, cs, meta("side"))
        .await
        .unwrap();
    // Main moves too, so the merge is a real merge commit with two parents.
    let on_main = node("main only words");
    f.put(&[&on_main]).await;
    match f
        .store
        .merge(&f.ctx, &side, &BranchName::main(), &[], meta("merge"))
        .await
        .unwrap()
    {
        MergeOutcome::Merged(c) => assert_eq!(c.parents.len(), 2),
        other => panic!("expected a merge commit, got {other:?}"),
    }
    assert!(matches!(
        f.indexer.catch_up(&f.ctx).await.unwrap(),
        CatchUp::Applied(_)
    ));
    assert_eq!(f.hits("side").await, vec![on_side.id]);
    assert_eq!(f.hits("main").await, vec![on_main.id]);
    assert_eq!(f.diffs(), 0);
}
