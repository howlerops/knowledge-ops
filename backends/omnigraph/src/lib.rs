#![recursion_limit = "512"]
//! Omnigraph-backed implementation of `ko_store::Store` (spec 0027, ADR 0006).
//!
//! One Omnigraph graph per tenant under a storage root. Authorization is not done here: the
//! engine's policy is fail-open without a checker and none is installed; label and scope
//! filtering stay in `ko-policy`/`ko-graph` above the store.

mod commit_id;
mod graph;
mod purge;
mod root;

pub use purge::PurgeStep;
pub use root::{GraphRootError, graph_root};

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, Node, NodeId, TenantCtx, TenantId, TypeName,
};
use ko_store::{
    BranchInfo, Change, ChangeSet, Choice, Commit, Diff, Item, MergeOutcome, MergeResolution,
    Purge, PurgeBlock, Purged, Ref, SearchHit, Store, StoreError,
};
use serde_json::{Value, json};

use commit_id::commit_id;
use graph::{Graph, Rec, be, edge_key, node_key, og_branch, our_branch};
use ko_store::merge::{Merge, three_way};
use ko_store::snapshot::{Snapshot, changes_from_diff};

/// Configuration of an [`OmnigraphStore`].
#[derive(Debug, Clone)]
pub struct OmnigraphConfig {
    /// Local directory or object-store URI prefix; one graph per tenant beneath it.
    pub root: String,
    /// LRU cap on open graph handles (ADR 0003 condition 4).
    pub max_open_graphs: usize,
    /// Allow a purge on an object store that does not enforce `If-None-Match` / `If-Match`
    /// (Garage v1.0.1 does not: spec 0078). Off by default: the purge then refuses to run on
    /// such a server, because the compare-and-swap of the `graph.current` pointer would not
    /// protect against a second purger. With one server process per bucket, which is the
    /// supported deployment, turning it on loses nothing in practice.
    pub allow_unconditional_pointer: bool,
}

impl OmnigraphConfig {
    /// A configuration with the default handle cap (64).
    pub fn new(root: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            max_open_graphs: 64,
            allow_unconditional_pointer: false,
        }
    }
}

#[derive(Default)]
struct State {
    /// Most recently used first.
    open: Vec<(TenantId, Arc<Graph>)>,
    /// One writer lock per tenant, shared by every handle of that tenant.
    locks: HashMap<TenantId, Arc<tokio::sync::Mutex<()>>>,
    /// Graphs a purge is working on: kept out of the LRU and handed out as they are until the
    /// purge has swapped the directory.
    pinned: HashMap<TenantId, Arc<Graph>>,
}

/// `Store` on Omnigraph.
pub struct OmnigraphStore {
    root: String,
    max_open: usize,
    allow_unconditional_pointer: bool,
    /// What the conditional-write probe found on this store's server (a property of the
    /// server, so one answer serves every tenant). Only a finished probe is kept: a probe
    /// that failed to run is tried again.
    probed: std::sync::Mutex<Option<Option<PurgeBlock>>>,
    state: tokio::sync::Mutex<State>,
    /// Test hook: make the next purge fail after this step, leaving the disk as a crash would.
    failpoint: std::sync::Mutex<Option<PurgeStep>>,
    /// The engine's storage client for an object-store root (`None` for a local root).
    object: Option<Arc<dyn omnigraph::storage::StorageAdapter>>,
}

/// A tenant graph held for reading: a purge cannot swap its directory while this lives.
struct Reading {
    g: Arc<Graph>,
    _gate: tokio::sync::OwnedRwLockReadGuard<()>,
}

impl std::ops::Deref for Reading {
    type Target = Graph;
    fn deref(&self) -> &Graph {
        &self.g
    }
}

/// A tenant graph held for writing: the tenant's writer lock is ours.
struct Writing {
    g: Arc<Graph>,
    _w: tokio::sync::OwnedMutexGuard<()>,
}

impl std::ops::Deref for Writing {
    type Target = Graph;
    fn deref(&self) -> &Graph {
        &self.g
    }
}

fn is_uri(root: &str) -> bool {
    root.contains("://")
}

impl OmnigraphStore {
    /// Opens a store over `config.root`, creating a local root directory when needed.
    pub async fn open(config: OmnigraphConfig) -> Result<Self, StoreError> {
        if !is_uri(&config.root) {
            tokio::fs::create_dir_all(&config.root).await.map_err(be)?;
        }
        let root = config.root.trim_end_matches('/').to_owned();
        let object = if is_uri(&root) {
            Some(omnigraph::storage::storage_for_uri(&root).map_err(be)?)
        } else {
            None
        };
        Ok(Self {
            object,
            root,
            max_open: config.max_open_graphs.max(1),
            allow_unconditional_pointer: config.allow_unconditional_pointer,
            probed: std::sync::Mutex::new(None),
            state: tokio::sync::Mutex::new(State::default()),
            failpoint: std::sync::Mutex::new(None),
        })
    }

    /// Number of tenant handles currently open (for tests of the LRU).
    pub async fn open_handles(&self) -> usize {
        self.state.lock().await.open.len()
    }

    /// The live graph of a tenant: `graph.omni`, or the directory the purge pointer names.
    async fn uri(&self, tenant: TenantId) -> Result<String, StoreError> {
        let name = self.tenant_dir(tenant).pointer().await?.name;
        Ok(format!("{}/{tenant}/{name}", self.root))
    }

    /// Where the tenant's generations and pointer live.
    fn tenant_dir(&self, tenant: TenantId) -> purge::TenantDir {
        match &self.object {
            Some(adapter) => purge::TenantDir::Object {
                adapter: Arc::clone(adapter),
                prefix: format!("{}/{tenant}", self.root),
            },
            None => {
                purge::TenantDir::Local(std::path::PathBuf::from(format!("{}/{tenant}", self.root)))
            }
        }
    }

    async fn ensure_dir(&self, tenant: TenantId) -> Result<(), StoreError> {
        if !is_uri(&self.root) {
            tokio::fs::create_dir_all(format!("{}/{tenant}", self.root))
                .await
                .map_err(be)?;
        }
        Ok(())
    }

    fn touch(&self, st: &mut State, tenant: TenantId, g: Arc<Graph>) {
        st.open.retain(|(t, _)| *t != tenant);
        st.open.insert(0, (tenant, g));
        while st.open.len() > self.max_open {
            st.open.pop();
        }
        // Forget writer locks nobody holds, for tenants that are no longer open.
        let open: HashSet<TenantId> = st.open.iter().map(|(t, _)| *t).collect();
        st.locks
            .retain(|t, l| open.contains(t) || Arc::strong_count(l) > 1);
    }

    fn lock_for(st: &mut State, tenant: TenantId) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(st.locks.entry(tenant).or_default())
    }

    /// Completes or abandons a purge that stopped halfway (see `purge::recover`). Skipped for
    /// a tenant a purge in this process is working on.
    async fn recover(&self, st: &State, tenant: TenantId) -> Result<(), StoreError> {
        if st.pinned.contains_key(&tenant) {
            return Ok(());
        }
        if self.object.is_none() {
            let dir = std::path::PathBuf::from(format!("{}/{tenant}", self.root));
            if !tokio::fs::try_exists(&dir).await.unwrap_or(false) {
                return Ok(());
            }
        }
        self.tenant_dir(tenant).recover().await
    }

    /// The tenant's graph if it exists and was fully created.
    async fn handle(&self, ctx: &TenantCtx) -> Result<Option<Arc<Graph>>, StoreError> {
        let tenant = ctx.tenant();
        let mut st = self.state.lock().await;
        if let Some(g) = st.pinned.get(&tenant) {
            return Ok(Some(Arc::clone(g)));
        }
        if let Some((_, g)) = st.open.iter().find(|(t, _)| *t == tenant) {
            let g = Arc::clone(g);
            self.touch(&mut st, tenant, Arc::clone(&g));
            return Ok(Some(g));
        }
        self.recover(&st, tenant).await?;
        let uri = self.uri(tenant).await?;
        if !Graph::exists(&uri).await? {
            return Ok(None);
        }
        let lock = Self::lock_for(&mut st, tenant);
        let g = Arc::new(Graph::open(&uri, lock).await?);
        if !g.is_created().await? {
            return Ok(None);
        }
        // Heal an index write lost to a crash between the data commit and the index commit.
        g.reindex().await?;
        self.touch(&mut st, tenant, Arc::clone(&g));
        Ok(Some(g))
    }

    async fn need(&self, ctx: &TenantCtx) -> Result<Arc<Graph>, StoreError> {
        self.handle(ctx).await?.ok_or(StoreError::GraphNotFound)
    }

    /// The tenant's graph for a read. Retries when a purge replaced the handle meanwhile.
    async fn reader(&self, ctx: &TenantCtx) -> Result<Reading, StoreError> {
        loop {
            let g = self.need(ctx).await?;
            let gate = Arc::clone(&g.gate).read_owned().await;
            if !g.is_stale() {
                return Ok(Reading { g, _gate: gate });
            }
        }
    }

    /// The tenant's graph with its writer lock held. Retries when a purge replaced the handle
    /// while this call waited for the lock.
    async fn writer(&self, ctx: &TenantCtx) -> Result<Writing, StoreError> {
        loop {
            let g = self.need(ctx).await?;
            let w = Arc::clone(&g.write).lock_owned().await;
            if !g.is_stale() {
                return Ok(Writing { g, _w: w });
            }
        }
    }

    /// Test hook: the next purge fails right after `step`, leaving the disk as a crash there
    /// would. `None` clears it.
    #[doc(hidden)]
    pub fn fail_purge_after(&self, step: Option<PurgeStep>) {
        *self.failpoint.lock().unwrap_or_else(|e| e.into_inner()) = step;
    }

    fn failpoint(&self, step: PurgeStep) -> Result<(), StoreError> {
        let mut f = self.failpoint.lock().unwrap_or_else(|e| e.into_inner());
        if *f == Some(step) {
            *f = None;
            return Err(StoreError::Backend(format!("failpoint after {step:?}")));
        }
        Ok(())
    }

    /// Whether the storage refuses the purge's pointer switch (spec 0082): the probe's answer,
    /// kept once it has finished. Takes no tenant lock, so it never waits for a purge.
    async fn purge_refusal(&self, tenant: TenantId) -> Result<Option<PurgeBlock>, StoreError> {
        if self.allow_unconditional_pointer {
            return Ok(None);
        }
        let known = *self.probed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = known {
            return Ok(found);
        }
        let found = self.tenant_dir(tenant).require_conditional_writes().await?;
        *self.probed.lock().unwrap_or_else(|e| e.into_inner()) = Some(found);
        Ok(found)
    }

    /// The purge (spec 0067): rebuild, then switch. See `purge.rs`.
    async fn purge_impl(&self, ctx: &TenantCtx, purge: &Purge) -> Result<Purged, StoreError> {
        let tenant = ctx.tenant();
        let g = self.writer(ctx).await?;
        self.state
            .lock()
            .await
            .pinned
            .insert(tenant, Arc::clone(&g.g));
        let result = self.purge_pinned(&g, tenant, purge).await;
        let mut st = self.state.lock().await;
        st.pinned.remove(&tenant);
        match result {
            Ok(Swapped::Nothing(p)) => Ok(p),
            Ok(Swapped::Done(p, fresh)) => {
                self.touch(&mut st, tenant, fresh);
                Ok(p)
            }
            Err((e, switched)) => {
                if switched {
                    // The disk moved on without this handle (a crash would look the same).
                    // The next access runs the recovery and opens the live graph.
                    g.mark_stale();
                    st.open.retain(|(t, _)| *t != tenant);
                }
                Err(e)
            }
        }
    }

    async fn purge_pinned(
        &self,
        g: &Writing,
        tenant: TenantId,
        purge: &Purge,
    ) -> Result<Swapped, (StoreError, bool)> {
        let pre = |e: StoreError| (e, false);
        let tenant_dir = self.tenant_dir(tenant);
        // A server that ignores If-None-Match / If-Match would make the pointer switch an
        // unguarded overwrite (set KO_S3_ALLOW_UNCONDITIONAL_POINTER=1 only when exactly one
        // server process uses the bucket). The refusal is `Unsupported`, which the graph layer
        // records as a purge that stays pending rather than a failure to retry; callers that
        // want the reason ask `purge_blocked`.
        if self.purge_refusal(tenant).await.map_err(pre)?.is_some() {
            return Err(pre(StoreError::Unsupported));
        }
        let seen = tenant_dir.pointer().await.map_err(pre)?;
        let old_name = seen.name.clone();
        let new_name = purge::next_name(&old_name);
        let new_uri = format!("{}/{tenant}/{new_name}", self.root);
        // Anything but the live graph is garbage from an earlier failed attempt.
        tenant_dir.sweep(&old_name).await.map_err(pre)?;
        let built = match purge::rebuild(&g.g, purge, &new_uri, Arc::clone(&g.g.write)).await {
            Ok(Some(b)) => b,
            Ok(None) => return Ok(Swapped::Nothing(Purged::default())),
            Err(e) => {
                let _ = tenant_dir.remove(&new_name).await;
                return Err((e, false));
            }
        };
        let fresh = async {
            tenant_dir.make_durable(&new_name).await?;
            // The new graph must open before anything points at it.
            let fresh = Graph::open(&new_uri, Arc::clone(&g.g.write)).await?;
            if !fresh.is_created().await? {
                return Err(StoreError::Backend(
                    "rebuilt graph is incomplete".to_owned(),
                ));
            }
            Ok::<_, StoreError>(Arc::new(fresh))
        }
        .await;
        let fresh = match fresh {
            Ok(f) => f,
            Err(e) => {
                let _ = tenant_dir.remove(&new_name).await;
                return Err((e, false));
            }
        };
        self.failpoint(PurgeStep::Built).map_err(pre)?;
        // No reader holds the old directory while it is switched away and deleted.
        let _gate = Arc::clone(&g.g.gate).write_owned().await;
        let fail = |e: StoreError| (e, true);
        // Losing the pointer race deletes nothing here; the next access recovers by the
        // pointer, whoever it names.
        tenant_dir.switch(&new_name, &seen).await.map_err(fail)?;
        g.g.mark_stale();
        self.failpoint(PurgeStep::Switched).map_err(fail)?;
        tenant_dir.sweep(&new_name).await.map_err(fail)?;
        self.failpoint(PurgeStep::OldRemoved).map_err(fail)?;
        Ok(Swapped::Done(built.purged, fresh))
    }

    /// The Omnigraph commit that holds the data of `at`, and our commit id for it.
    async fn locate(g: &Graph, at: &Ref) -> Result<(CommitId, String), StoreError> {
        match at {
            Ref::Branch(b) => g.head(b).await,
            Ref::Commit(c) => {
                let rec = g.rec(c).await?;
                Ok((rec.commit.id, rec.og))
            }
        }
    }

    /// Writes one of our commits to `branch`: data rows, ledger row, then the index row.
    async fn write_commit(
        g: &Graph,
        ctx: &TenantCtx,
        branch: &BranchName,
        parents: Vec<CommitId>,
        meta: CommitMeta,
        changes: &[Change],
        depth: usize,
    ) -> Result<Commit, StoreError> {
        let id = commit_id(ctx.tenant(), &parents, &meta, changes)?;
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
        let commit = Commit {
            id: id.clone(),
            parents,
            meta,
            changed_nodes: nodes.into_iter().collect(),
            changed_edges: edges.into_iter().collect(),
        };
        let rows = item_rows(changes)?;
        let og = g
            .write(&og_branch(branch), &id, rows, Some((&commit, depth, false)))
            .await?;
        g.index(&Rec {
            commit: commit.clone(),
            depth,
            og,
            redacted: false,
        })
        .await?;
        Ok(commit)
    }

    /// Every commit reachable from `id` through any parent, `id` included.
    async fn ancestors(g: &Graph, id: &CommitId) -> Result<HashSet<CommitId>, StoreError> {
        let mut seen = HashSet::new();
        let mut stack = vec![id.clone()];
        while let Some(c) = stack.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            stack.extend(g.rec(&c).await?.commit.parents);
        }
        Ok(seen)
    }
}

/// How a purge ended.
enum Swapped {
    /// Nothing stored needed rewriting; the disk is untouched.
    Nothing(Purged),
    /// The rebuilt graph is in place; this is its handle.
    Done(Purged, Arc<Graph>),
}

/// One `Item` row per changed id; the last change to an id wins.
fn item_rows(changes: &[Change]) -> Result<Vec<Value>, StoreError> {
    let mut rows: BTreeMap<String, Value> = BTreeMap::new();
    for c in changes {
        let (key, row) = match c {
            Change::PutNode(n) => (
                node_key(n.id),
                json!({"key": node_key(n.id), "kind": "n", "ty": n.ty.as_str(),
                       "live": true, "body": serde_json::to_string(n).map_err(be)?}),
            ),
            Change::DeleteNode(id) => (
                node_key(*id),
                json!({"key": node_key(*id), "kind": "n", "ty": "", "live": false, "body": ""}),
            ),
            Change::PutEdge(e) => (
                edge_key(e.id),
                json!({"key": edge_key(e.id), "kind": "e", "ty": e.ty.as_str(),
                       "from_id": e.from.to_string(), "to_id": e.to.to_string(),
                       "live": true, "body": serde_json::to_string(e).map_err(be)?}),
            ),
            Change::DeleteEdge(id) => (
                edge_key(*id),
                json!({"key": edge_key(*id), "kind": "e", "ty": "", "live": false, "body": ""}),
            ),
        };
        rows.insert(key, row);
    }
    Ok(rows.into_values().collect())
}

/// Rule 4 for a change set applied to the state at `og`, without loading the whole graph:
/// only endpoints of edges put here and edges incident to nodes deleted here are looked up.
async fn check_integrity(g: &Graph, og: &str, changes: &[Change]) -> Result<(), StoreError> {
    let mut nodes: BTreeMap<NodeId, bool> = BTreeMap::new();
    let mut edges: BTreeMap<EdgeId, Option<Edge>> = BTreeMap::new();
    for c in changes {
        match c {
            Change::PutNode(n) => {
                nodes.insert(n.id, true);
            }
            Change::DeleteNode(id) => {
                nodes.insert(*id, false);
            }
            Change::PutEdge(e) => {
                edges.insert(e.id, Some(e.clone()));
            }
            Change::DeleteEdge(id) => {
                edges.insert(*id, None);
            }
        }
    }
    let need: BTreeSet<NodeId> = edges
        .values()
        .flatten()
        .flat_map(|e| [e.from, e.to])
        .filter(|n| !nodes.contains_key(n))
        .collect();
    let in_base = g.live_nodes(og, &need).await?;
    // (edge, endpoint index, missing node): the smallest is what an in-memory scan reports.
    let mut violations: Vec<(EdgeId, usize, NodeId)> = Vec::new();
    for (id, e) in &edges {
        let Some(e) = e else { continue };
        for (i, end) in [e.from, e.to].into_iter().enumerate() {
            let present = nodes
                .get(&end)
                .copied()
                .unwrap_or_else(|| in_base.contains(&end));
            if !present {
                violations.push((*id, i, end));
            }
        }
    }
    for (node, present) in &nodes {
        if *present {
            continue;
        }
        for outgoing in [true, false] {
            for e in g.edges_at(og, *node, outgoing, None).await? {
                // An edge this change set rewrites or deletes was judged above.
                if !edges.contains_key(&e.id) {
                    violations.push((e.id, usize::from(!outgoing), *node));
                }
            }
        }
    }
    match violations.into_iter().min() {
        Some((edge, _, missing)) => Err(StoreError::DanglingEdge { edge, missing }),
        None => Ok(()),
    }
}

fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn collect_strings(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::String(s) => out.extend(tokens(s)),
        Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

#[async_trait::async_trait]
impl Store for OmnigraphStore {
    async fn create_graph(&self, ctx: &TenantCtx, meta: CommitMeta) -> Result<Commit, StoreError> {
        let tenant = ctx.tenant();
        let mut st = self.state.lock().await;
        if st.open.iter().any(|(t, _)| *t == tenant) {
            return Err(StoreError::GraphExists);
        }
        if st.pinned.contains_key(&tenant) {
            return Err(StoreError::GraphExists);
        }
        self.recover(&st, tenant).await?;
        let uri = self.uri(tenant).await?;
        let lock = Self::lock_for(&mut st, tenant);
        let g = if Graph::exists(&uri).await? {
            let g = Graph::open(&uri, lock).await?;
            if g.is_created().await? {
                return Err(StoreError::GraphExists);
            }
            g
        } else {
            self.ensure_dir(tenant).await?;
            Graph::create(&uri, lock).await?
        };
        g.create_index_branch().await?;
        let g = Arc::new(g);
        let root = Self::write_commit(&g, ctx, &BranchName::main(), vec![], meta, &[], 0).await?;
        self.touch(&mut st, tenant, g);
        Ok(root)
    }

    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError> {
        Ok(self.handle(ctx).await?.is_some())
    }

    async fn branches(&self, ctx: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        let g = self.reader(ctx).await?;
        let mut out = BTreeMap::new();
        for ob in g.og_branches().await? {
            if let Some(name) = our_branch(&ob) {
                let (head, _) = g.head(&name).await?;
                out.insert(name.clone(), BranchInfo { name, head });
            }
        }
        Ok(out.into_values().collect())
    }

    async fn create_branch(
        &self,
        ctx: &TenantCtx,
        name: &BranchName,
        from: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        let g = self.writer(ctx).await?;
        if g.branch_exists(name).await? {
            return Err(StoreError::BranchExists(name.to_string()));
        }
        let (head, og) = Self::locate(&g, from).await?;
        g.create_og_branch(name, Graph::snap(&og), "ko:system")
            .await?;
        Ok(BranchInfo {
            name: name.clone(),
            head,
        })
    }

    async fn delete_branch(&self, ctx: &TenantCtx, name: &BranchName) -> Result<(), StoreError> {
        let g = self.writer(ctx).await?;
        if name.is_main() {
            return Err(StoreError::ProtectedBranch(name.to_string()));
        }
        if !g.branch_exists(name).await? {
            return Err(StoreError::BranchNotFound(name.to_string()));
        }
        g.delete_og_branch(name).await
    }

    async fn resolve(&self, ctx: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        let g = self.reader(ctx).await?;
        Ok(Self::locate(&g, at).await?.0)
    }

    async fn commit(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        expected_head: Option<&CommitId>,
        changes: ChangeSet,
        meta: CommitMeta,
    ) -> Result<Commit, StoreError> {
        let g = self.writer(ctx).await?;
        let (head, og) = g.head(branch).await?;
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
        check_integrity(&g, &og, &changes.changes).await?;
        let depth = g.rec(&head).await?.depth + 1;
        Self::write_commit(&g, ctx, branch, vec![head], meta, &changes.changes, depth).await
    }

    async fn merge(
        &self,
        ctx: &TenantCtx,
        source: &BranchName,
        target: &BranchName,
        resolutions: &[MergeResolution],
        meta: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        let g = self.writer(ctx).await?;
        let (s_head, s_og) = g.head(source).await?;
        let (t_head, t_og) = g.head(target).await?;
        let t_anc = Self::ancestors(&g, &t_head).await?;
        if t_anc.contains(&s_head) {
            return Ok(MergeOutcome::UpToDate);
        }
        let s_anc = Self::ancestors(&g, &s_head).await?;
        if s_anc.contains(&t_head) {
            // Fast-forward. Omnigraph cannot re-point a branch at a commit that is not in its
            // own lineage, so the source's state is written as one commit on the target,
            // tagged with the source head's id: no new commit of ours.
            let (ours, theirs) = (g.load_snapshot(&t_og).await?, g.load_snapshot(&s_og).await?);
            let changes = changes_from_diff(&ours.diff(&theirs));
            let rec = g.rec(&s_head).await?;
            g.write(
                &og_branch(target),
                &s_head,
                item_rows(&changes)?,
                Some((&rec.commit, rec.depth, rec.redacted)),
            )
            .await?;
            return Ok(MergeOutcome::FastForward(s_head));
        }
        // Nearest common ancestor: deepest, ties broken by id.
        let mut base: Option<(usize, CommitId)> = None;
        for c in t_anc.intersection(&s_anc) {
            let depth = g.rec(c).await?.depth;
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
        let map: HashMap<Item, Choice> = resolutions
            .iter()
            .map(|r| (r.item, r.choice.clone()))
            .collect();
        let base_snap = g.load_snapshot(&g.rec(&base_id).await?.og).await?;
        let ours = g.load_snapshot(&t_og).await?;
        let theirs = g.load_snapshot(&s_og).await?;
        let merged = match three_way(&base_snap, &ours, &theirs, &map)? {
            Merge::Conflicts(c) => return Ok(MergeOutcome::Conflicts(c)),
            Merge::Clean(s) => s,
        };
        merged.check_integrity()?;
        let changes = changes_from_diff(&ours.diff(&merged));
        let depth = g.rec(&t_head).await?.depth.max(g.rec(&s_head).await?.depth) + 1;
        let commit =
            Self::write_commit(&g, ctx, target, vec![t_head, s_head], meta, &changes, depth)
                .await?;
        Ok(MergeOutcome::Merged(commit))
    }

    async fn get_commit(&self, ctx: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        let g = self.reader(ctx).await?;
        Ok(g.rec(id).await?.commit)
    }

    async fn log(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        limit: usize,
    ) -> Result<Vec<Commit>, StoreError> {
        let g = self.reader(ctx).await?;
        let mut cur = Some(Self::locate(&g, at).await?.0);
        let mut out = Vec::new();
        while let Some(id) = cur {
            if out.len() >= limit {
                break;
            }
            let rec = g.rec(&id).await?;
            cur = rec.commit.parents.first().cloned();
            out.push(rec.commit);
        }
        Ok(out)
    }

    async fn commit_at(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        let g = self.reader(ctx).await?;
        let mut cur = Some(g.head(branch).await?.0);
        while let Some(id) = cur {
            let rec = g.rec(&id).await?;
            if rec.commit.meta.at <= at {
                return Ok(Some(id));
            }
            cur = rec.commit.parents.first().cloned();
        }
        Ok(None)
    }

    async fn diff(&self, ctx: &TenantCtx, from: &Ref, to: &Ref) -> Result<Diff, StoreError> {
        let g = self.reader(ctx).await?;
        let (_, a) = Self::locate(&g, from).await?;
        let (_, b) = Self::locate(&g, to).await?;
        let (a, b) = (g.load_snapshot(&a).await?, g.load_snapshot(&b).await?);
        Ok(Diff {
            entries: a.diff(&b),
        })
    }

    async fn get_node(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        let g = self.reader(ctx).await?;
        let (_, og) = Self::locate(&g, at).await?;
        g.get_node(&og, id).await
    }

    async fn get_edge(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        let g = self.reader(ctx).await?;
        let (_, og) = Self::locate(&g, at).await?;
        g.get_edge(&og, id).await
    }

    async fn nodes_by_type(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        let g = self.reader(ctx).await?;
        let (_, og) = Self::locate(&g, at).await?;
        g.nodes_of_type(&og, ty.as_str()).await
    }

    async fn edges_from(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        let g = self.reader(ctx).await?;
        let (_, og) = Self::locate(&g, at).await?;
        g.edges_at(&og, node, true, ty).await
    }

    async fn edges_to(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        let g = self.reader(ctx).await?;
        let (_, og) = Self::locate(&g, at).await?;
        g.edges_at(&og, node, false, ty).await
    }

    async fn search_text(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        let g = self.reader(ctx).await?;
        let (_, og) = Self::locate(&g, at).await?;
        let q = tokens(query);
        if q.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let snap: Snapshot = g.load_snapshot(&og).await?;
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
    }

    async fn purge_history(&self, ctx: &TenantCtx, purge: &Purge) -> Result<Purged, StoreError> {
        self.purge_impl(ctx, purge).await
    }

    async fn purge_blocked(&self, ctx: &TenantCtx) -> Result<Option<PurgeBlock>, StoreError> {
        self.purge_refusal(ctx.tenant()).await
    }

    async fn redacted_commits(&self, ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        let g = self.reader(ctx).await?;
        let mut out: Vec<CommitId> = g
            .all_recs()
            .await?
            .into_iter()
            .filter(|r| r.redacted)
            .map(|r| r.commit.id)
            .collect();
        out.sort();
        Ok(out)
    }
}
