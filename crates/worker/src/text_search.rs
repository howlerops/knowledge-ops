//! The text index behind `View::search` (spec 0143, ADR 0017).
//!
//! `ko-graph` and `ko-index` are in the same layer, so the graph only knows the
//! `ko_graph::TextSearch` trait; this crate sees both and implements it over
//! `ko_index::TextIndexer` and `TextIndex`. Everything is keyed by the tenant of the caller's
//! `TenantCtx`; the indexer runs as the system for that tenant. A hit is a candidate id: the
//! caller's view reads it, and that read is the permission check.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ko_graph::{GraphError, TextSearch};
use ko_index::{CatchUp, IndexError, TextIndex, TextIndexer};
use ko_kernel::{Actor, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::{Commit, Store, StoreError};
use tokio::sync::{Mutex as AsyncMutex, Notify};

/// What the catch-ups of one `TextIndexing` have done (spec 0146).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextIndexStats {
    /// Catch-ups that found the index at head.
    pub current: u64,
    /// Catch-ups that applied changes.
    pub applied: u64,
    /// Catch-ups that rebuilt.
    pub rebuilt: u64,
    /// Nodes read by applied catch-ups.
    pub nodes: u64,
}

#[derive(Default)]
struct Counters {
    current: AtomicU64,
    applied: AtomicU64,
    rebuilt: AtomicU64,
    nodes: AtomicU64,
}

/// A tenant's background catch-up. `queued`: a task exists that has not yet started its
/// catch-up, so a commit announced now is covered by it.
#[derive(Default)]
struct Pending {
    queued: bool,
}

struct Inner {
    indexer: TextIndexer,
    index: Arc<dyn TextIndex>,
    /// One catch-up at a time per tenant: concurrent searches wait for the one running.
    locks: Mutex<HashMap<TenantId, Arc<AsyncMutex<()>>>>,
    pending: Mutex<HashMap<TenantId, Pending>>,
    stats: Counters,
    /// Background tasks queued or running; `settle` waits for zero.
    tasks: AtomicUsize,
    idle: Notify,
}

/// Counts a background task for as long as it lives, also if it is dropped or panics.
struct TaskGuard(Arc<Inner>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        if self.0.tasks.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.idle.notify_waiters();
        }
    }
}

/// The tenant's text index, kept in step with `main`.
pub struct TextIndexing {
    inner: Arc<Inner>,
}

fn system(ctx: &TenantCtx) -> TenantCtx {
    TenantCtx::new(ctx.tenant(), ctx.region().clone(), Actor::System)
}

impl Inner {
    fn lock_of(&self, tenant: TenantId) -> Arc<AsyncMutex<()>> {
        self.locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(tenant)
            .or_default()
            .clone()
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<TenantId, Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A catch-up for `ctx`'s tenant; the caller holds the tenant's lock. Counted and logged
    /// (tenant, outcome and count only: no text, no query).
    async fn run(&self, ctx: &TenantCtx) -> Result<CatchUp, IndexError> {
        // The head a catch-up works to is the head of `main` now, never one a job's read scope
        // remembered (spec 0167): a stale head makes an index that is ahead look foreign.
        let (outcome, why) =
            ko_store::job_reads::outside_scope(self.indexer.catch_up_with_reason(&system(ctx)))
                .await?;
        match outcome {
            CatchUp::Current => {
                self.stats.current.fetch_add(1, Ordering::Relaxed);
                tracing::debug!(tenant = %ctx.tenant(), outcome = "current", count = 0usize, "text index catch-up");
            }
            CatchUp::Applied(n) => {
                self.stats.applied.fetch_add(1, Ordering::Relaxed);
                self.stats.nodes.fetch_add(n as u64, Ordering::Relaxed);
                tracing::debug!(tenant = %ctx.tenant(), outcome = "applied", count = n, "text index catch-up");
            }
            CatchUp::Rebuilt(n) => {
                self.stats.rebuilt.fetch_add(1, Ordering::Relaxed);
                let why = why.map_or("unknown", ko_index::RebuildReason::as_str);
                tracing::info!(tenant = %ctx.tenant(), outcome = "rebuilt", reason = why, count = n, "text index catch-up");
            }
        }
        Ok(outcome)
    }

    /// The background task: waits for the tenant's lock, clears the mark, then catches up.
    /// Commits announced from then on queue at most one more task.
    async fn background(self: Arc<Self>, ctx: TenantCtx) {
        // The guard owns the handle, so it is the last thing the task lets go of.
        let guard = TaskGuard(self);
        let this = &guard.0;
        let lock = this.lock_of(ctx.tenant());
        let _held = lock.lock().await;
        if let Some(p) = this.pending().get_mut(&ctx.tenant()) {
            p.queued = false;
        }
        // Nothing built yet: the first search builds it.
        match this.index.commit(ctx.tenant()).await {
            Ok(Some(_)) => {}
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(tenant = %ctx.tenant(), error = %e, "text index update failed; it catches up at the next search");
                return;
            }
        }
        if let Err(e) = this.run(&ctx).await {
            tracing::warn!(tenant = %ctx.tenant(), error = %e, "text index update failed; it catches up at the next search");
        }
    }
}

impl TextIndexing {
    pub fn new(store: Arc<dyn Store>, index: Arc<dyn TextIndex>) -> Self {
        Self {
            inner: Arc::new(Inner {
                indexer: TextIndexer::new(store, index.clone()),
                index,
                locks: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                stats: Counters::default(),
                tasks: AtomicUsize::new(0),
                idle: Notify::new(),
            }),
        }
    }

    /// The index itself (erasure purges it).
    pub fn index(&self) -> &Arc<dyn TextIndex> {
        &self.inner.index
    }

    pub fn indexer(&self) -> &TextIndexer {
        &self.inner.indexer
    }

    /// What the catch-ups (searches and background) have done so far.
    pub fn stats(&self) -> TextIndexStats {
        let s = &self.inner.stats;
        TextIndexStats {
            current: s.current.load(Ordering::Relaxed),
            applied: s.applied.load(Ordering::Relaxed),
            rebuilt: s.rebuilt.load(Ordering::Relaxed),
            nodes: s.nodes.load(Ordering::Relaxed),
        }
    }

    /// Waits until no background catch-up is queued or running.
    pub async fn settle(&self) {
        loop {
            let notified = self.inner.idle.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.inner.tasks.load(Ordering::SeqCst) == 0 {
                return;
            }
            notified.await;
        }
    }

    /// Makes the tenant's index reflect the head of `main`: nothing when it does, the commits
    /// since its own after a commit it has not seen, a rebuild when it is empty. One at a time
    /// per tenant.
    pub async fn catch_up(&self, ctx: &TenantCtx) -> Result<CatchUp, IndexError> {
        let lock = self.inner.lock_of(ctx.tenant());
        let _held = lock.lock().await;
        self.inner.run(ctx).await
    }

    /// Drops the tenant's index; the next search builds it again.
    pub async fn clear(&self, ctx: &TenantCtx) -> Result<(), IndexError> {
        let lock = self.inner.lock_of(ctx.tenant());
        let _held = lock.lock().await;
        self.inner.index.clear(ctx.tenant()).await
    }

    /// Runs `f` with the tenant's lock held (erasure rewrites the index files).
    pub async fn exclusive<T>(
        &self,
        ctx: &TenantCtx,
        f: impl std::future::Future<Output = T>,
    ) -> T {
        let lock = self.inner.lock_of(ctx.tenant());
        let _held = lock.lock().await;
        f.await
    }
}

fn graph_err(e: &IndexError) -> GraphError {
    // No text in the message: the index never holds any, and the query is not echoed.
    tracing::warn!(error = %e, "text index search failed");
    GraphError::Store(StoreError::Backend("text index unavailable".to_owned()))
}

#[async_trait]
impl TextSearch for TextIndexing {
    async fn search(
        &self,
        ctx: &TenantCtx,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, GraphError> {
        self.catch_up(ctx).await.map_err(|e| graph_err(&e))?;
        self.inner
            .index
            .search(ctx.tenant(), query, types, limit)
            .await
            .map_err(|e| graph_err(&e))
    }

    /// Makes sure one background catch-up is queued for the tenant. No store read, no index
    /// write and no lock here: the save that announced the commit is not slowed by the index.
    /// Without a tokio runtime nothing is queued (the next search catches up).
    async fn committed(&self, ctx: &TenantCtx, _commit: &Commit) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let inner = &self.inner;
        {
            let mut pending = inner.pending();
            let p = pending.entry(ctx.tenant()).or_default();
            if p.queued {
                return;
            }
            p.queued = true;
            inner.tasks.fetch_add(1, Ordering::SeqCst);
        }
        runtime.spawn(inner.clone().background(system(ctx)));
    }
}
