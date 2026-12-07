//! The text index behind `View::search` (spec 0143, ADR 0017).
//!
//! `ko-graph` and `ko-index` are in the same layer, so the graph only knows the
//! `ko_graph::TextSearch` trait; this crate sees both and implements it over
//! `ko_index::TextIndexer` and `TextIndex`. Everything is keyed by the tenant of the caller's
//! `TenantCtx`; the indexer runs as the system for that tenant. A hit is a candidate id: the
//! caller's view reads it, and that read is the permission check.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use ko_graph::{GraphError, TextSearch};
use ko_index::{CatchUp, IndexError, TextIndex, TextIndexer};
use ko_kernel::{Actor, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::{Commit, Store, StoreError};
use tokio::sync::Mutex as AsyncMutex;

/// The tenant's text index, kept in step with `main`.
pub struct TextIndexing {
    indexer: TextIndexer,
    index: Arc<dyn TextIndex>,
    /// One catch-up at a time per tenant: concurrent searches wait for the one running.
    locks: Mutex<HashMap<TenantId, Arc<AsyncMutex<()>>>>,
}

impl TextIndexing {
    pub fn new(store: Arc<dyn Store>, index: Arc<dyn TextIndex>) -> Self {
        Self {
            indexer: TextIndexer::new(store, index.clone()),
            index,
            locks: Mutex::new(HashMap::new()),
        }
    }

    /// The index itself (erasure purges it).
    pub fn index(&self) -> &Arc<dyn TextIndex> {
        &self.index
    }

    pub fn indexer(&self) -> &TextIndexer {
        &self.indexer
    }

    fn system(ctx: &TenantCtx) -> TenantCtx {
        TenantCtx::new(ctx.tenant(), ctx.region().clone(), Actor::System)
    }

    fn lock_of(&self, tenant: TenantId) -> Arc<AsyncMutex<()>> {
        self.locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(tenant)
            .or_default()
            .clone()
    }

    /// Makes the tenant's index reflect the head of `main`: nothing when it does, the diff
    /// after another process's commit, a rebuild when it is empty. One at a time per tenant.
    pub async fn catch_up(&self, ctx: &TenantCtx) -> Result<CatchUp, IndexError> {
        let lock = self.lock_of(ctx.tenant());
        let _held = lock.lock().await;
        self.indexer.catch_up(&Self::system(ctx)).await
    }

    /// Drops the tenant's index; the next search builds it again.
    pub async fn clear(&self, ctx: &TenantCtx) -> Result<(), IndexError> {
        let lock = self.lock_of(ctx.tenant());
        let _held = lock.lock().await;
        self.index.clear(ctx.tenant()).await
    }

    /// Runs `f` with the tenant's lock held (erasure rewrites the index files).
    pub async fn exclusive<T>(
        &self,
        ctx: &TenantCtx,
        f: impl std::future::Future<Output = T>,
    ) -> T {
        let lock = self.lock_of(ctx.tenant());
        let _held = lock.lock().await;
        f.await
    }

    async fn apply(&self, ctx: &TenantCtx, commit: &Commit) -> Result<(), IndexError> {
        let lock = self.lock_of(ctx.tenant());
        let _held = lock.lock().await;
        let sys = Self::system(ctx);
        let Some(at) = self.index.commit(ctx.tenant()).await? else {
            // Nothing built yet: the first search builds it.
            return Ok(());
        };
        if at == commit.id {
            return Ok(());
        }
        if commit.parents.as_slice() == std::slice::from_ref(&at) {
            self.indexer.apply(&sys, commit).await?;
        } else {
            // Another process committed in between, or this is a merge: take the difference.
            self.indexer.catch_up(&sys).await?;
        }
        Ok(())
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
        self.index
            .search(ctx.tenant(), query, types, limit)
            .await
            .map_err(|e| graph_err(&e))
    }

    async fn committed(&self, ctx: &TenantCtx, commit: &Commit) {
        if let Err(e) = self.apply(ctx, commit).await {
            tracing::warn!(tenant = %ctx.tenant(), error = %e, "text index update failed; it catches up at the next search");
        }
    }
}
