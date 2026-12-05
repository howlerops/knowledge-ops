//! The `Store` trait and typed read helpers.

use chrono::{DateTime, Utc};
use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, KernelType, Node, NodeId, Record, TenantCtx,
    TypeName,
};

use crate::types::{
    BranchInfo, ChangeSet, Commit, Diff, MergeOutcome, MergeResolution, Purge, PurgeBlock, Purged, Ref,
    StoreError,
};

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub node: NodeId,
    pub score: f32,
}

/// Versioned property graph per tenant with an append-only commit ledger.
#[async_trait::async_trait]
pub trait Store: Send + Sync {
    // lifecycle
    async fn create_graph(&self, ctx: &TenantCtx, meta: CommitMeta) -> Result<Commit, StoreError>;
    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError>;
    // branches
    async fn branches(&self, ctx: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError>;
    async fn create_branch(
        &self,
        ctx: &TenantCtx,
        name: &BranchName,
        from: &Ref,
    ) -> Result<BranchInfo, StoreError>;
    async fn delete_branch(&self, ctx: &TenantCtx, name: &BranchName) -> Result<(), StoreError>;
    async fn resolve(&self, ctx: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError>;
    // writes
    async fn commit(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        expected_head: Option<&CommitId>,
        changes: ChangeSet,
        meta: CommitMeta,
    ) -> Result<Commit, StoreError>;
    async fn merge(
        &self,
        ctx: &TenantCtx,
        source: &BranchName,
        target: &BranchName,
        resolutions: &[MergeResolution],
        meta: CommitMeta,
    ) -> Result<MergeOutcome, StoreError>;
    // history
    async fn get_commit(&self, ctx: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError>;
    async fn log(&self, ctx: &TenantCtx, at: &Ref, limit: usize)
    -> Result<Vec<Commit>, StoreError>;
    async fn commit_at(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError>;
    async fn diff(&self, ctx: &TenantCtx, from: &Ref, to: &Ref) -> Result<Diff, StoreError>;
    // reads
    async fn get_node(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError>;
    async fn get_edge(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError>;
    async fn nodes_by_type(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError>;
    async fn edges_from(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError>;
    async fn edges_to(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError>;
    async fn search_text(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError>;

    // erasure (ADR 0014)

    /// Rewrites stored history in place so that the text named by `purge` is gone from every
    /// older version, on every branch (see [`Purge`] for what "older" means). Commit ids,
    /// parents, metadata and order do not change; the commits whose stored content was
    /// rewritten are remembered (see [`Store::redacted_commits`]). Idempotent and atomic: on
    /// an error nothing was rewritten. Never touches another tenant's graph.
    ///
    /// This is a system operation: the store does not authorize, the caller (`ko-graph`)
    /// does. A backend that cannot do it returns [`StoreError::Unsupported`], which is the
    /// default, so the erasure stays visibly pending.
    async fn purge_history(&self, _ctx: &TenantCtx, _purge: &Purge) -> Result<Purged, StoreError> {
        Err(StoreError::Unsupported)
    }

    /// The commits whose stored content was rewritten by a purge, sorted by id. Anything that
    /// verifies commit hashes must skip these and say so. `Unsupported` by default.
    async fn redacted_commits(&self, _ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        Err(StoreError::Unsupported)
    }

    /// Whether the store would refuse [`Store::purge_history`] because the storage under it
    /// cannot do the purge safely (spec 0082), as opposed to a purge that merely failed.
    /// `None` when it would run. Cheap and repeatable: it must not wait for a running purge
    /// or write tenant knowledge. `None` by default.
    async fn purge_blocked(&self, _ctx: &TenantCtx) -> Result<Option<PurgeBlock>, StoreError> {
        Ok(None)
    }
}

/// Typed read helper.
pub async fn get_record<T: KernelType>(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    id: NodeId,
) -> Result<Option<Record<T>>, StoreError> {
    match store.get_node(ctx, at, id).await? {
        Some(node) => Ok(Some(Record::from_node(&node)?)),
        None => Ok(None),
    }
}

/// All nodes of type `T`, decoded, sorted by id.
pub async fn records_of<T: KernelType>(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
) -> Result<Vec<Record<T>>, StoreError> {
    let nodes = store
        .nodes_by_type(ctx, at, &TypeName::new(T::TYPE))
        .await?;
    let mut out = Vec::with_capacity(nodes.len());
    for node in &nodes {
        out.push(Record::from_node(node)?);
    }
    Ok(out)
}
