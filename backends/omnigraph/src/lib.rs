#![recursion_limit = "512"]
//! Omnigraph-backed implementation of `ko_store::Store` (spec 0027, ADR 0006).
//!
//! One Omnigraph graph per tenant under a storage root. Authorization is not done here: the
//! engine's policy is fail-open without a checker and none is installed; label and scope
//! filtering stay in `ko-policy`/`ko-graph` above the store.

mod commit_id;
mod graph;
mod image;
mod purge;
mod root;

pub use graph::CacheStats;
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
use graph::{Graph, Limits, Rec, be, edge_key, node_key, og_branch, our_branch};
use ko_store::merge::{Merge, three_way};
use ko_store::snapshot::changes_from_diff;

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
    /// How old the marker of a purge build on an object store must be before a later purge or
    /// open deletes the build as abandoned (spec 0088). A running purge refreshes its marker
    /// at least every quarter of this, so only a build whose process died, or a clock more
    /// than this far off, is old. Default one hour. Keep it far above the clock skew between
    /// server processes; `Duration::ZERO` (tests only) makes every other build abandoned.
    pub abandoned_after: std::time::Duration,
    /// What one open tenant graph may hold in memory, in estimated bytes (default 256 MiB): the
    /// rows of the commits it has read, with the maps and the text index that serve reads and
    /// `search_text` without asking the storage (spec 0092). Past it the least recently used
    /// commit images are dropped (a branch head's last), and a read of a dropped commit scans
    /// the table again. A tenant whose table alone is over it keeps nothing: each read is an
    /// engine query, as before spec 0086. The estimate runs high on purpose (see
    /// `docs/spikes/0092-after.md`). The total is this times `max_open_graphs` at most.
    pub cache_budget_bytes: usize,
    /// Compact the tables of `main` (the engine's `optimize`) once a commit on `main` is this
    /// many commits past the last compaction (default 25; 0 never). It runs inside the commit
    /// that crosses the line, under the tenant's writer lock, and a failure is logged, not
    /// returned. Compaction rewrites the tables into a few large files and keeps every old file,
    /// so the bucket holds one more copy of the table per run until the tenant is purged (a
    /// purge builds a fresh graph and deletes the old one whole). 25 is what spec 0117 measured
    /// to be cheapest: 44 requests a commit on average at history 1,000 (54 at 50, 78 at 100,
    /// 45 at 10, which stores 24% more); the bucket holds 6% more bytes after 1,000 commits than
    /// at 100 (437 MB against 412 MB, 10-node commits).
    pub compact_every_commits: usize,
}

/// Where a test hook is called during a purge (spec 0088). Not part of the supported API.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeHookPoint {
    /// The attempt chose its name and wrote its marker; nothing is built yet.
    Chosen,
    /// The new graph is built and opens; the pointer is not written yet.
    Built,
    /// The pointer names the new graph; nothing is deleted yet.
    Switched,
    /// The clean-up is done.
    Cleaned,
}

/// A test hook: called at each [`PurgeHookPoint`] with the attempt's generation name; it may
/// wait (a barrier, a channel) and an `Err` fails the purge there, as a crash at that point
/// would (before the switch the attempt removes its own build first).
#[doc(hidden)]
pub type PurgeHook = Arc<
    dyn Fn(
            PurgeHookPoint,
            String,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>
        + Send
        + Sync,
>;

/// Where a test hook is called during a commit (spec 0113). Not part of the supported API.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitHookPoint {
    /// The data and ledger commit is on the branch; the index row is not written yet.
    DataWritten,
}

/// A test hook: awaited at each [`CommitHookPoint`] of every commit of this store. It may wait
/// forever (so that a test drops the commit future there) and an `Err` fails the commit there.
#[doc(hidden)]
pub type CommitHook = Arc<
    dyn Fn(
            CommitHookPoint,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>
        + Send
        + Sync,
>;

impl OmnigraphConfig {
    /// A configuration with the default handle cap (64).
    pub fn new(root: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            max_open_graphs: 64,
            allow_unconditional_pointer: false,
            abandoned_after: std::time::Duration::from_secs(3600),
            cache_budget_bytes: 256 << 20,
            compact_every_commits: 25,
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
    abandoned_after: std::time::Duration,
    limits: Limits,
    compact_every: usize,
    /// What the conditional-write probe found on this store's server (a property of the
    /// server, so one answer serves every tenant). Only a finished probe is kept: a probe
    /// that failed to run is tried again.
    probed: std::sync::Mutex<Option<Option<PurgeBlock>>>,
    state: tokio::sync::Mutex<State>,
    /// Test hook: make the next purge fail after this step, leaving the disk as a crash would.
    failpoint: std::sync::Mutex<Option<PurgeStep>>,
    /// Test hook called at each step of a purge (spec 0088).
    hook: std::sync::Mutex<Option<PurgeHook>>,
    /// Test hook called after the data commit of a commit, before its index row is written on
    /// the two-commit path (spec 0113; on `main` there is no index step, spec 0117).
    commit_hook: std::sync::Mutex<Option<CommitHook>>,
    /// Test hook: name builds as before spec 0088 (`graph.omni.g<N+1>`, no attempt id), to make
    /// roots of that kind.
    legacy_names: std::sync::atomic::AtomicBool,
    /// How many commits and merges were made again after the engine refused a publish as fenced
    /// (spec 0117): another process had taken the tenant's writer epoch.
    fence_retries: std::sync::atomic::AtomicUsize,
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
            abandoned_after: config.abandoned_after,
            limits: Limits {
                budget_bytes: config.cache_budget_bytes,
            },
            compact_every: config.compact_every_commits,
            probed: std::sync::Mutex::new(None),
            state: tokio::sync::Mutex::new(State::default()),
            failpoint: std::sync::Mutex::new(None),
            hook: std::sync::Mutex::new(None),
            commit_hook: std::sync::Mutex::new(None),
            legacy_names: std::sync::atomic::AtomicBool::new(false),
            fence_retries: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// How many commits and merges this store made again because another process had taken the
    /// writer epoch of the tenant (a test and measurement hook).
    #[doc(hidden)]
    pub fn fence_retries(&self) -> usize {
        self.fence_retries.load(std::sync::atomic::Ordering::SeqCst)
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
        self.tenant_dir(tenant).recover(self.abandoned_after).await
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
        let g = Arc::new(Graph::open(&uri, lock, self.limits).await?);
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
                // A commit dropped between its two engine commits left its head without an
                // index row. With no writer in flight (the lock is free) repair it here, so
                // reads of the head do not wait for the next write (spec 0113).
                if g.is_unindexed()
                    && let Ok(w) = Arc::clone(&g.write).try_lock_owned()
                {
                    if let Err(e) = g.heal().await {
                        tracing::warn!(error = %e, "re-indexing the head of a tenant failed");
                    }
                    drop(w);
                }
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
                // The commit before this one may have been dropped or failed between its two
                // engine commits; its head needs its index row before anyone reads it.
                g.heal().await?;
                // The first write of this handle takes the tenant's writer epoch (spec 0117).
                g.ensure_claim().await?;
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

    /// Test hook: `hook` is awaited at each [`PurgeHookPoint`] of every purge of this store.
    /// `None` clears it.
    #[doc(hidden)]
    pub fn set_purge_hook(&self, hook: Option<PurgeHook>) {
        *self.hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    /// Test hook: `hook` is awaited between the data commit and the index commit of every
    /// commit and merge of this store. `None` clears it.
    #[doc(hidden)]
    pub fn set_commit_hook(&self, hook: Option<CommitHook>) {
        *self.commit_hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    async fn at(&self, point: PurgeHookPoint, name: &str) -> Result<(), StoreError> {
        let hook = self.hook.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match hook {
            Some(h) => h(point, name.to_owned())
                .await
                .map_err(|m| StoreError::Backend(format!("purge hook at {point:?}: {m}"))),
            None => Ok(()),
        }
    }

    /// Test hook: while on, a purge names its build `graph.omni.g<N+1>` as stores did before
    /// spec 0088, so a test can make a root of that kind. Two purgers then collide again.
    #[doc(hidden)]
    pub fn use_legacy_generation_names(&self, on: bool) {
        self.legacy_names
            .store(on, std::sync::atomic::Ordering::SeqCst);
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
        // The handle must be the generation the pointer names now. It is not when another
        // purger (another store on this root) switched it after this handle opened: such a
        // handle is dropped and the live generation opened, so the rebuild starts from what
        // is live.
        let mut tries = 0;
        let (g, seen) = loop {
            let g = self.writer(ctx).await?;
            let seen = self.tenant_dir(tenant).pointer().await?;
            if g.g.uri() == format!("{}/{tenant}/{}", self.root, seen.name) {
                break (g, seen);
            }
            tries += 1;
            if tries > 3 {
                return Err(StoreError::Backend(purge::LOST_RACE.to_owned()));
            }
            g.g.mark_stale();
            self.state.lock().await.open.retain(|(t, _)| *t != tenant);
        };
        self.state
            .lock()
            .await
            .pinned
            .insert(tenant, Arc::clone(&g.g));
        let result = self.purge_pinned(&g, tenant, purge, seen).await;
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

    /// An attempt that failed before its switch: its own build and marker go (never the
    /// generation the pointer names), and when the pointer is no longer the one the attempt
    /// read, the error is the lost race, whatever broke (the winner deletes the generation
    /// this attempt was reading, so a build usually breaks that way).
    async fn abandon(
        &self,
        dir: &purge::TenantDir,
        seen: &purge::Pointer,
        new_name: &str,
        e: StoreError,
    ) -> (StoreError, bool) {
        let _ = dir.delete_generation(new_name).await;
        match dir.pointer().await {
            Ok(now) if seen.differs(&now) => {
                (StoreError::Backend(purge::LOST_RACE.to_owned()), true)
            }
            _ => (e, false),
        }
    }

    async fn purge_pinned(
        &self,
        g: &Writing,
        tenant: TenantId,
        purge: &Purge,
        seen: purge::Pointer,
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
        let new_name = if self.legacy_names.load(std::sync::atomic::Ordering::SeqCst) {
            purge::next_name(&seen.name)
        } else {
            tenant_dir.attempt_name(&seen.name)
        };
        let new_uri = format!("{}/{tenant}/{new_name}", self.root);
        // What an earlier attempt left and is provably dead (see `TenantDir::sweep`); a build
        // that may be in progress is left alone.
        tenant_dir.sweep(self.abandoned_after).await.map_err(pre)?;
        tenant_dir.write_marker(&new_name).await.map_err(pre)?;
        let beat = purge::Heartbeat::new(&tenant_dir, &new_name, self.abandoned_after);
        let built = async {
            self.at(PurgeHookPoint::Chosen, &new_name).await?;
            purge::rebuild(&g.g, purge, &new_uri, Arc::clone(&g.g.write), Some(&beat)).await
        }
        .await;
        let built = match built {
            Ok(Some(b)) => b,
            Ok(None) => {
                let _ = tenant_dir.drop_marker(&new_name).await;
                return Ok(Swapped::Nothing(Purged::default()));
            }
            Err(e) => return Err(self.abandon(&tenant_dir, &seen, &new_name, e).await),
        };
        let fresh = async {
            tenant_dir.make_durable(&new_name).await?;
            // The new graph must open before anything points at it.
            let fresh = Graph::open(&new_uri, Arc::clone(&g.g.write), self.limits).await?;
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
            Err(e) => return Err(self.abandon(&tenant_dir, &seen, &new_name, e).await),
        };
        self.failpoint(PurgeStep::Built).map_err(pre)?;
        if let Err(e) = self.at(PurgeHookPoint::Built, &new_name).await {
            return Err(self.abandon(&tenant_dir, &seen, &new_name, e).await);
        }
        // No reader holds the old directory while it is switched away and deleted.
        let _gate = Arc::clone(&g.g.gate).write_owned().await;
        let fail = |e: StoreError| (e, true);
        match tenant_dir.switch(&new_name, &seen).await.map_err(fail)? {
            purge::Switch::Won => {}
            purge::Switch::Lost => {
                // Another purger's pointer stands and nothing of ours is named by it: our
                // build goes (the delete re-reads the pointer), the winner's is untouched.
                g.g.mark_stale();
                let _ = tenant_dir.delete_generation(&new_name).await;
                return Err(fail(StoreError::Backend(purge::LOST_RACE.to_owned())));
            }
        }
        g.g.mark_stale();
        self.failpoint(PurgeStep::Switched).map_err(fail)?;
        self.at(PurgeHookPoint::Switched, &new_name)
            .await
            .map_err(fail)?;
        tenant_dir
            .finish_switch(&new_name, &seen)
            .await
            .map_err(fail)?;
        self.failpoint(PurgeStep::OldRemoved).map_err(fail)?;
        self.at(PurgeHookPoint::Cleaned, &new_name)
            .await
            .map_err(fail)?;
        Ok(Swapped::Done(built.purged, fresh))
    }

    /// The Omnigraph commit that holds the data of `at`, and our commit id for it.
    async fn locate(g: &Graph, at: &Ref) -> Result<(CommitId, String), StoreError> {
        match at {
            Ref::Branch(b) => {
                // The head of a branch is what another process may have moved (spec 0117).
                g.refresh_if_idle().await?;
                g.head(b).await
            }
            Ref::Commit(c) => {
                let rec = g.rec(c).await?;
                Ok((rec.commit.id, rec.og))
            }
        }
    }

    /// Writes one of our commits to `branch`.
    ///
    /// On `main` (spec 0117) that is one engine commit: the data rows, the ledger row, and the
    /// index row of the commit's first parent (the head this commit replaces). The commit's own
    /// index row is written by the next commit on `main`; until then a reader finds it in the
    /// head's ledger row (`Graph::rec`). The root commit and commits on other branches keep the
    /// two engine commits (data and ledger, then the index row on `ko/index`), and the repair of
    /// spec 0113 for a drop between them. `base` is the Omnigraph commit the caller read as the
    /// head of `branch` (none for the root commit).
    #[allow(clippy::too_many_arguments)]
    async fn write_commit(
        &self,
        g: &Graph,
        ctx: &TenantCtx,
        branch: &BranchName,
        parents: Vec<CommitId>,
        meta: CommitMeta,
        changes: &[Change],
        depth: usize,
        base: Option<&str>,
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
        let rec = Rec {
            commit: commit.clone(),
            depth,
            og: String::new(),
            redacted: false,
            compacted: false,
        };
        let one_commit = branch.is_main() && !commit.parents.is_empty();
        let og = if one_commit {
            let carry = [g.rec(&commit.parents[0]).await?];
            let og = g
                .write_carrying(
                    &og_branch(branch),
                    &id,
                    rows,
                    Some((&commit, depth, false)),
                    &carry,
                    base,
                )
                .await?;
            g.remember(&Rec {
                og: og.clone(),
                ..rec.clone()
            });
            og
        } else {
            // Set before the data write, cleared after the index write: if this future is
            // dropped or fails in between, the flag stays and the next writer or reader
            // repairs the head.
            g.mark_unindexed();
            g.write(&og_branch(branch), &id, rows, Some((&commit, depth, false)))
                .await?
        };
        let hook = self
            .commit_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(h) = hook {
            h(CommitHookPoint::DataWritten)
                .await
                .map_err(|m| StoreError::Backend(format!("commit hook: {m}")))?;
        }
        if !one_commit {
            g.index(&Rec { og, ..rec }).await?;
            g.mark_indexed();
        }
        Ok(commit)
    }

    /// Compacts `main` when `commit_depth` commits on it lie past the last compaction. A
    /// failure is only logged: the commit it follows is already durable and correct, and the
    /// next commit tries again.
    async fn compact_if_due(&self, g: &Graph, branch: &BranchName, commit_depth: usize) {
        if !branch.is_main() || !g.compaction_due(commit_depth, self.compact_every) {
            return;
        }
        if let Err(e) = g.compact_main().await {
            tracing::warn!(error = %e, "compaction of main failed; reads keep working");
        }
    }

    /// Compacts the tables of `main` now (spec 0092), whatever the schedule says: the engine's
    /// `optimize` followed by moving the head commit's record to the compacted snapshot. Holds
    /// the tenant's writer lock for the whole run. Returns whether a compaction was published.
    /// Call it from a maintenance tick; commits already do it every
    /// [`OmnigraphConfig::compact_every_commits`].
    pub async fn compact(&self, ctx: &TenantCtx) -> Result<bool, StoreError> {
        let g = self.writer(ctx).await?;
        g.compact_main().await
    }

    /// What the tenant's open graph holds in memory (a test and measurement hook).
    #[doc(hidden)]
    pub async fn cache_stats(&self, ctx: &TenantCtx) -> Result<CacheStats, StoreError> {
        let g = self.reader(ctx).await?;
        Ok(g.stats())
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

    async fn merge_once(
        &self,
        g: &Graph,
        ctx: &TenantCtx,
        source: &BranchName,
        target: &BranchName,
        resolutions: &[MergeResolution],
        meta: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        let (s_head, s_og) = g.head(source).await?;
        let (t_head, t_og) = g.head(target).await?;
        let t_anc = Self::ancestors(g, &t_head).await?;
        if t_anc.contains(&s_head) {
            return Ok(MergeOutcome::UpToDate);
        }
        let s_anc = Self::ancestors(g, &s_head).await?;
        if s_anc.contains(&t_head) {
            // Fast-forward. Omnigraph cannot re-point a branch at a commit that is not in its
            // own lineage, so the source's state is written as one commit on the target,
            // tagged with the source head's id: no new commit of ours.
            let (ours, theirs) = (g.load_snapshot(&t_og).await?, g.load_snapshot(&s_og).await?);
            let changes = changes_from_diff(&ours.diff(&theirs));
            let rec = g.rec(&s_head).await?;
            // On `main` the write also carries the record of the head it replaces (spec 0117);
            // the record of `s_head` is on disk already (the commit was made on a branch).
            let carry = if target.is_main() {
                vec![g.rec(&t_head).await?]
            } else {
                Vec::new()
            };
            g.write_carrying(
                &og_branch(target),
                &s_head,
                item_rows(&changes)?,
                Some((&rec.commit, rec.depth, rec.redacted)),
                &carry,
                target.is_main().then_some(t_og.as_str()),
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
        let commit = self
            .write_commit(
                g,
                ctx,
                target,
                vec![t_head, s_head],
                meta,
                &changes,
                depth,
                Some(&t_og),
            )
            .await?;
        self.compact_if_due(g, target, depth).await;
        Ok(MergeOutcome::Merged(commit))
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
            let g = Graph::open(&uri, lock, self.limits).await?;
            if g.is_created().await? {
                return Err(StoreError::GraphExists);
            }
            g
        } else {
            self.ensure_dir(tenant).await?;
            Graph::create(&uri, lock, self.limits).await?
        };
        g.create_index_branch().await?;
        let g = Arc::new(g);
        let root = self
            .write_commit(&g, ctx, &BranchName::main(), vec![], meta, &[], 0, None)
            .await?;
        self.touch(&mut st, tenant, g);
        Ok(root)
    }

    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError> {
        Ok(self.handle(ctx).await?.is_some())
    }

    async fn branches(&self, ctx: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        let g = self.reader(ctx).await?;
        g.refresh_if_idle().await?;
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
        let mut retried = false;
        loop {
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
            let attempt = async {
                check_integrity(&g, &og, &changes.changes).await?;
                let depth = g.rec(&head).await?.depth + 1;
                let commit = self
                    .write_commit(
                        &g,
                        ctx,
                        branch,
                        vec![head.clone()],
                        meta.clone(),
                        &changes.changes,
                        depth,
                        Some(&og),
                    )
                    .await?;
                Ok::<_, StoreError>((commit, depth))
            }
            .await;
            match attempt {
                Ok((commit, depth)) => {
                    self.compact_if_due(&g, branch, depth).await;
                    return Ok(commit);
                }
                // Another process took the tenant's writer epoch since this handle claimed it:
                // the engine refused the publish and wrote nothing. Claim again (which reads
                // the branch afresh) and make the commit once more against the head that is
                // there now; `expected_head` is judged against it.
                Err(_) if g.take_fenced() && !retried => {
                    retried = true;
                    self.fence_retries
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn merge(
        &self,
        ctx: &TenantCtx,
        source: &BranchName,
        target: &BranchName,
        resolutions: &[MergeResolution],
        meta: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        let mut retried = false;
        loop {
            let g = self.writer(ctx).await?;
            match self
                .merge_once(&g, ctx, source, target, resolutions, meta.clone())
                .await
            {
                // See `commit`: a refused publish wrote nothing, so the merge is made again
                // against what is there after claiming again.
                Err(_) if g.take_fenced() && !retried => {
                    retried = true;
                    self.fence_retries
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                r => return r,
            }
        }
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
        g.refresh_if_idle().await?;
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
        g.search(&og, query, types, limit).await
    }

    async fn purge_history(&self, ctx: &TenantCtx, purge: &Purge) -> Result<Purged, StoreError> {
        self.purge_impl(ctx, purge).await
    }

    async fn purge_blocked(&self, ctx: &TenantCtx) -> Result<Option<PurgeBlock>, StoreError> {
        self.purge_refusal(ctx.tenant()).await
    }

    async fn redacted_commits(&self, ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        let g = self.reader(ctx).await?;
        g.refresh_if_idle().await?;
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
