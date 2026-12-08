#![allow(clippy::unwrap_used)]
//! A catch-up never moves the index backwards and rebuilds only for a reason (spec 0167).
//! The store here remembers the branch head per job read scope, as `PgStore` does (spec 0155).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_index::{CatchUp, RebuildReason, TantivyTextIndex, TextIndex, TextIndexer};
use ko_kernel::*;
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
    SearchHit, Store, StoreError, job_reads,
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

struct Pinning {
    inner: MemoryStore,
    diffs: AtomicUsize,
    /// Answers the next `log` call with this, once.
    fake_log: Mutex<Option<Vec<Commit>>>,
    fail_log: AtomicBool,
}

#[async_trait]
impl Store for Pinning {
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
        // As `PgStore` does (spec 0155): in a job read scope, the head is the one the scope
        // remembered, until a commit attempt made in the scope forgets it.
        match at {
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
        if self.fail_log.load(Ordering::SeqCst) {
            return Err(StoreError::Backend("log timed out".into()));
        }
        if let Some(fake) = self.fake_log.lock().unwrap().take() {
            return Ok(fake);
        }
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
    async fn get_nodes(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ids: &[NodeId],
    ) -> Result<Vec<Option<Node>>, StoreError> {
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
    ctx: TenantCtx,
    store: Arc<Pinning>,
    index: Arc<TantivyTextIndex>,
    indexer: TextIndexer,
}

async fn fx() -> Fx {
    let ctx = TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System);
    let store = Arc::new(Pinning {
        inner: MemoryStore::new(),
        diffs: AtomicUsize::new(0),
        fake_log: Mutex::new(None),
        fail_log: AtomicBool::new(false),
    });
    store.create_graph(&ctx, meta("root")).await.unwrap();
    let index = Arc::new(TantivyTextIndex::in_memory());
    let indexer = TextIndexer::new(store.clone(), index.clone());
    Fx {
        ctx,
        store,
        index,
        indexer,
    }
}

impl Fx {
    /// A commit of `main` made by "another task": it has no job scope and forgets no head.
    async fn put(&self, text: &str) -> (Node, Commit) {
        let n = node(text);
        let mut cs = ChangeSet::new();
        cs.put_node(n.clone());
        let c = self
            .store
            .commit(&self.ctx, &BranchName::main(), None, cs, meta("c"))
            .await
            .unwrap();
        (n, c)
    }
    async fn recorded(&self) -> Option<CommitId> {
        self.index.commit(self.ctx.tenant()).await.unwrap()
    }
    async fn hits(&self, q: &str) -> Vec<NodeId> {
        self.index
            .search(self.ctx.tenant(), q, None, 500)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.0)
            .collect()
    }
    async fn head(&self) -> CommitId {
        self.store.resolve(&self.ctx, &Ref::main()).await.unwrap()
    }
}

/// The interleaving of spike 0166. A job's read scope remembers head A; another task commits
/// B, C and D and brings the index to D; then a catch-up runs in the job's scope, where the
/// head of `main` is still A. Before spec 0167 that was a rebuild that set the index back to A.
#[tokio::test]
async fn an_index_ahead_of_the_callers_head_is_current_and_stays_where_it_is() {
    let f = fx().await;
    let (_, a) = f.put("first words").await;
    f.indexer.catch_up(&f.ctx).await.unwrap();
    assert_eq!(f.recorded().await, Some(a.id.clone()));

    job_reads::scope(async {
        // The job reads the head: A is remembered for the job.
        assert_eq!(f.head().await, a.id);
        // Another task commits three more and the index follows.
        f.put("second words").await;
        f.put("third words").await;
        let (n, d) = f.put("fourth words").await;
        let r = job_reads::outside_scope(f.indexer.catch_up_with_reason(&f.ctx))
            .await
            .unwrap();
        assert_eq!(r, (CatchUp::Applied(3), None));
        assert_eq!(f.recorded().await, Some(d.id.clone()));
        // Still A for the job.
        assert_eq!(f.head().await, a.id);

        // A catch-up inside the scope resolves A: the index is ahead, so it is current.
        let r = f.indexer.catch_up_with_reason(&f.ctx).await.unwrap();
        assert_eq!(r, (CatchUp::Current, None), "no rebuild");
        assert_eq!(f.recorded().await, Some(d.id.clone()), "never backwards");
        assert_eq!(f.hits("fourth").await, vec![n.id], "nothing was cleared");
        assert_eq!(f.index.len(f.ctx.tenant()).await.unwrap(), 4);
    })
    .await;
    assert_eq!(f.store.diffs.load(Ordering::SeqCst), 0);
}

/// The same, in the other direction too: after the job's scope the index is at the real head and
/// the next catch-up elsewhere is current, with no rebuild in between.
#[tokio::test]
async fn alternating_catch_ups_in_and_out_of_a_scope_never_rebuild() {
    let f = fx().await;
    f.put("first words").await;
    f.indexer.catch_up(&f.ctx).await.unwrap();
    let mut rebuilds = 0;
    job_reads::scope(async {
        f.head().await;
        for i in 0..5 {
            f.put(&format!("round{i} words")).await;
            for in_scope in [false, true, false, true] {
                let r = if in_scope {
                    f.indexer.catch_up(&f.ctx).await.unwrap()
                } else {
                    job_reads::outside_scope(f.indexer.catch_up(&f.ctx))
                        .await
                        .unwrap()
                };
                rebuilds += usize::from(matches!(r, CatchUp::Rebuilt(_)));
            }
        }
    })
    .await;
    assert_eq!(rebuilds, 0);
    assert_eq!(f.recorded().await, Some(f.head().await));
    assert_eq!(f.index.len(f.ctx.tenant()).await.unwrap(), 6);
}

/// A catch-up started in a scope whose remembered head is old applies up to the real head when
/// it runs outside the scope (what `TextIndexing` does).
#[tokio::test]
async fn a_catch_up_outside_the_scope_reads_the_real_head() {
    let f = fx().await;
    let (_, a) = f.put("first words").await;
    f.indexer.catch_up(&f.ctx).await.unwrap();
    job_reads::scope(async {
        assert_eq!(f.head().await, a.id);
        let (n, b) = f.put("second words").await;
        let r = job_reads::outside_scope(f.indexer.catch_up_with_reason(&f.ctx))
            .await
            .unwrap();
        assert_eq!(r, (CatchUp::Applied(1), None));
        assert_eq!(f.recorded().await, Some(b.id));
        assert_eq!(f.hits("second").await, vec![n.id]);
    })
    .await;
}

#[tokio::test]
async fn a_rebuild_says_why_no_commit() {
    let f = fx().await;
    let (n, _) = f.put("present word").await;
    let r = f.indexer.catch_up_with_reason(&f.ctx).await.unwrap();
    assert_eq!(r, (CatchUp::Rebuilt(1), Some(RebuildReason::NoCommit)));
    assert_eq!(f.hits("present").await, vec![n.id]);
    assert_eq!(RebuildReason::NoCommit.as_str(), "no_commit");
}

#[tokio::test]
async fn a_rebuild_says_why_purged() {
    let f = fx().await;
    let (n, _) = f.put("present word").await;
    // A recorded commit that is on no chain of this history: what a purge leaves behind.
    f.index
        .set_commit(f.ctx.tenant(), CommitId::new("rewritten-away"))
        .await
        .unwrap();
    let r = f.indexer.catch_up_with_reason(&f.ctx).await.unwrap();
    assert_eq!(r, (CatchUp::Rebuilt(1), Some(RebuildReason::Purged)));
    assert_eq!(f.recorded().await, Some(f.head().await));
    assert_eq!(f.hits("present").await, vec![n.id]);
    assert_eq!(RebuildReason::Purged.as_str(), "purged");
}

#[tokio::test]
async fn a_rebuild_says_why_over_the_limit() {
    let f = fx().await;
    f.put("first words").await;
    f.indexer.catch_up(&f.ctx).await.unwrap();
    let (n, head) = f.put("second words").await;
    // The log of the head says that more nodes changed than a catch-up applies.
    let mut fake = head.clone();
    fake.changed_nodes = (0..100_001).map(|_| NodeId::new()).collect();
    *f.store.fake_log.lock().unwrap() = Some(vec![fake]);
    let r = f.indexer.catch_up_with_reason(&f.ctx).await.unwrap();
    assert!(matches!(r.0, CatchUp::Rebuilt(_)), "{r:?}");
    assert_eq!(r.1, Some(RebuildReason::OverLimit));
    assert_eq!(RebuildReason::OverLimit.as_str(), "over_limit");
    assert_eq!(f.recorded().await, Some(head.id));
    assert_eq!(f.hits("second").await, vec![n.id]);
}

/// A log that cannot be read is not a reason to rebuild (the rebuild reads it too).
#[tokio::test]
async fn an_unreadable_log_is_an_error_and_leaves_the_index_alone() {
    let f = fx().await;
    f.put("first words").await;
    f.indexer.catch_up(&f.ctx).await.unwrap();
    let before = f.recorded().await;
    f.put("second words").await;
    f.store.fail_log.store(true, Ordering::SeqCst);
    assert!(f.indexer.catch_up(&f.ctx).await.is_err());
    assert_eq!(f.recorded().await, before);
    assert_eq!(f.index.len(f.ctx.tenant()).await.unwrap(), 1);
    f.store.fail_log.store(false, Ordering::SeqCst);
    assert_eq!(
        f.indexer.catch_up(&f.ctx).await.unwrap(),
        CatchUp::Applied(1)
    );
}
