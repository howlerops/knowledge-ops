//! Read views: every result passes through the authorizer.

use std::collections::HashMap;
use std::sync::Mutex;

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
    /// Per-view read memo (see [`View::with_memo`]); `None` unless asked for.
    memo: Option<Mutex<HashMap<NodeId, Option<Authorized<Node>>>>>,
    /// Opened at the branch `main` (see [`View::search`]).
    on_main: bool,
}

impl View {
    pub(crate) fn new(
        graph: Graph,
        ctx: TenantCtx,
        commit: CommitId,
        principal: Principal,
        scopes: ScopeTable,
        on_main: bool,
    ) -> Self {
        Self {
            graph,
            ctx,
            commit,
            principal,
            scopes,
            memo: None,
            on_main,
        }
    }

    /// Makes this view remember what `node` (and the by-property reads) return, so one node is
    /// read from the store once per view. For one request: a view is fixed at one commit and one
    /// principal, and the memo lives and dies with it, so it is never shared across principals,
    /// commits or tenants, and it holds only what `present` already let this principal read. A
    /// Source is never remembered (its content is opened with a key that can be shredded). Not
    /// for a view kept for long: an erasure after the read is not seen by a remembered Claim.
    pub fn with_memo(mut self) -> Self {
        self.memo = Some(Mutex::new(HashMap::new()));
        self
    }

    fn remembered(&self, id: NodeId) -> Option<Option<Authorized<Node>>> {
        let memo = self.memo.as_ref()?;
        memo.lock().ok()?.get(&id).cloned()
    }

    fn remember(&self, id: NodeId, read: &Option<Authorized<Node>>) {
        let Some(memo) = &self.memo else { return };
        if read
            .as_ref()
            .is_some_and(|n| n.ty.as_str() == KernelSource::TYPE)
        {
            return;
        }
        if let Ok(mut m) = memo.lock() {
            m.insert(id, read.clone());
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
        if let Some(read) = self.remembered(id) {
            return Ok(read);
        }
        let node = self.graph.store.get_node(&self.ctx, &self.at(), id).await?;
        let read = match node {
            Some(n) => self.present(n).await?,
            None => None,
        };
        self.remember(id, &read);
        Ok(read)
    }

    /// One entry per id, in order: `None` where the node does not exist at the view or the
    /// principal may not read it (exactly what [`View::node`] returns for each, spec 0148).
    /// The ids the memo does not already hold are read in one store call (`Store::get_nodes`);
    /// each is then given the same decision as in `node` and remembered the same way.
    pub async fn nodes(&self, ids: &[NodeId]) -> Result<Vec<Option<Authorized<Node>>>, GraphError> {
        let mut known: HashMap<NodeId, Option<Authorized<Node>>> = HashMap::new();
        let mut wanted: Vec<NodeId> = Vec::new();
        for id in ids {
            if known.contains_key(id) || wanted.contains(id) {
                continue;
            }
            match self.remembered(*id) {
                Some(read) => {
                    known.insert(*id, read);
                }
                None => wanted.push(*id),
            }
        }
        if !wanted.is_empty() {
            let nodes = self
                .graph
                .store
                .get_nodes(&self.ctx, &self.at(), &wanted)
                .await?;
            // The claims among them are checked for an erasure together (one read of the head
            // of `main` for all, spec 0201), as `present` does for one.
            let claim_at: Vec<usize> = nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.as_ref().is_some_and(|n| n.ty.as_str() == Claim::TYPE))
                .map(|(i, _)| i)
                .collect();
            let mut nodes = nodes;
            if claim_at.len() > 1 {
                let claims: Vec<Node> = claim_at.iter().filter_map(|i| nodes[*i].take()).collect();
                let redacted = self
                    .graph
                    .redact_erased_many(&self.ctx, &self.commit, claims)
                    .await?;
                for (i, node) in claim_at.iter().zip(redacted) {
                    nodes[*i] = Some(node);
                }
            }
            let batched: std::collections::HashSet<usize> = if claim_at.len() > 1 {
                claim_at.into_iter().collect()
            } else {
                Default::default()
            };
            for (i, (id, node)) in wanted.iter().zip(nodes).enumerate() {
                let read = match node {
                    Some(n) if batched.contains(&i) => self.authorize(n),
                    Some(n) => self.present(n).await?,
                    None => None,
                };
                self.remember(*id, &read);
                known.insert(*id, read);
            }
        }
        Ok(ids
            .iter()
            .map(|id| known.get(id).cloned().flatten())
            .collect())
    }

    /// True when every id names a node this view's principal may read and none of them is an
    /// erased claim (spec 0218). Text built earlier from several nodes (a pack summary, a
    /// conflict summary, an earlier answer) may be shown to this principal only when this holds
    /// for everything it was built from: a relabel or an erasure then counts at once, not when
    /// the text is rebuilt. One store call for the ids not yet remembered ([`View::nodes`]).
    pub async fn all_still_readable(&self, ids: &[NodeId]) -> Result<bool, GraphError> {
        if ids.is_empty() {
            return Ok(true);
        }
        Ok(self.nodes(ids).await?.iter().all(|n| {
            n.as_ref()
                .is_some_and(|n| !crate::sources::is_erased_claim(n))
        }))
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

    /// The nodes of type `ty` whose top-level property `key` equals `value` (or, for an array
    /// property, contains it), readable by this view's principal: exactly `nodes_of_type(ty)`
    /// restricted to the nodes whose STORED property matches, sorted by node id, but read with
    /// `Store::nodes_by_prop` (an index on a backend that has one) instead of a listing of the
    /// type. Every node goes through the same `present` as `nodes_of_type`, so an unreadable
    /// node is missing, never an error. `value` must be a scalar (`StoreError::Unsupported`
    /// otherwise). The match is on the stored node: a Claim's `statement` or `object` blanked
    /// by an erasure is matched by what is stored, not by the blanked text.
    pub async fn nodes_by_prop(
        &self,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Authorized<Node>>, GraphError> {
        let nodes = self
            .graph
            .store
            .nodes_by_prop(&self.ctx, &self.at(), ty, key, value)
            .await?;
        self.present_all(nodes).await
    }

    /// [`View::nodes_by_prop`] on a nested property: `path` is object keys from the top of the
    /// props (`["object", "node"]`), as `Store::nodes_by_prop_path`.
    pub async fn nodes_by_prop_path(
        &self,
        ty: &TypeName,
        path: &[&str],
        value: &serde_json::Value,
    ) -> Result<Vec<Authorized<Node>>, GraphError> {
        let nodes = self
            .graph
            .store
            .nodes_by_prop_path(&self.ctx, &self.at(), ty, path, value)
            .await?;
        self.present_all(nodes).await
    }

    /// [`View::nodes_by_prop`], decoded as `T` (like [`View::records`]).
    pub async fn records_by_prop<T: KernelType>(
        &self,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Authorized<Record<T>>>, GraphError> {
        let nodes = self
            .nodes_by_prop(&TypeName::new(T::TYPE), key, value)
            .await?;
        let mut out = Vec::with_capacity(nodes.len());
        for n in nodes {
            out.push(n.try_map(|n| Record::<T>::from_node(&n))?);
        }
        Ok(out)
    }

    async fn present_all(&self, nodes: Vec<Node>) -> Result<Vec<Authorized<Node>>, GraphError> {
        let mut out = Vec::with_capacity(nodes.len());
        for n in nodes {
            let id = n.id;
            if let Some(n) = self.present(n).await? {
                self.remember(id, &Some(n.clone()));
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
    ///
    /// A view opened at the branch `main` of a graph with a text index asks the index for
    /// candidate ids; every other view (another branch, a pinned commit, a graph without an
    /// index) uses `Store::search_text`. Either way each candidate is read through
    /// [`View::nodes`] (one store call for all the candidates of a round), so
    /// what the principal may not read, or what is not in this view's commit, is dropped.
    ///
    /// The index reflects the head of `main` at the time of the search, which may be a few
    /// commits past this view's when others are writing. That is deliberate: under constant
    /// writes a view is almost never at the head, and falling back to the store's search then
    /// would bring back the cost the index removes. The effect is bounded by the view's short
    /// life: a node changed since the view opened is ranked by its newer text and read at the
    /// view's commit; one deleted since is not a candidate.
    pub async fn search(
        &self,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(Authorized<Node>, f32)>, GraphError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let text = match &self.graph.text {
            Some(t) if self.on_main => Some(t.clone()),
            _ => None,
        };
        let mut fetch = limit.max(8);
        loop {
            let hits: Vec<(NodeId, f32)> = match &text {
                Some(t) => t.search(&self.ctx, query, types, fetch).await?,
                None => self
                    .graph
                    .store
                    .search_text(&self.ctx, &self.at(), query, types, fetch)
                    .await?
                    .into_iter()
                    .map(|h| (h.node, h.score))
                    .collect(),
            };
            let exhausted = hits.len() < fetch;
            let ids: Vec<NodeId> = hits.iter().map(|(id, _)| *id).collect();
            let read = self.nodes(&ids).await?;
            let mut out = Vec::new();
            for ((_, score), node) in hits.into_iter().zip(read) {
                if let Some(n) = node {
                    out.push((n, score));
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
