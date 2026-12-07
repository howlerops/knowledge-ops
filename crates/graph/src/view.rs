//! Read views: every result passes through the authorizer.

use ko_kernel::{
    Claim, CommitId, Edge, KernelType, Node, NodeId, Record, ScopeId, ScopeKind,
    Source as KernelSource, TenantCtx, TypeName,
};
use ko_policy::{Action, Authorized, Principal};
use ko_store::Ref;

use crate::cache::ScopeTable;
use crate::error::GraphError;
use crate::graph::Graph;

/// A read view pinned to one commit, for one principal.
pub struct View {
    graph: Graph,
    ctx: TenantCtx,
    commit: CommitId,
    principal: Principal,
    scopes: ScopeTable,
}

impl View {
    pub(crate) fn new(
        graph: Graph,
        ctx: TenantCtx,
        commit: CommitId,
        principal: Principal,
        scopes: ScopeTable,
    ) -> Self {
        Self {
            graph,
            ctx,
            commit,
            principal,
            scopes,
        }
    }

    fn at(&self) -> Ref {
        Ref::Commit(self.commit.clone())
    }

    fn authorize(&self, node: Node) -> Option<Authorized<Node>> {
        self.graph
            .authorizer
            .authorize_node(&self.principal, Action::Read, &*self.scopes, node)
            .ok()
    }

    /// Authorizes `node`; a readable Source with sealed content is opened first (`Inline`, or
    /// `Shredded` when its key is gone), so callers never see ciphertext. Labels and scopes
    /// are unchanged by opening, so the check is made on the opened node as well.
    async fn present(&self, node: Node) -> Result<Option<Authorized<Node>>, GraphError> {
        if node.ty.as_str() == Claim::TYPE {
            // An erased claim reads as erased at every commit, not only at head.
            let node = self.graph.redact_erased(&self.ctx, node).await?;
            return Ok(self.authorize(node));
        }
        if node.ty.as_str() != KernelSource::TYPE {
            return Ok(self.authorize(node));
        }
        if self.authorize(node.clone()).is_none() {
            return Ok(None);
        }
        let opened = self.graph.open_node(&self.ctx, node).await?;
        Ok(self.authorize(opened))
    }

    pub fn principal(&self) -> &Principal {
        &self.principal
    }

    pub fn commit(&self) -> &CommitId {
        &self.commit
    }

    /// `None` when the node does not exist OR the principal may not read it (no existence leak).
    pub async fn node(&self, id: NodeId) -> Result<Option<Authorized<Node>>, GraphError> {
        let node = self.graph.store.get_node(&self.ctx, &self.at(), id).await?;
        match node {
            Some(n) => self.present(n).await,
            None => Ok(None),
        }
    }

    pub async fn record<T: KernelType>(
        &self,
        id: NodeId,
    ) -> Result<Option<Authorized<Record<T>>>, GraphError> {
        match self.node(id).await? {
            Some(n) if n.ty.as_str() == T::TYPE => {
                Ok(Some(n.try_map(|n| Record::<T>::from_node(&n))?))
            }
            _ => Ok(None),
        }
    }

    pub async fn records<T: KernelType>(&self) -> Result<Vec<Authorized<Record<T>>>, GraphError> {
        let nodes = self.nodes_of_type(&TypeName::new(T::TYPE)).await?;
        let mut out = Vec::with_capacity(nodes.len());
        for n in nodes {
            out.push(n.try_map(|n| Record::<T>::from_node(&n))?);
        }
        Ok(out)
    }

    pub async fn nodes_of_type(&self, ty: &TypeName) -> Result<Vec<Authorized<Node>>, GraphError> {
        let nodes = self
            .graph
            .store
            .nodes_by_type(&self.ctx, &self.at(), ty)
            .await?;
        let mut out = Vec::with_capacity(nodes.len());
        for n in nodes {
            if let Some(n) = self.present(n).await? {
                out.push(n);
            }
        }
        Ok(out)
    }

    /// Outgoing edges whose target is readable, with the target. Empty when `id` itself is
    /// missing or unreadable.
    pub async fn out(
        &self,
        id: NodeId,
        edge_ty: Option<&str>,
    ) -> Result<Vec<(Edge, Authorized<Node>)>, GraphError> {
        if self.node(id).await?.is_none() {
            return Ok(Vec::new());
        }
        let edges = self
            .graph
            .store
            .edges_from(&self.ctx, &self.at(), id, edge_ty)
            .await?;
        let mut out = Vec::new();
        for e in edges {
            if let Some(n) = self.node(e.to).await? {
                out.push((e, n));
            }
        }
        Ok(out)
    }

    /// Incoming edges whose source is readable, with the source. Empty when `id` itself is
    /// missing or unreadable.
    pub async fn inn(
        &self,
        id: NodeId,
        edge_ty: Option<&str>,
    ) -> Result<Vec<(Edge, Authorized<Node>)>, GraphError> {
        if self.node(id).await?.is_none() {
            return Ok(Vec::new());
        }
        let edges = self
            .graph
            .store
            .edges_to(&self.ctx, &self.at(), id, edge_ty)
            .await?;
        let mut out = Vec::new();
        for e in edges {
            if let Some(n) = self.node(e.from).await? {
                out.push((e, n));
            }
        }
        Ok(out)
    }

    /// Filters hits before applying `limit`, so hidden hits never shorten the result.
    pub async fn search(
        &self,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(Authorized<Node>, f32)>, GraphError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut fetch = limit.max(8);
        loop {
            let hits = self
                .graph
                .store
                .search_text(&self.ctx, &self.at(), query, types, fetch)
                .await?;
            let exhausted = hits.len() < fetch;
            let mut out = Vec::new();
            for h in hits {
                if let Some(n) = self.node(h.node).await? {
                    out.push((n, h.score));
                    if out.len() == limit {
                        return Ok(out);
                    }
                }
            }
            if exhausted {
                return Ok(out);
            }
            fetch = fetch.saturating_mul(2);
        }
    }

    pub fn scope_kind(&self, scope: ScopeId) -> Option<ScopeKind> {
        self.scopes.get(&scope).cloned()
    }

    /// The whole scope table of this view's commit (what a fresh listing of the commit's
    /// `Scope` nodes returns).
    pub fn scope_table(&self) -> &std::collections::BTreeMap<ScopeId, ScopeKind> {
        &self.scopes
    }

    /// Scope id for a kind, if it exists in this view's commit.
    pub fn scope_for(&self, kind: &ScopeKind) -> Option<ScopeId> {
        self.scopes
            .iter()
            .find(|(_, k)| *k == kind)
            .map(|(id, _)| *id)
    }
}
