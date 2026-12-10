//! Deterministic in-memory backend.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use chrono::{DateTime, Utc};
use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, Node, NodeId, TenantCtx, TenantId, TypeName,
};
use sha2::{Digest, Sha256};

use crate::merge::{Merge, three_way};
use crate::snapshot::{Snapshot, changes_from_diff};
use crate::store::{SearchHit, Store, props_mention};
use crate::types::{
    BranchInfo, Change, ChangeSet, Choice, Commit, Diff, DiffEntry, Item, ItemValue, MergeOutcome,
    MergeResolution, NodeVersion, Purge, Purged, Ref, Replacement, StoreError,
};

mod state;
use state::{State, tokens};

#[cfg(test)]
mod reference;
#[cfg(test)]
mod tests;

struct CommitRec {
    commit: Commit,
    /// Longest path from the root; used to pick the nearest merge base.
    depth: usize,
    snap: Arc<State>,
}

#[derive(Default)]
struct Graph {
    commits: HashMap<CommitId, CommitRec>,
    branches: BTreeMap<BranchName, CommitId>,
    /// Commits whose stored content a purge rewrote.
    redacted: BTreeSet<CommitId>,
}

/// Canonical JSON: object keys sorted, no whitespace.
fn canonical(v: &serde_json::Value, out: &mut String) {
    use serde_json::Value;
    match v {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, &Value> = map.iter().collect();
            out.push('{');
            for (i, (k, v)) in sorted.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                canonical(v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(v, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

fn commit_id(
    tenant: TenantId,
    parents: &[CommitId],
    meta: &CommitMeta,
    changes: &[Change],
) -> Result<CommitId, StoreError> {
    let enc = |e: serde_json::Error| StoreError::Backend(format!("encode commit: {e}"));
    let value = serde_json::json!([
        serde_json::to_value(tenant).map_err(enc)?,
        serde_json::to_value(parents).map_err(enc)?,
        serde_json::to_value(meta).map_err(enc)?,
        serde_json::to_value(changes).map_err(enc)?,
    ]);
    let mut text = String::new();
    canonical(&value, &mut text);
    Ok(CommitId::new(hex::encode(Sha256::digest(text.as_bytes()))))
}

impl Graph {
    fn head(&self, branch: &BranchName) -> Result<&CommitId, StoreError> {
        self.branches
            .get(branch)
            .ok_or_else(|| StoreError::BranchNotFound(branch.to_string()))
    }

    fn rec(&self, id: &CommitId) -> Result<&CommitRec, StoreError> {
        self.commits
            .get(id)
            .ok_or_else(|| StoreError::CommitNotFound(id.to_string()))
    }

    fn resolve(&self, at: &Ref) -> Result<CommitId, StoreError> {
        match at {
            Ref::Branch(b) => self.head(b).cloned(),
            Ref::Commit(c) => self.rec(c).map(|r| r.commit.id.clone()),
        }
    }

    fn snap(&self, at: &Ref) -> Result<Arc<State>, StoreError> {
        let id = self.resolve(at)?;
        Ok(Arc::clone(&self.rec(&id)?.snap))
    }

    /// The commit and all its ancestors.
    fn ancestors(&self, id: &CommitId) -> HashSet<CommitId> {
        let mut seen = HashSet::new();
        let mut stack = vec![id.clone()];
        while let Some(c) = stack.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            if let Some(r) = self.commits.get(&c) {
                stack.extend(r.commit.parents.iter().cloned());
            }
        }
        seen
    }

    /// The commit and every commit that descends from it.
    fn descendants(&self, id: &CommitId) -> HashSet<CommitId> {
        let mut children: HashMap<&CommitId, Vec<&CommitId>> = HashMap::new();
        for rec in self.commits.values() {
            for p in &rec.commit.parents {
                children.entry(p).or_default().push(&rec.commit.id);
            }
        }
        let mut seen: HashSet<CommitId> = HashSet::new();
        let mut stack = vec![id];
        while let Some(c) = stack.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            if let Some(kids) = children.get(c) {
                stack.extend(kids.iter().copied());
            }
        }
        seen
    }

    /// Rewrites every stored version the purge names, in every commit that is not `before`
    /// or its descendant. Computes everything first and applies it at the end, so a failure
    /// leaves the graph as it was.
    ///
    /// Only the nodes the purge names are looked at, in each commit. A node that is the same
    /// allocation in many commits is rewritten once and the rewrite is shared by them, and
    /// the rewritten state re-indexes the node (the erased tokens leave the index with it).
    /// The old allocations are dropped when the commits' states are replaced.
    fn purge(&mut self, purge: &Purge) -> Result<Purged, StoreError> {
        self.rec(&purge.before)?;
        let keep = self.descendants(&purge.before);
        let ids: BTreeSet<NodeId> = purge
            .nodes
            .keys()
            .copied()
            .chain(purge.versions.iter().map(|v| v.node))
            .collect();
        // Old allocation address -> its rewrite (None: unchanged). The old allocations are
        // alive for the whole call, so an address names one node.
        let mut rewrites: HashMap<usize, Option<Arc<Node>>> = HashMap::new();
        let mut rewritten: Vec<(CommitId, State)> = Vec::new();
        let mut versions = 0usize;
        let mut redacted: BTreeSet<CommitId> = BTreeSet::new();
        for (id, rec) in &self.commits {
            if keep.contains(id) {
                continue;
            }
            let mut state: Option<State> = None;
            for node_id in &ids {
                let Some(old) = rec.snap.node(*node_id) else {
                    continue;
                };
                let Some(new) = rewrites
                    .entry(Arc::as_ptr(old) as usize)
                    .or_insert_with(|| redact(old, purge))
                    .clone()
                else {
                    continue;
                };
                if rec.commit.changed_nodes.binary_search(node_id).is_ok() {
                    versions += 1;
                    redacted.insert(id.clone());
                }
                state
                    .get_or_insert_with(|| (*rec.snap).clone())
                    .put_node_arc(new);
            }
            if let Some(state) = state {
                rewritten.push((id.clone(), state));
            }
        }
        for (id, state) in rewritten {
            if let Some(rec) = self.commits.get_mut(&id) {
                rec.snap = Arc::new(state);
            }
        }
        self.redacted.extend(redacted.iter().cloned());
        Ok(Purged {
            versions,
            commits: redacted.into_iter().collect(),
        })
    }

    /// The versions the commits wrote (the commit's changed nodes, as held in its state),
    /// those `keep` accepts, distinct by commit and node.
    fn versions(&self, keep: impl Fn(&Node) -> bool) -> Vec<NodeVersion> {
        let mut out = Vec::new();
        for (id, rec) in &self.commits {
            for node_id in &rec.commit.changed_nodes {
                if let Some(node) = rec.snap.node(*node_id)
                    && keep(node)
                {
                    out.push(NodeVersion {
                        commit: id.clone(),
                        node: (**node).clone(),
                    });
                }
            }
        }
        out
    }

    fn write_commit(
        &mut self,
        tenant: TenantId,
        parents: Vec<CommitId>,
        meta: CommitMeta,
        changes: &[Change],
        snap: State,
    ) -> Result<Commit, StoreError> {
        let id = commit_id(tenant, &parents, &meta, changes)?;
        let mut nodes = BTreeSet::new();
        let mut edges = BTreeSet::new();
        for c in changes {
            match c {
                Change::PutNode(n) => {
                    nodes.insert(n.id);
                }
                Change::DeleteNode(i) => {
                    nodes.insert(*i);
                }
                Change::PutEdge(e) => {
                    edges.insert(e.id);
                }
                Change::DeleteEdge(i) => {
                    edges.insert(*i);
                }
            }
        }
        let mut depth = 0;
        for p in &parents {
            depth = depth.max(self.rec(p)?.depth + 1);
        }
        let commit = Commit {
            id: id.clone(),
            parents,
            meta,
            changed_nodes: nodes.into_iter().collect(),
            changed_edges: edges.into_iter().collect(),
        };
        self.commits.insert(
            id,
            CommitRec {
                commit: commit.clone(),
                depth,
                snap: Arc::new(snap),
            },
        );
        Ok(commit)
    }
}

/// The node as a purge leaves it, or `None` if the purge changes nothing in it.
fn redact(node: &Arc<Node>, purge: &Purge) -> Option<Arc<Node>> {
    let mut new = (**node).clone();
    if let Some(replacement) = purge.nodes.get(&node.id) {
        match replacement {
            Replacement::Props(set) => {
                for (k, v) in set {
                    if let Some(slot) = new.props.get_mut(k) {
                        *slot = v.clone();
                    }
                }
            }
            Replacement::Remove => new.props.clear(),
        }
    } else if let Some(v) = purge
        .versions
        .iter()
        .find(|v| v.node == node.id && v.old == node.props)
    {
        new.props = v.new.clone();
    }
    (new != **node).then(|| Arc::new(new))
}

fn apply_changes(state: &mut State, changes: &[Change]) {
    for c in changes {
        match c {
            Change::PutNode(n) => state.put_node(n.clone()),
            Change::DeleteNode(id) => state.remove_node(*id),
            Change::PutEdge(e) => state.put_edge(e.clone()),
            Change::DeleteEdge(id) => state.remove_edge(*id),
        }
    }
}

/// Every edge must have both endpoints. `state` is the result of applying `changes` to a
/// state that already held that invariant, so only edges the changes wrote and edges at a
/// node they deleted can be wrong. Reports the lowest edge id first, as a full scan would.
fn check_changes(state: &State, changes: &[Change]) -> Result<(), StoreError> {
    let mut candidates: BTreeSet<EdgeId> = BTreeSet::new();
    for c in changes {
        match c {
            Change::PutEdge(e) => {
                candidates.insert(e.id);
            }
            Change::DeleteNode(id) => candidates.extend(state.incident(*id)),
            Change::PutNode(_) | Change::DeleteEdge(_) => {}
        }
    }
    for id in candidates {
        let Some(e) = state.edge(id) else { continue };
        for end in [e.from, e.to] {
            if state.node(end).is_none() {
                return Err(StoreError::DanglingEdge {
                    edge: e.id,
                    missing: end,
                });
            }
        }
    }
    Ok(())
}

fn to_snapshot(state: &State) -> Snapshot {
    Snapshot {
        nodes: state.nodes().map(|n| (n.id, (**n).clone())).collect(),
        edges: state.edges().map(|e| (e.id, (**e).clone())).collect(),
    }
}

/// In-memory store. Clones share state.
///
/// Locking: a short read lock on the tenant map finds the tenant's graph; each tenant has its
/// own mutex, so tenants never wait for each other. A read holds the tenant mutex only to
/// clone an `Arc` of the commit's state (and resolve the ref), then scans without any lock.
/// A commit holds it for the head check, an O(changes) edit of persistent maps and the hash.
#[derive(Clone, Default)]
pub struct MemoryStore {
    inner: Arc<RwLock<HashMap<TenantId, Arc<Mutex<Graph>>>>>,
    /// Node entries `nodes_by_type` has visited, for tests of the type index (spec 0107).
    visited: Arc<AtomicU64>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Total node entries visited by `nodes_by_type` since this store (or any clone of it) was
    /// made. With the type index it equals the number of nodes returned, whatever the graph
    /// size. A test hook; nothing depends on it.
    #[doc(hidden)]
    pub fn typed_visits(&self) -> u64 {
        self.visited.load(Ordering::Relaxed)
    }

    fn graph(&self, ctx: &TenantCtx) -> Result<Arc<Mutex<Graph>>, StoreError> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ctx.tenant())
            .cloned()
            .ok_or(StoreError::GraphNotFound)
    }

    /// Run `f` against the tenant's graph, which must exist.
    fn with<R>(
        &self,
        ctx: &TenantCtx,
        f: impl FnOnce(&mut Graph) -> Result<R, StoreError>,
    ) -> Result<R, StoreError> {
        let graph = self.graph(ctx)?;
        let mut guard = graph.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    /// A handle on the state at `at`; the lock is released before the caller reads it.
    fn state_at(&self, ctx: &TenantCtx, at: &Ref) -> Result<Arc<State>, StoreError> {
        self.with(ctx, |g| g.snap(at))
    }
}

#[async_trait::async_trait]
impl Store for MemoryStore {
    async fn create_graph(&self, ctx: &TenantCtx, meta: CommitMeta) -> Result<Commit, StoreError> {
        let mut all = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if all.contains_key(&ctx.tenant()) {
            return Err(StoreError::GraphExists);
        }
        let mut graph = Graph::default();
        let root = graph.write_commit(ctx.tenant(), Vec::new(), meta, &[], State::default())?;
        graph.branches.insert(BranchName::main(), root.id.clone());
        all.insert(ctx.tenant(), Arc::new(Mutex::new(graph)));
        Ok(root)
    }

    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError> {
        Ok(self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&ctx.tenant()))
    }

    async fn branches(&self, ctx: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        self.with(ctx, |g| {
            Ok(g.branches
                .iter()
                .map(|(name, head)| BranchInfo {
                    name: name.clone(),
                    head: head.clone(),
                })
                .collect())
        })
    }

    async fn create_branch(
        &self,
        ctx: &TenantCtx,
        name: &BranchName,
        from: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        self.with(ctx, |g| {
            if g.branches.contains_key(name) {
                return Err(StoreError::BranchExists(name.to_string()));
            }
            let head = g.resolve(from)?;
            g.branches.insert(name.clone(), head.clone());
            Ok(BranchInfo {
                name: name.clone(),
                head,
            })
        })
    }

    async fn delete_branch(&self, ctx: &TenantCtx, name: &BranchName) -> Result<(), StoreError> {
        self.with(ctx, |g| {
            if name.is_main() {
                return Err(StoreError::ProtectedBranch(name.to_string()));
            }
            g.branches
                .remove(name)
                .map(|_| ())
                .ok_or_else(|| StoreError::BranchNotFound(name.to_string()))
        })
    }

    async fn resolve(&self, ctx: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        self.with(ctx, |g| g.resolve(at))
    }

    async fn commit(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        expected_head: Option<&CommitId>,
        changes: ChangeSet,
        meta: CommitMeta,
    ) -> Result<Commit, StoreError> {
        self.with(ctx, |g| {
            let head = g.head(branch)?.clone();
            if changes.is_empty() {
                return Err(StoreError::EmptyCommit);
            }
            if let Some(expected) = expected_head
                && *expected != head
            {
                return Err(StoreError::HeadMoved {
                    expected: expected.to_string(),
                    actual: head.to_string(),
                });
            }
            // O(1) clone; the edit copies only the paths it touches.
            let mut state = (*g.rec(&head)?.snap).clone();
            apply_changes(&mut state, &changes.changes);
            check_changes(&state, &changes.changes)?;
            let commit = g.write_commit(ctx.tenant(), vec![head], meta, &changes.changes, state)?;
            g.branches.insert(branch.clone(), commit.id.clone());
            Ok(commit)
        })
    }

    async fn merge(
        &self,
        ctx: &TenantCtx,
        source: &BranchName,
        target: &BranchName,
        resolutions: &[MergeResolution],
        meta: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        self.with(ctx, |g| {
            let s_head = g.head(source)?.clone();
            let t_head = g.head(target)?.clone();
            let t_anc = g.ancestors(&t_head);
            if t_anc.contains(&s_head) {
                return Ok(MergeOutcome::UpToDate);
            }
            let s_anc = g.ancestors(&s_head);
            if s_anc.contains(&t_head) {
                g.branches.insert(target.clone(), s_head.clone());
                return Ok(MergeOutcome::FastForward(s_head));
            }
            // Nearest common ancestor: deepest, ties broken by id.
            let mut base_id: Option<(usize, CommitId)> = None;
            for c in t_anc.intersection(&s_anc) {
                let depth = g.rec(c)?.depth;
                let better = match &base_id {
                    None => true,
                    Some((d, id)) => depth > *d || (depth == *d && c < id),
                };
                if better {
                    base_id = Some((depth, c.clone()));
                }
            }
            let (_, base_id) =
                base_id.ok_or_else(|| StoreError::Backend("no common ancestor".to_owned()))?;

            let map: HashMap<Item, Choice> = resolutions
                .iter()
                .map(|r| (r.item, r.choice.clone()))
                .collect();
            // Merge is the one operation that is linear in the graph: `three_way` is defined
            // over whole snapshots. It runs under this tenant's mutex only.
            let base = to_snapshot(&g.rec(&base_id)?.snap);
            let ours_state = Arc::clone(&g.rec(&t_head)?.snap);
            let ours = to_snapshot(&ours_state);
            let theirs = to_snapshot(&g.rec(&s_head)?.snap);
            let merged = match three_way(&base, &ours, &theirs, &map)? {
                Merge::Conflicts(c) => return Ok(MergeOutcome::Conflicts(c)),
                Merge::Clean(s) => s,
            };
            merged.check_integrity()?;
            let changes = changes_from_diff(&ours.diff(&merged));
            // `merged` is `ours` plus these changes; building it from `ours_state` keeps every
            // untouched entry shared with the target's head.
            let mut state = (*ours_state).clone();
            apply_changes(&mut state, &changes);
            let commit =
                g.write_commit(ctx.tenant(), vec![t_head, s_head], meta, &changes, state)?;
            g.branches.insert(target.clone(), commit.id.clone());
            Ok(MergeOutcome::Merged(commit))
        })
    }

    async fn get_commit(&self, ctx: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        self.with(ctx, |g| g.rec(id).map(|r| r.commit.clone()))
    }

    async fn log(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        limit: usize,
    ) -> Result<Vec<Commit>, StoreError> {
        self.with(ctx, |g| {
            let mut cur = Some(g.resolve(at)?);
            let mut out = Vec::new();
            while let Some(id) = cur {
                if out.len() >= limit {
                    break;
                }
                let rec = g.rec(&id)?;
                out.push(rec.commit.clone());
                cur = rec.commit.parents.first().cloned();
            }
            Ok(out)
        })
    }

    async fn commit_at(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        self.with(ctx, |g| {
            let mut cur = Some(g.head(branch)?.clone());
            while let Some(id) = cur {
                let rec = g.rec(&id)?;
                if rec.commit.meta.at <= at {
                    return Ok(Some(id));
                }
                cur = rec.commit.parents.first().cloned();
            }
            Ok(None)
        })
    }

    async fn diff(&self, ctx: &TenantCtx, from: &Ref, to: &Ref) -> Result<Diff, StoreError> {
        let (a, b) = self.with(ctx, |g| Ok((g.snap(from)?, g.snap(to)?)))?;
        let mut node_pairs = b.node_changes(&a);
        node_pairs.sort_by_key(|(o, n)| n.or(*o).map(|x| x.id));
        let mut edge_pairs = b.edge_changes(&a);
        edge_pairs.sort_by_key(|(o, n)| n.or(*o).map(|x| x.id));
        let mut entries = Vec::with_capacity(node_pairs.len() + edge_pairs.len());
        for (o, n) in node_pairs {
            if let Some(id) = n.or(o).map(|x| x.id) {
                entries.push(DiffEntry {
                    item: Item::Node(id),
                    before: o.map(|x| ItemValue::Node((**x).clone())),
                    after: n.map(|x| ItemValue::Node((**x).clone())),
                });
            }
        }
        for (o, n) in edge_pairs {
            if let Some(id) = n.or(o).map(|x| x.id) {
                entries.push(DiffEntry {
                    item: Item::Edge(id),
                    before: o.map(|x| ItemValue::Edge((**x).clone())),
                    after: n.map(|x| ItemValue::Edge((**x).clone())),
                });
            }
        }
        Ok(Diff { entries })
    }

    async fn get_node(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        Ok(self.state_at(ctx, at)?.node(id).map(|n| (**n).clone()))
    }

    async fn get_edge(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        Ok(self.state_at(ctx, at)?.edge(id).map(|e| (**e).clone()))
    }

    async fn nodes_by_type(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        let state = self.state_at(ctx, at)?;
        // The type index yields only the matching nodes; nothing else is visited or copied.
        let out: Vec<Node> = state.nodes_of_type(ty).map(|n| (**n).clone()).collect();
        self.visited.fetch_add(out.len() as u64, Ordering::Relaxed);
        Ok(out)
    }

    async fn edges_from(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        let state = self.state_at(ctx, at)?;
        Ok(state
            .incident(node)
            .filter_map(|id| state.edge(id))
            .filter(|e| e.from == node && ty.is_none_or(|t| e.ty.as_str() == t))
            .map(|e| (**e).clone())
            .collect())
    }

    async fn edges_to(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        let state = self.state_at(ctx, at)?;
        Ok(state
            .incident(node)
            .filter_map(|id| state.edge(id))
            .filter(|e| e.to == node && ty.is_none_or(|t| e.ty.as_str() == t))
            .map(|e| (**e).clone())
            .collect())
    }

    async fn search_text(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        let state = self.state_at(ctx, at)?;
        let q = tokens(query);
        if q.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        // The index gives, per node, how many query tokens it holds; nodes come in id order.
        let mut hits = Vec::new();
        for (id, overlap) in state.overlaps(&q) {
            let Some(n) = state.node(id) else { continue };
            if types.is_some_and(|ts| !ts.contains(&n.ty)) {
                continue;
            }
            hits.push(SearchHit {
                node: id,
                score: overlap as f32 / q.len() as f32,
            });
        }
        // `hits` is in id order; the sort is stable, so ties stay by id.
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(limit);
        Ok(hits)
    }

    async fn purge_history(&self, ctx: &TenantCtx, purge: &Purge) -> Result<Purged, StoreError> {
        self.with(ctx, |g| g.purge(purge))
    }

    async fn redacted_commits(&self, ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.with(ctx, |g| Ok(g.redacted.iter().cloned().collect()))
    }

    async fn node_versions(
        &self,
        ctx: &TenantCtx,
        ids: &[NodeId],
    ) -> Result<Vec<NodeVersion>, StoreError> {
        let wanted: BTreeSet<NodeId> = ids.iter().copied().collect();
        self.with(ctx, |g| Ok(g.versions(|n| wanted.contains(&n.id))))
    }

    async fn node_versions_mentioning(
        &self,
        ctx: &TenantCtx,
        ids: &[NodeId],
    ) -> Result<Vec<NodeVersion>, StoreError> {
        self.with(ctx, |g| {
            Ok(g.versions(|n| ids.iter().any(|id| props_mention(&n.props, *id))))
        })
    }

    async fn edges_to_ever(
        &self,
        ctx: &TenantCtx,
        to: &[NodeId],
        ty: &str,
    ) -> Result<Vec<Edge>, StoreError> {
        let to: BTreeSet<NodeId> = to.iter().copied().collect();
        self.with(ctx, |g| {
            let mut seen: HashSet<EdgeId> = HashSet::new();
            let mut out = Vec::new();
            for rec in g.commits.values() {
                for edge_id in &rec.commit.changed_edges {
                    if let Some(edge) = rec.snap.edge(*edge_id)
                        && edge.ty.as_str() == ty
                        && to.contains(&edge.to)
                        && seen.insert(edge.id)
                    {
                        out.push((**edge).clone());
                    }
                }
            }
            Ok(out)
        })
    }
}
