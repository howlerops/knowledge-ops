//! `SlateGraph`: the `Store` implementation, and `GraphReader` for a read replica.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, Node, NodeId, TenantCtx, TypeName,
};
use ko_store::merge::{Merge, three_way};
use ko_store::snapshot::changes_from_diff;
use ko_store::{
    BranchInfo, ChangeSet, Choice, Commit, Diff, Item, ItemValue, MergeOutcome, MergeResolution,
    Purge, Purged, Ref, Replacement, SearchHit, Store, StoreError,
};
use slate_kernel::{Expr, KvReadStore, KvStore, RecordStore, RetryPolicy};
use slate_tuple::Value;

use crate::error::SlateError;
use crate::model::{ItemRow, as_str, unjson};
use crate::read::{
    Cx, E, R, View, all_commits, commit_rec, edges_incident, graph_exists, head_of, item_at,
    load_snapshot, nodes_by_type, require_graph, resolve, u, winners,
};
use crate::schema::{Tables, build_tables, catalog, context_for, security};
use crate::write::{check_integrity, final_state, meta_row, ref_row, write_commit};

/// Counts what the write loop saw, for the measurements.
#[derive(Debug, Default)]
pub struct Counters {
    pub commits: AtomicU64,
    /// Transactions that lost a conflict at commit (or on a buffered write) and were retried.
    pub conflicts: AtomicU64,
    /// Operations that ran out of attempts and returned an error.
    pub gave_up: AtomicU64,
}

impl Counters {
    pub fn snapshot(&self) -> (u64, u64, u64) {
        (
            self.commits.load(Ordering::Relaxed),
            self.conflicts.load(Ordering::Relaxed),
            self.gave_up.load(Ordering::Relaxed),
        )
    }
}

/// The store. `S` is any slate-orm key-value backend: its in-memory one, or SlateDB.
pub struct SlateGraph<S> {
    rs: RecordStore<S>,
    tables: Tables,
    retry: RetryPolicy,
    counters: Arc<Counters>,
}

impl<S: KvStore + KvReadStore> SlateGraph<S> {
    pub fn new(kv: S) -> Result<Self, SlateError> {
        let tables = build_tables()?;
        let rs = RecordStore::new(kv, catalog(&tables)?, security());
        Ok(Self {
            rs,
            tables,
            retry: RetryPolicy::DEFAULT,
            counters: Arc::new(Counters::default()),
        })
    }

    /// How many times a write that lost a conflict is tried again (default: slate-orm's 5).
    #[must_use]
    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// The planner's explanation of the `edges_from` and `nodes_by_type` queries (diagnostics).
    pub async fn explain(&self, ctx: &TenantCtx) -> Result<String, StoreError> {
        let cx = self.cx(ctx);
        let snap = self
            .rs
            .snapshot()
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        let mut out = String::new();
        let mut by_from = slate_kernel::Query::all().filter(Expr::eq(
            crate::schema::item::FROM,
            Value::Uuid(uuid::Uuid::nil()),
        ));
        by_from.hint = Some(slate_kernel::AccessHint::Index(slate_schema::IndexId(12)));
        let mut by_ty = slate_kernel::Query::all().filter(Expr::all([
            Expr::eq(crate::schema::item::KIND, Value::U64(0)),
            Expr::eq(crate::schema::item::TY, Value::Str("T0".into())),
        ]));
        by_ty.hint = Some(slate_kernel::AccessHint::Index(slate_schema::IndexId(11)));
        for (name, q) in [("edges_from", by_from), ("nodes_by_type", by_ty)] {
            let e = snap
                .explain(&crate::schema::diag_context_for(cx.tenant), &cx.t.item, &q)
                .map_err(|k| StoreError::from(E::from(k)))?;
            out.push_str(&format!("{name}: {e}\n"));
        }
        Ok(out)
    }

    pub fn counters(&self) -> Arc<Counters> {
        Arc::clone(&self.counters)
    }

    pub fn backend(&self) -> &S {
        self.rs.backend()
    }

    fn cx(&self, ctx: &TenantCtx) -> Cx<'_> {
        let tenant = ctx.tenant().as_uuid();
        Cx {
            sec: context_for(tenant),
            tenant,
            t: &self.tables,
        }
    }
}

/// Runs `$body` in a fresh transaction, committing it, and tries again when the commit (or a
/// buffered write) lost a conflict. A logical `StoreError` is returned without a retry.
macro_rules! write_txn {
    ($self:ident, $txn:ident, $body:block) => {{
        let mut attempt: u32 = 0;
        let out: Result<_, StoreError> = loop {
            attempt += 1;
            let wait = $self.retry.backoff_for(attempt);
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
            let $txn = match $self.rs.begin().await {
                Ok(t) => t,
                Err(k) => break Err(StoreError::from(E::from(k))),
            };
            let r: R<_> = async { $body }.await;
            let again = attempt < $self.retry.max_attempts;
            match r {
                Ok(v) => match $txn.commit().await {
                    Ok(_) => {
                        $self.counters.commits.fetch_add(1, Ordering::Relaxed);
                        break Ok(v);
                    }
                    Err(k) if k.is_retryable() => {
                        $self.counters.conflicts.fetch_add(1, Ordering::Relaxed);
                        if again {
                            continue;
                        }
                        $self.counters.gave_up.fetch_add(1, Ordering::Relaxed);
                        break Err(StoreError::Backend("conflict: out of attempts".to_owned()));
                    }
                    Err(k) => break Err(StoreError::from(E::from(k))),
                },
                Err(E::Kernel(k)) if k.is_retryable() => {
                    $txn.rollback();
                    $self.counters.conflicts.fetch_add(1, Ordering::Relaxed);
                    if again {
                        continue;
                    }
                    $self.counters.gave_up.fetch_add(1, Ordering::Relaxed);
                    break Err(StoreError::Backend("conflict: out of attempts".to_owned()));
                }
                Err(e) => {
                    $txn.rollback();
                    break Err(StoreError::from(e));
                }
            }
        };
        out
    }};
}

/// Runs `$body` against one point-in-time snapshot.
macro_rules! read_view {
    ($self:ident, $v:ident, $body:block) => {{
        let snap = $self
            .rs
            .snapshot()
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        let $v = View::Snap(&snap);
        let r: R<_> = async { $body }.await;
        r.map_err(StoreError::from)
    }};
}

fn descendants(
    commits: &HashMap<CommitId, crate::model::CommitRec>,
    id: &CommitId,
) -> HashSet<CommitId> {
    let mut children: HashMap<&CommitId, Vec<&CommitId>> = HashMap::new();
    for rec in commits.values() {
        for p in &rec.body.parents {
            children.entry(p).or_default().push(&rec.id);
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

fn ancestors(
    commits: &HashMap<CommitId, crate::model::CommitRec>,
    id: &CommitId,
) -> HashSet<CommitId> {
    let mut seen = HashSet::new();
    let mut stack = vec![id.clone()];
    while let Some(c) = stack.pop() {
        if !seen.insert(c.clone()) {
            continue;
        }
        if let Some(r) = commits.get(&c) {
            stack.extend(r.body.parents.iter().cloned());
        }
    }
    seen
}

fn tokens(text: &str) -> std::collections::BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn collect_strings(v: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
    match v {
        serde_json::Value::String(s) => out.extend(tokens(s)),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        serde_json::Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

#[async_trait::async_trait]
impl<S: KvStore + KvReadStore> Store for SlateGraph<S> {
    async fn create_graph(&self, ctx: &TenantCtx, meta: CommitMeta) -> Result<Commit, StoreError> {
        let cx = self.cx(ctx);
        write_txn!(self, txn, {
            let v = View::Txn(&txn);
            if graph_exists(&v, &cx).await? {
                return Err(StoreError::GraphExists.into());
            }
            txn.insert(&cx.sec, &cx.t.meta, &meta_row(cx.tenant, "graph", 1))
                .await?;
            let w = write_commit(&txn, &cx, &[], meta.clone(), &[], &BTreeMap::new()).await?;
            txn.insert(
                &cx.sec,
                &cx.t.rf,
                &ref_row(cx.tenant, BranchName::main().as_str(), &w.commit.id),
            )
            .await?;
            Ok(w.commit)
        })
    }

    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, { graph_exists(&v, &cx).await })
    }

    async fn branches(&self, ctx: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let mut out = Vec::new();
            for row in v.rows(&cx, &cx.t.rf, Expr::True).await? {
                let name = BranchName::new(&as_str(&row, 1)?).map_err(StoreError::Kernel)?;
                out.push(BranchInfo {
                    name,
                    head: CommitId::new(as_str(&row, 2)?),
                });
            }
            Ok(out)
        })
    }

    async fn create_branch(
        &self,
        ctx: &TenantCtx,
        name: &BranchName,
        from: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        let cx = self.cx(ctx);
        write_txn!(self, txn, {
            let v = View::Txn(&txn);
            require_graph(&v, &cx).await?;
            if head_of(&v, &cx, name).await?.is_some() {
                return Err(StoreError::BranchExists(name.to_string()).into());
            }
            let head = resolve(&v, &cx, from).await?.id;
            txn.insert(&cx.sec, &cx.t.rf, &ref_row(cx.tenant, name.as_str(), &head))
                .await?;
            Ok(BranchInfo {
                name: name.clone(),
                head,
            })
        })
    }

    async fn delete_branch(&self, ctx: &TenantCtx, name: &BranchName) -> Result<(), StoreError> {
        let cx = self.cx(ctx);
        write_txn!(self, txn, {
            let v = View::Txn(&txn);
            require_graph(&v, &cx).await?;
            if name.is_main() {
                return Err(StoreError::ProtectedBranch(name.to_string()).into());
            }
            if head_of(&v, &cx, name).await?.is_none() {
                return Err(StoreError::BranchNotFound(name.to_string()).into());
            }
            txn.delete(
                &cx.sec,
                &cx.t.rf,
                &[u(cx.tenant), Value::Str(name.to_string())],
            )
            .await?;
            Ok(())
        })
    }

    async fn resolve(&self, ctx: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            Ok(resolve(&v, &cx, at).await?.id)
        })
    }

    async fn commit(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        expected_head: Option<&CommitId>,
        changes: ChangeSet,
        meta: CommitMeta,
    ) -> Result<Commit, StoreError> {
        let cx = self.cx(ctx);
        write_txn!(self, txn, {
            let v = View::Txn(&txn);
            require_graph(&v, &cx).await?;
            let head = head_of(&v, &cx, branch)
                .await?
                .ok_or_else(|| StoreError::BranchNotFound(branch.to_string()))?;
            if changes.is_empty() {
                return Err(StoreError::EmptyCommit.into());
            }
            if let Some(expected) = expected_head
                && *expected != head
            {
                return Err(StoreError::HeadMoved {
                    expected: expected.to_string(),
                    actual: head.to_string(),
                }
                .into());
            }
            let parent = commit_rec(&v, &cx, &head)
                .await?
                .ok_or_else(|| StoreError::CommitNotFound(head.to_string()))?;
            let fin = final_state(&changes.changes);
            check_integrity(&v, &cx, &parent.body.vc, &fin).await?;
            let w =
                write_commit(&txn, &cx, &[parent], meta.clone(), &changes.changes, &fin).await?;
            txn.upsert(
                &cx.sec,
                &cx.t.rf,
                &ref_row(cx.tenant, branch.as_str(), &w.commit.id),
            )
            .await?;
            Ok(w.commit)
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
        let cx = self.cx(ctx);
        write_txn!(self, txn, {
            let v = View::Txn(&txn);
            require_graph(&v, &cx).await?;
            let s_head = head_of(&v, &cx, source)
                .await?
                .ok_or_else(|| StoreError::BranchNotFound(source.to_string()))?;
            let t_head = head_of(&v, &cx, target)
                .await?
                .ok_or_else(|| StoreError::BranchNotFound(target.to_string()))?;
            let commits = all_commits(&v, &cx).await?;
            let t_anc = ancestors(&commits, &t_head);
            if t_anc.contains(&s_head) {
                return Ok(MergeOutcome::UpToDate);
            }
            let s_anc = ancestors(&commits, &s_head);
            if s_anc.contains(&t_head) {
                txn.upsert(
                    &cx.sec,
                    &cx.t.rf,
                    &ref_row(cx.tenant, target.as_str(), &s_head),
                )
                .await?;
                return Ok(MergeOutcome::FastForward(s_head));
            }
            let mut base: Option<(u64, CommitId)> = None;
            for c in t_anc.intersection(&s_anc) {
                let depth = commits.get(c).map_or(0, |r| r.body.depth);
                let better = match &base {
                    None => true,
                    Some((d, id)) => depth > *d || (depth == *d && c < id),
                };
                if better {
                    base = Some((depth, c.clone()));
                }
            }
            let (_, base_id) =
                base.ok_or_else(|| StoreError::Backend("no common ancestor".to_owned()))?;
            let get = |id: &CommitId| {
                commits
                    .get(id)
                    .cloned()
                    .ok_or_else(|| StoreError::CommitNotFound(id.to_string()))
            };
            let (base_rec, t_rec, s_rec) = (get(&base_id)?, get(&t_head)?, get(&s_head)?);
            let map: HashMap<Item, Choice> = resolutions
                .iter()
                .map(|r| (r.item, r.choice.clone()))
                .collect();
            let base_snap = load_snapshot(&v, &cx, &base_rec.body.vc).await?;
            let ours = load_snapshot(&v, &cx, &t_rec.body.vc).await?;
            let theirs = load_snapshot(&v, &cx, &s_rec.body.vc).await?;
            let merged = match three_way(&base_snap, &ours, &theirs, &map)? {
                Merge::Conflicts(c) => return Ok(MergeOutcome::Conflicts(c)),
                Merge::Clean(s) => s,
            };
            merged.check_integrity()?;
            let changes = changes_from_diff(&ours.diff(&merged));
            let mut values = final_state(&changes);
            // Items the source changed since the base get a version at the merge commit even
            // when the merged value equals the target's: otherwise the source's own version
            // (newer by sequence, concurrent by ancestry) would win a read at the merge.
            for entry in base_snap.diff(&theirs) {
                values
                    .entry(entry.item)
                    .or_insert_with(|| match entry.item {
                        Item::Node(id) => merged.nodes.get(&id).cloned().map(ItemValue::Node),
                        Item::Edge(id) => merged.edges.get(&id).cloned().map(ItemValue::Edge),
                    });
            }
            let w =
                write_commit(&txn, &cx, &[t_rec, s_rec], meta.clone(), &changes, &values).await?;
            txn.upsert(
                &cx.sec,
                &cx.t.rf,
                &ref_row(cx.tenant, target.as_str(), &w.commit.id),
            )
            .await?;
            Ok(MergeOutcome::Merged(w.commit))
        })
    }

    async fn get_commit(&self, ctx: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            commit_rec(&v, &cx, id)
                .await?
                .map(|r| r.commit())
                .ok_or_else(|| StoreError::CommitNotFound(id.to_string()).into())
        })
    }

    async fn log(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        limit: usize,
    ) -> Result<Vec<Commit>, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let mut cur = Some(resolve(&v, &cx, at).await?);
            let mut out = Vec::new();
            while let Some(rec) = cur {
                if out.len() >= limit {
                    break;
                }
                out.push(rec.commit());
                cur = match rec.body.parents.first() {
                    Some(p) => commit_rec(&v, &cx, p).await?,
                    None => None,
                };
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
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let mut cur = Some(resolve(&v, &cx, &Ref::Branch(branch.clone())).await?);
            while let Some(rec) = cur {
                if rec.at() <= at {
                    return Ok(Some(rec.id));
                }
                cur = match rec.body.parents.first() {
                    Some(p) => commit_rec(&v, &cx, p).await?,
                    None => None,
                };
            }
            Ok(None)
        })
    }

    async fn diff(&self, ctx: &TenantCtx, from: &Ref, to: &Ref) -> Result<Diff, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let a = resolve(&v, &cx, from).await?;
            let b = resolve(&v, &cx, to).await?;
            let sa = load_snapshot(&v, &cx, &a.body.vc).await?;
            let sb = load_snapshot(&v, &cx, &b.body.vc).await?;
            Ok(Diff {
                entries: sa.diff(&sb),
            })
        })
    }

    async fn get_node(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let rec = resolve(&v, &cx, at).await?;
            Ok(
                match item_at(&v, &cx, &Item::Node(id), &rec.body.vc).await? {
                    Some(ItemValue::Node(n)) => Some(n),
                    _ => None,
                },
            )
        })
    }

    async fn get_edge(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let rec = resolve(&v, &cx, at).await?;
            Ok(
                match item_at(&v, &cx, &Item::Edge(id), &rec.body.vc).await? {
                    Some(ItemValue::Edge(e)) => Some(e),
                    _ => None,
                },
            )
        })
    }

    async fn nodes_by_type(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let rec = resolve(&v, &cx, at).await?;
            nodes_by_type(&v, &cx, &rec.body.vc, ty.as_str()).await
        })
    }

    async fn edges_from(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let rec = resolve(&v, &cx, at).await?;
            edges_incident(&v, &cx, &rec.body.vc, node, true, ty).await
        })
    }

    async fn edges_to(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let rec = resolve(&v, &cx, at).await?;
            edges_incident(&v, &cx, &rec.body.vc, node, false, ty).await
        })
    }

    async fn search_text(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<ko_store::SearchHit>, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let rec = resolve(&v, &cx, at).await?;
            let q = tokens(query);
            if q.is_empty() || limit == 0 {
                return Ok(Vec::new());
            }
            let filter = Expr::eq(crate::schema::item::KIND, Value::U64(0));
            let w = winners(
                &v,
                &cx,
                filter,
                Some(slate_schema::IndexId(11)),
                &rec.body.vc,
            )
            .await?;
            let mut hits = Vec::new();
            for n in crate::read::nodes_of(&w, None)? {
                if types.is_some_and(|ts| !ts.contains(&n.ty)) {
                    continue;
                }
                let mut words = std::collections::BTreeSet::new();
                n.props
                    .values()
                    .for_each(|x| collect_strings(x, &mut words));
                let overlap = q.intersection(&words).count();
                if overlap > 0 {
                    hits.push(SearchHit {
                        node: n.id,
                        score: overlap as f32 / q.len() as f32,
                    });
                }
            }
            hits.sort_by(|a, b| b.score.total_cmp(&a.score));
            hits.truncate(limit);
            Ok(hits)
        })
    }

    async fn purge_history(&self, ctx: &TenantCtx, purge: &Purge) -> Result<Purged, StoreError> {
        let cx = self.cx(ctx);
        write_txn!(self, txn, {
            let v = View::Txn(&txn);
            require_graph(&v, &cx).await?;
            commit_rec(&v, &cx, &purge.before)
                .await?
                .ok_or_else(|| StoreError::CommitNotFound(purge.before.to_string()))?;
            let commits = all_commits(&v, &cx).await?;
            let keep: HashSet<String> = descendants(&commits, &purge.before)
                .iter()
                .map(|c| c.as_str().to_owned())
                .collect();
            let node_rows = v
                .rows(
                    &cx,
                    &cx.t.item,
                    Expr::eq(crate::schema::item::KIND, Value::U64(0)),
                )
                .await?;
            let mut versions = 0usize;
            let mut redacted: std::collections::BTreeSet<String> = Default::default();
            for row in node_rows {
                let ir = ItemRow::from_row(&row)?;
                if !ir.live || keep.contains(&ir.commit) {
                    continue;
                }
                let node: Node = unjson(&ir.body)?;
                let mut new = node.clone();
                if let Some(rep) = purge.nodes.get(&node.id) {
                    match rep {
                        Replacement::Props(set) => {
                            for (k, val) in set {
                                if let Some(slot) = new.props.get_mut(k) {
                                    *slot = val.clone();
                                }
                            }
                        }
                        Replacement::Remove => new.props.clear(),
                    }
                } else if let Some(vp) = purge
                    .versions
                    .iter()
                    .find(|vp| vp.node == node.id && vp.old == node.props)
                {
                    new.props = vp.new.clone();
                }
                if new == node {
                    continue;
                }
                let mut upd = ir.clone();
                upd.body = bytes::Bytes::from(crate::model::json(&new)?);
                txn.upsert(&cx.sec, &cx.t.item, &upd.to_row(cx.tenant))
                    .await?;
                versions += 1;
                redacted.insert(ir.commit.clone());
            }
            for id in &redacted {
                txn.upsert(
                    &cx.sec,
                    &cx.t.redacted,
                    &slate_schema::Row::new(vec![u(cx.tenant), Value::Str(id.clone())]),
                )
                .await?;
            }
            Ok(Purged {
                versions,
                commits: redacted.into_iter().map(CommitId::new).collect(),
            })
        })
    }

    async fn redacted_commits(&self, ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        let cx = self.cx(ctx);
        read_view!(self, v, {
            require_graph(&v, &cx).await?;
            let mut out = Vec::new();
            for row in v.rows(&cx, &cx.t.redacted, Expr::True).await? {
                out.push(CommitId::new(as_str(&row, 1)?));
            }
            Ok(out)
        })
    }
}

/// Read-only access to a tenant's graph through a slate-orm read store (a SlateDB replica).
/// It has no write methods at the type level, so it cannot implement `Store`.
pub struct GraphReader<K> {
    rs: RecordStore<K>,
    tables: Tables,
}

impl<K: KvReadStore> GraphReader<K> {
    pub fn new(kv: K) -> Result<Self, SlateError> {
        let tables = build_tables()?;
        let rs = RecordStore::new(kv, catalog(&tables)?, security());
        Ok(Self { rs, tables })
    }

    fn cx(&self, ctx: &TenantCtx) -> Cx<'_> {
        let tenant = ctx.tenant().as_uuid();
        Cx {
            sec: context_for(tenant),
            tenant,
            t: &self.tables,
        }
    }

    pub fn visible_sequence(&self) -> Option<u64> {
        self.rs.visible_sequence()
    }

    pub async fn head(
        &self,
        ctx: &TenantCtx,
        b: &BranchName,
    ) -> Result<Option<CommitId>, StoreError> {
        let cx = self.cx(ctx);
        let snap = self
            .rs
            .snapshot()
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        let v = View::Snap(&snap);
        head_of(&v, &cx, b).await.map_err(StoreError::from)
    }

    pub async fn get_node(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        let cx = self.cx(ctx);
        let snap = self
            .rs
            .snapshot()
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        let v = View::Snap(&snap);
        let r: R<_> = async {
            let rec = resolve(&v, &cx, at).await?;
            Ok(
                match item_at(&v, &cx, &Item::Node(id), &rec.body.vc).await? {
                    Some(ItemValue::Node(n)) => Some(n),
                    _ => None,
                },
            )
        }
        .await;
        r.map_err(StoreError::from)
    }

    pub async fn nodes_by_type(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        let cx = self.cx(ctx);
        let snap = self
            .rs
            .snapshot()
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        let v = View::Snap(&snap);
        let r: R<_> = async {
            let rec = resolve(&v, &cx, at).await?;
            nodes_by_type(&v, &cx, &rec.body.vc, ty.as_str()).await
        }
        .await;
        r.map_err(StoreError::from)
    }
}
