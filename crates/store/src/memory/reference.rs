//! The pre-0094 in-memory store, kept verbatim as the test-only reference for the differential test.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, Node, NodeId, TenantCtx, TenantId, TypeName,
};
use sha2::{Digest, Sha256};

use crate::merge::{Merge, three_way};
use crate::snapshot::{Snapshot, changes_from_diff};
use crate::store::{SearchHit, Store};
use crate::types::{
    BranchInfo, Change, ChangeSet, Choice, Commit, Diff, Item, MergeOutcome, MergeResolution,
    Purge, Purged, Ref, Replacement, StoreError,
};

struct CommitRec {
    commit: Commit,
    /// Longest path from the root; used to pick the nearest merge base.
    depth: usize,
    snap: Arc<Snapshot>,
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

    fn snap(&self, at: &Ref) -> Result<Arc<Snapshot>, StoreError> {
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
    fn purge(&mut self, purge: &Purge) -> Result<Purged, StoreError> {
        self.rec(&purge.before)?;
        let keep = self.descendants(&purge.before);
        let mut rewritten: Vec<(CommitId, Snapshot)> = Vec::new();
        let mut versions = 0usize;
        let mut redacted: BTreeSet<CommitId> = BTreeSet::new();
        for (id, rec) in &self.commits {
            if keep.contains(id) {
                continue;
            }
            let mut snap: Option<Snapshot> = None;
            for node in rec.snap.nodes.values() {
                let mut new = node.clone();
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
                if new == *node {
                    continue;
                }
                if rec.commit.changed_nodes.binary_search(&node.id).is_ok() {
                    versions += 1;
                    redacted.insert(id.clone());
                }
                snap.get_or_insert_with(|| (*rec.snap).clone())
                    .nodes
                    .insert(node.id, new);
            }
            if let Some(snap) = snap {
                rewritten.push((id.clone(), snap));
            }
        }
        for (id, snap) in rewritten {
            if let Some(rec) = self.commits.get_mut(&id) {
                rec.snap = Arc::new(snap);
            }
        }
        self.redacted.extend(redacted.iter().cloned());
        Ok(Purged {
            versions,
            commits: redacted.into_iter().collect(),
        })
    }

    fn write_commit(
        &mut self,
        tenant: TenantId,
        parents: Vec<CommitId>,
        meta: CommitMeta,
        changes: &[Change],
        snap: Snapshot,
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

fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn collect_strings(v: &serde_json::Value, out: &mut BTreeSet<String>) {
    match v {
        serde_json::Value::String(s) => out.extend(tokens(s)),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        serde_json::Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

/// In-memory store. Clones share state.
#[derive(Clone, Default)]
pub struct ReferenceStore {
    inner: Arc<Mutex<HashMap<TenantId, Graph>>>,
}

impl ReferenceStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<TenantId, Graph>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run `f` against the tenant's graph, which must exist.
    fn with<R>(
        &self,
        ctx: &TenantCtx,
        f: impl FnOnce(&mut Graph) -> Result<R, StoreError>,
    ) -> Result<R, StoreError> {
        let mut all = self.lock();
        let graph = all
            .get_mut(&ctx.tenant())
            .ok_or(StoreError::GraphNotFound)?;
        f(graph)
    }
}

#[async_trait::async_trait]
impl Store for ReferenceStore {
    async fn create_graph(&self, ctx: &TenantCtx, meta: CommitMeta) -> Result<Commit, StoreError> {
        let mut all = self.lock();
        if all.contains_key(&ctx.tenant()) {
            return Err(StoreError::GraphExists);
        }
        let mut graph = Graph::default();
        let root = graph.write_commit(ctx.tenant(), Vec::new(), meta, &[], Snapshot::default())?;
        graph.branches.insert(BranchName::main(), root.id.clone());
        all.insert(ctx.tenant(), graph);
        Ok(root)
    }

    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError> {
        Ok(self.lock().contains_key(&ctx.tenant()))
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
            let mut snap = (*g.rec(&head)?.snap).clone();
            snap.apply(&changes.changes);
            snap.check_integrity()?;
            let commit = g.write_commit(ctx.tenant(), vec![head], meta, &changes.changes, snap)?;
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
            let base = g.rec(&base_id)?.snap.clone();
            let ours = g.rec(&t_head)?.snap.clone();
            let theirs = g.rec(&s_head)?.snap.clone();
            let merged = match three_way(&base, &ours, &theirs, &map)? {
                Merge::Conflicts(c) => return Ok(MergeOutcome::Conflicts(c)),
                Merge::Clean(s) => s,
            };
            merged.check_integrity()?;
            let changes = changes_from_diff(&ours.diff(&merged));
            let commit =
                g.write_commit(ctx.tenant(), vec![t_head, s_head], meta, &changes, merged)?;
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
        self.with(ctx, |g| {
            let (a, b) = (g.snap(from)?, g.snap(to)?);
            Ok(Diff {
                entries: a.diff(&b),
            })
        })
    }

    async fn get_node(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        self.with(ctx, |g| Ok(g.snap(at)?.nodes.get(&id).cloned()))
    }

    async fn get_edge(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        self.with(ctx, |g| Ok(g.snap(at)?.edges.get(&id).cloned()))
    }

    async fn nodes_by_type(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        self.with(ctx, |g| {
            Ok(g.snap(at)?
                .nodes
                .values()
                .filter(|n| n.ty == *ty)
                .cloned()
                .collect())
        })
    }

    async fn edges_from(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.with(ctx, |g| {
            Ok(g.snap(at)?
                .edges
                .values()
                .filter(|e| e.from == node && ty.is_none_or(|t| e.ty.as_str() == t))
                .cloned()
                .collect())
        })
    }

    async fn edges_to(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.with(ctx, |g| {
            Ok(g.snap(at)?
                .edges
                .values()
                .filter(|e| e.to == node && ty.is_none_or(|t| e.ty.as_str() == t))
                .cloned()
                .collect())
        })
    }

    async fn search_text(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        self.with(ctx, |g| {
            let snap = g.snap(at)?;
            let q = tokens(query);
            if q.is_empty() || limit == 0 {
                return Ok(Vec::new());
            }
            let mut hits = Vec::new();
            for n in snap.nodes.values() {
                if types.is_some_and(|ts| !ts.contains(&n.ty)) {
                    continue;
                }
                let mut words = BTreeSet::new();
                n.props
                    .values()
                    .for_each(|v| collect_strings(v, &mut words));
                let overlap = q.intersection(&words).count();
                if overlap > 0 {
                    hits.push(SearchHit {
                        node: n.id,
                        score: overlap as f32 / q.len() as f32,
                    });
                }
            }
            // `hits` is in id order; the sort is stable, so ties stay by id.
            hits.sort_by(|a, b| b.score.total_cmp(&a.score));
            hits.truncate(limit);
            Ok(hits)
        })
    }

    async fn purge_history(&self, ctx: &TenantCtx, purge: &Purge) -> Result<Purged, StoreError> {
        self.with(ctx, |g| g.purge(purge))
    }

    async fn redacted_commits(&self, ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.with(ctx, |g| Ok(g.redacted.iter().cloned().collect()))
    }
}
