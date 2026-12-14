//! Process-wide composition: store, registry, meter, models, queue and policies.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_conflict::ConflictKept;
use ko_connectors::Connector;
use ko_control::{
    MemoryMeter, MemoryRegistry, Meter, Metric, Tenant, TenantRegistry, TenantStatus, UsageEvent,
    tenant_ctx,
};
use ko_graph::{Graph, ScopeCache};
use ko_index::EmbeddingIndex;
use ko_kernel::{Actor, Person, Region, SourceId, TenantCtx, TenantId};
use ko_models::{Embedder, ModelSet, RetryPolicy, Sleeper};
use ko_packs::PackKept;
use ko_policy::{Authorizer, PolicySet};
use ko_skills::{ActionRegistry, SkillSettings};
use ko_store::{MemoryStore, Store};
use ko_vault::Vault;

use crate::board::InterviewBoard;
use crate::error::RuntimeError;
use crate::queue::{JobQueue, MemoryQueue};
use crate::tenant::{Extras, TenantRuntime};
use crate::text_search::TextIndexing;

/// Where a tenant's models come from.
#[async_trait]
pub trait ModelSource: Send + Sync {
    async fn models_for(&self, tenant: &Tenant) -> Result<ModelSet, RuntimeError>;

    /// The per-tenant provider settings behind this source, when it has them (`TenantModels`).
    fn tenant_models(&self) -> Option<&crate::TenantModels> {
        None
    }

    /// Whose provider credential the set `models_for` returns for this tenant uses, as the
    /// opaque name of the rate limit that credential owns (`ResilientChat::with_limit_scope`).
    /// Empty (the default) is the platform's shared credential: every such tenant takes turns on
    /// one limiter. A source that gives a tenant a credential of its own (its key, not the
    /// platform's) must return a scope no other tenant has, for example `tenant:<id>`. Never a
    /// key or anything derived from one. Existing implementors keep the default.
    async fn limit_scope(&self, tenant: &Tenant) -> Result<String, RuntimeError> {
        let _ = tenant;
        Ok(String::new())
    }
}

static START_STEP: std::sync::OnceLock<fn(&'static str)> = std::sync::OnceLock::new();

/// Lets the server record how long the parts of a start take (`ko_api::startup::mark`). The
/// hook is told the name of each step; it decides when the start is over and later steps count.
pub fn set_start_step_hook(hook: fn(&'static str)) {
    let _ = START_STEP.set(hook);
}

fn start_step(step: &'static str) {
    if let Some(hook) = START_STEP.get() {
        hook(step);
    }
}

/// The same model set for every tenant (dev, tests).
pub struct FixedModels(pub ModelSet);

#[async_trait]
impl ModelSource for FixedModels {
    async fn models_for(&self, _tenant: &Tenant) -> Result<ModelSet, RuntimeError> {
        Ok(self.0.clone())
    }
}

/// Connectors configured for a tenant. Built by the host; secrets never pass through jobs.
#[async_trait]
pub trait ConnectorSource: Send + Sync {
    async fn connectors_for(
        &self,
        tenant: &Tenant,
    ) -> Result<Vec<Arc<dyn Connector>>, RuntimeError>;
}

/// No connectors for any tenant (the default).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoConnectors;

#[async_trait]
impl ConnectorSource for NoConnectors {
    async fn connectors_for(
        &self,
        _tenant: &Tenant,
    ) -> Result<Vec<Arc<dyn Connector>>, RuntimeError> {
        Ok(Vec::new())
    }
}

/// A fixed connector list per tenant (dev, tests). Tenants not in the map have none.
#[derive(Clone, Default)]
pub struct FixedConnectors(pub BTreeMap<TenantId, Vec<Arc<dyn Connector>>>);

#[async_trait]
impl ConnectorSource for FixedConnectors {
    async fn connectors_for(
        &self,
        tenant: &Tenant,
    ) -> Result<Vec<Arc<dyn Connector>>, RuntimeError> {
        Ok(self.0.get(&tenant.id).cloned().unwrap_or_default())
    }
}

/// What conflict detection and the pack builders keep from job to job, owned by one [`Runtime`]
/// (spec 0165): the claims of each subject (`ko-conflict`, 0161) and the open conflicts (`ko-packs`,
/// 0156), ids only, per tenant, at most [`KeptSets::max_tenants`] tenants each (the least recently
/// used is dropped). Never shared between runtimes: two runtimes over two stores keep their own.
#[derive(Clone)]
pub struct KeptSets {
    pub conflicts: ConflictKept,
    pub packs: PackKept,
}

impl KeptSets {
    /// Tenants kept by each set at most, unless [`Runtime::with_kept_tenants`] says otherwise.
    pub const DEFAULT_MAX_TENANTS: usize = 32;

    fn with_max_tenants(max: usize) -> Self {
        Self {
            conflicts: ConflictKept::with_max_tenants(max),
            packs: PackKept::with_max_tenants(max),
        }
    }

    /// The most tenants each set keeps at once.
    pub fn max_tenants(&self) -> usize {
        self.conflicts.max_tenants()
    }

    /// Drops what both sets keep for `tenant`.
    pub fn forget_tenant(&self, tenant: TenantId) {
        self.conflicts.forget_tenant(tenant);
        self.packs.forget_tenant(tenant);
    }
}

/// The embedding index and the embedder that fills and queries it.
pub type IndexHandles = (Arc<dyn EmbeddingIndex>, Arc<dyn Embedder>);

/// Everything a `Runtime` is made of.
pub struct RuntimeParts {
    pub store: Arc<dyn Store>,
    pub registry: Arc<dyn TenantRegistry>,
    pub meter: Arc<dyn Meter>,
    pub models: Arc<dyn ModelSource>,
    pub queue: Arc<dyn JobQueue>,
    pub policies: PolicySet,
    pub connectors: Arc<dyn ConnectorSource>,
    /// Outbound actions the host has implemented.
    pub actions: ActionRegistry,
    /// Tenant-approved outbound action names. Default empty: no outbound actions.
    pub allowed_actions: BTreeSet<String>,
    /// When present, every graph the runtime builds seals new sources in it (so erasure
    /// works). `None`: sources are stored as given.
    pub vault: Option<Arc<Vault>>,
    /// When present, claims are embedded after every commit that changes them, and answers and
    /// conflict detection also retrieve by meaning. The embedder embeds both the stored claims
    /// and the questions, so it must be the one the index was filled with.
    pub index: Option<IndexHandles>,
}

/// How a tenant's chat calls are retried (see `ko_models::ResilientChat`).
///
/// The default is the library's: three attempts, 500 ms base delay, 8 s cap, real sleeping
/// and an unseeded jitter. Tests inject a sleeper and a seed.
#[derive(Clone, Default)]
pub struct ChatRetry {
    pub policy: RetryPolicy,
    /// Replaces the function that waits between attempts.
    pub sleeper: Option<Sleeper>,
    /// Fixes the jitter source.
    pub seed: Option<u64>,
}

/// How the worker treats a job that fails (spec 0093).
///
/// Two rules. A failure that is only a lost race for the branch head (`HeadMoved`) is not a
/// failure of the job: the worker runs the job again at once, against the new head, and the
/// queue never hears of it, so it does not count toward [`crate::MAX_ATTEMPTS`]. The one bound
/// is `head_moved_retries` consecutive losses of the same job in this process; each loss means
/// another commit landed, so the system as a whole progressed, and a job that loses that many
/// times in a row is stuck for another reason (or moves the head itself), so it then falls
/// under the ordinary rule. Every other failure goes back to the queue (three failures
/// dead-letter the job), after a wait that doubles with each failure.
///
/// The default waits 250 ms, then 500 ms, with real sleeping. Tests inject a sleeper.
#[derive(Clone)]
pub struct JobRetry {
    /// The wait after the first failure; it doubles after each further one.
    pub base_delay: std::time::Duration,
    /// The longest wait.
    pub max_delay: std::time::Duration,
    /// Consecutive head-moved reruns of one job before the ordinary rule applies.
    pub head_moved_retries: u32,
    /// Replaces the function that waits between attempts.
    pub sleeper: Option<Sleeper>,
}

impl Default for JobRetry {
    fn default() -> Self {
        Self {
            base_delay: std::time::Duration::from_millis(250),
            max_delay: std::time::Duration::from_secs(8),
            head_moved_retries: 100,
            sleeper: None,
        }
    }
}

impl JobRetry {
    /// The wait after the `failures`-th failure of a job (1 for the first).
    pub fn delay(&self, failures: u32) -> std::time::Duration {
        let doublings = failures.saturating_sub(1).min(16);
        self.base_delay
            .saturating_mul(1u32 << doublings)
            .min(self.max_delay)
    }

    pub(crate) async fn wait(&self, failures: u32) {
        let delay = self.delay(failures);
        if delay.is_zero() {
            return;
        }
        match &self.sleeper {
            Some(sleep) => sleep(delay).await,
            None => tokio::time::sleep(delay).await,
        }
    }
}

/// The default of [`Runtime::with_model_phase_in_flight`]: one group in its second stage and
/// the next one in its first. More would only make the groups smaller (a group is what the
/// queue holds when the lane is taken), and a group's second stage costs the same few model
/// rounds whatever its size.
pub const DEFAULT_MODEL_PHASE_IN_FLIGHT: usize = 2;

/// One lane per tenant: at most one job of a tenant runs at a time in this process, however
/// many drains are running. Lanes of different tenants are independent.
///
/// Beside each lane is the tenant's **refresh slot** (spec 0180): a pack refresh does not enter
/// the lane, it takes the slot, so at most one refresh of a tenant runs in this process at a
/// time and a lane job runs meanwhile. The jobs that erase or purge knowledge (`Job::is_erasure`)
/// take the slot too, before the lane, so a refresh and such a job never run together, whichever
/// started first. Lock order: slot, then lane; a refresh takes only the slot and never waits for
/// a lane, so the two cannot deadlock.
#[derive(Clone, Default)]
pub(crate) struct Lanes {
    lanes: Arc<Mutex<BTreeMap<TenantId, Arc<tokio::sync::Mutex<()>>>>>,
    slots: Arc<Mutex<BTreeMap<TenantId, Arc<tokio::sync::Mutex<()>>>>>,
    flights: Arc<Mutex<BTreeMap<TenantId, Flights>>>,
}

/// The ingest groups of one tenant that are under way (spec 0192, spec 0225).
#[derive(Default)]
struct Flights {
    /// How many are extracting: started, extraction not committed yet (spec 0225).
    boarding: usize,
    /// How many are between their extraction and their end.
    count: usize,
    /// The end signal of the newest one: the next one waits for it (`Flight::turn`).
    tail: Option<tokio::sync::watch::Receiver<bool>>,
}

/// One ingest group under way (spec 0192, ADR 0020). It is counted from its start
/// ([`Lanes::board`]): it extracts beside the lane (spec 0225), then takes its place in the order
/// of the tenant's groups ([`Flight::take_off`], while it holds the lane for its last extraction
/// write), so groups of a tenant take their turns in the order their extractions were committed;
/// the flight is counted until it is dropped.
pub(crate) struct Flight {
    lanes: Lanes,
    tenant: TenantId,
    /// In the order of groups (`take_off` was called).
    joined: bool,
    prev: Option<tokio::sync::watch::Receiver<bool>>,
    done: Option<tokio::sync::watch::Sender<bool>>,
}

impl Flight {
    /// The group's extraction is committed: it takes the next place in the order of the
    /// tenant's groups. Call it while the lane is held, so the order of flights is the order of
    /// commits. A second call does nothing.
    pub(crate) fn take_off(&mut self) {
        if self.joined {
            return;
        }
        let (done, ended) = tokio::sync::watch::channel(false);
        let mut flights = self.lanes.flights.lock().unwrap_or_else(|e| e.into_inner());
        let f = flights.entry(self.tenant).or_default();
        f.boarding = f.boarding.saturating_sub(1);
        f.count += 1;
        self.prev = f.tail.replace(ended);
        self.done = Some(done);
        self.joined = true;
    }

    /// Waits until every group of the tenant that was committed before this one has ended
    /// (or was dropped). The model phase and the commit phase of a group run in this order.
    pub(crate) async fn turn(&mut self) {
        self.take_off();
        if let Some(mut prev) = self.prev.take() {
            // An error is the sender dropped: that group is gone, which is also "ended".
            let _ = prev.wait_for(|ended| *ended).await;
        }
    }

    /// This group has ended: the next one may take its turn.
    pub(crate) fn end(&mut self) {
        if let Some(done) = self.done.take() {
            let _ = done.send(true);
        }
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.end();
        let mut flights = self.lanes.flights.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = flights.get_mut(&self.tenant) {
            if self.joined {
                f.count = f.count.saturating_sub(1);
            } else {
                f.boarding = f.boarding.saturating_sub(1);
            }
        }
    }
}

/// A hold on a tenant's lane that says how long it was held (spec 0192): one info line,
/// `ko_worker::lane`, with the tenant, what held it and the milliseconds, when it ends.
pub(crate) struct LaneHold {
    _guard: tokio::sync::OwnedMutexGuard<()>,
    tenant: TenantId,
    pub(crate) what: &'static str,
    since: std::time::Instant,
}

impl LaneHold {
    /// Milliseconds since the lane was taken.
    pub(crate) fn held_ms(&self) -> f64 {
        self.since.elapsed().as_secs_f64() * 1_000.0
    }
}

impl Drop for LaneHold {
    fn drop(&mut self) {
        tracing::info!(
            target: "ko_worker::lane",
            tenant = %self.tenant,
            what = self.what,
            held_ms = self.held_ms(),
            "lane released"
        );
    }
}

fn mutex_of(
    map: &Mutex<BTreeMap<TenantId, Arc<tokio::sync::Mutex<()>>>>,
    tenant: TenantId,
) -> Arc<tokio::sync::Mutex<()>> {
    map.lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(tenant)
        .or_default()
        .clone()
}

impl Lanes {
    fn lane(&self, tenant: TenantId) -> Arc<tokio::sync::Mutex<()>> {
        mutex_of(&self.lanes, tenant)
    }

    /// Whether no job of the tenant is running right now.
    pub(crate) fn is_free(&self, tenant: TenantId) -> bool {
        self.lane(tenant).try_lock().is_ok()
    }

    /// Waits for the tenant's lane (first come, first served) and holds it until dropped; the
    /// hold is timed and named for the lane log (spec 0192).
    pub(crate) async fn hold(&self, tenant: TenantId, what: &'static str) -> LaneHold {
        let guard = self.lane(tenant).lock_owned().await;
        LaneHold {
            _guard: guard,
            tenant,
            what,
            since: std::time::Instant::now(),
        }
    }

    /// How many ingest groups of the tenant are between their extraction and their end.
    pub(crate) fn in_flight(&self, tenant: TenantId) -> usize {
        self.flights
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&tenant)
            .map_or(0, |f| f.count)
    }

    /// How many ingest groups of the tenant are extracting (spec 0225).
    pub(crate) fn extracting(&self, tenant: TenantId) -> usize {
        self.flights
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&tenant)
            .map_or(0, |f| f.boarding)
    }

    /// Counts a group that starts (the caller holds the lane; interview work, spec 0226, counts
    /// itself once it holds its interview's lock). It is not in the order of the tenant's groups
    /// until [`Flight::take_off`].
    pub(crate) fn board(&self, tenant: TenantId) -> Flight {
        let mut flights = self.flights.lock().unwrap_or_else(|e| e.into_inner());
        flights.entry(tenant).or_default().boarding += 1;
        Flight {
            lanes: self.clone(),
            tenant,
            joined: false,
            prev: None,
            done: None,
        }
    }

    /// The tenant's refresh slot if it is free right now (no refresh and no erasing job of the
    /// tenant runs in this process), held until dropped.
    pub(crate) fn try_slot(&self, tenant: TenantId) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        mutex_of(&self.slots, tenant).try_lock_owned().ok()
    }

    /// Waits for the tenant's refresh slot and holds it until dropped.
    pub(crate) async fn slot(&self, tenant: TenantId) -> tokio::sync::OwnedMutexGuard<()> {
        mutex_of(&self.slots, tenant).lock_owned().await
    }
}

/// What the last sync job of a connector did (kept in memory by the runtime; no cursor,
/// secret or error text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncSummary {
    pub at: DateTime<Utc>,
    pub new_sources: usize,
    pub documents_created: usize,
    pub documents_updated: usize,
    pub unchanged: usize,
    pub shredded: usize,
    /// The connector has nothing more for now.
    pub done: bool,
    /// The run ended with a connector error.
    pub failed: bool,
}

/// A request to create a tenant.
#[derive(Debug, Clone)]
pub struct NewTenant {
    pub slug: String,
    pub name: String,
    pub region: Region,
    pub domains: Vec<String>,
    pub regulated: bool,
    pub admin: Person,
}

/// Shared handles; cheap to clone.
#[derive(Clone)]
pub struct Runtime {
    store: Arc<dyn Store>,
    registry: Arc<dyn TenantRegistry>,
    meter: Arc<dyn Meter>,
    authorizer: Arc<Authorizer>,
    models: Arc<dyn ModelSource>,
    queue: Arc<dyn JobQueue>,
    connectors: Arc<dyn ConnectorSource>,
    actions: ActionRegistry,
    allowed_actions: BTreeSet<String>,
    regulated_actions: BTreeSet<String>,
    chat_retry: ChatRetry,
    syncs: Arc<Mutex<BTreeMap<(TenantId, String), SyncSummary>>>,
    vault: Option<Arc<Vault>>,
    index: Option<IndexParts>,
    /// Tenants whose crash repair ran in this process.
    repaired_tenants: Arc<Mutex<BTreeSet<TenantId>>>,
    /// Shared by every clone: when set, a tenant's first crash repair runs in a task of its
    /// own instead of inside the first [`Runtime::tenant`] call (see
    /// [`Runtime::repair_in_background`]).
    background_repair: Arc<std::sync::atomic::AtomicBool>,
    /// The crash repairs running in the background, which [`Runtime::shutdown`] waits for.
    repairs: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    /// Sources repair has queued in this process (so a repair run twice queues them once).
    repaired_sources: Arc<Mutex<BTreeSet<SourceId>>>,
    /// Interview work in progress in this process (spec 0062).
    interviews: InterviewBoard,
    /// Days within which an erasure's purge must have run (`KO_ERASURE_PURGE_DAYS`).
    purge_days: u32,
    /// The tenant lanes jobs run in (spec 0093).
    lanes: Lanes,
    job_retry: JobRetry,
    /// The one scope-table cache of this runtime's store, shared by every graph handle it
    /// builds (spec 0110). One cache per store only: its key does not name the store.
    scope_cache: ScopeCache,
    /// Most sources of waiting `Ingest` jobs a worker ingests as one job (1: off).
    ingest_coalescing: usize,
    /// The text index search at the head of `main` goes through (spec 0143); `None`: the
    /// store's own search.
    text: Option<Arc<TextIndexing>>,
    /// What conflict detection and pack building keep between jobs (spec 0165); `None`: off,
    /// every engine keeps its own for the one job it lives in.
    kept: Option<KeptSets>,
    /// How long after a save the packs it made stale are rebuilt (spec 0164, ADR 0018); zero
    /// rebuilds them inside the save's own job, as before.
    pack_refresh_delay: Duration,
    /// The most ingest groups of a tenant between their extraction and their end at once
    /// (spec 0192); below 2 the model phase stays on the lane, as before.
    model_phase_in_flight: usize,
    /// How the upload vault of every tenant reads media and the free space (spec 0216), shared
    /// by every clone so a host (or a test) may set it after the runtime is handed out.
    files_setup: Arc<std::sync::RwLock<FilesSetup>>,
    /// File reads (transcription, video) running beside the lanes in this process (spec 0216).
    extract_reads: Arc<tokio::sync::Semaphore>,
    /// The files being read beside the lanes in this process now, which the stuck-file sweep
    /// leaves alone whatever the queue says (spec 0216).
    files_reading: FilesReading,
}

/// The files being read in this process now (spec 0216), by tenant.
pub(crate) type FilesReading = Arc<Mutex<BTreeSet<(TenantId, ko_files::ItemId)>>>;

/// The most file reads (`ExtractFile`) that run at once in a process, beside the lanes
/// (spec 0216). Each holds a temporary copy of its file and runs `ffmpeg`; speech-to-text runs
/// one call at a time whatever this says.
pub const MAX_EXTRACT_READS: usize = 2;

/// Overrides of the upload vault's media setup (spec 0216): `None` keeps the default.
#[derive(Clone, Default)]
pub(crate) struct FilesSetup {
    pub media: Option<ko_files::MediaConfig>,
    pub free_space: Option<ko_files::FreeSpaceProbe>,
}

/// The embedding index and the embedder that fills and queries it.
#[derive(Clone)]
pub(crate) struct IndexParts {
    pub index: Arc<dyn EmbeddingIndex>,
    pub embedder: Arc<dyn Embedder>,
}

impl Runtime {
    pub fn new(parts: RuntimeParts) -> Self {
        Self {
            store: parts.store,
            registry: parts.registry,
            meter: parts.meter,
            authorizer: Arc::new(Authorizer::new(parts.policies)),
            models: parts.models,
            queue: parts.queue,
            connectors: parts.connectors,
            actions: parts.actions,
            allowed_actions: parts.allowed_actions,
            regulated_actions: BTreeSet::new(),
            chat_retry: ChatRetry::default(),
            syncs: Arc::default(),
            vault: parts.vault,
            index: parts
                .index
                .map(|(index, embedder)| IndexParts { index, embedder }),
            repaired_tenants: Arc::default(),
            background_repair: Arc::default(),
            repairs: Arc::default(),
            repaired_sources: Arc::default(),
            interviews: InterviewBoard::default(),
            purge_days: ko_graph::DEFAULT_PURGE_DAYS,
            lanes: Lanes::default(),
            job_retry: JobRetry::default(),
            scope_cache: ScopeCache::default(),
            ingest_coalescing: 1,
            text: None,
            kept: Some(KeptSets::with_max_tenants(KeptSets::DEFAULT_MAX_TENANTS)),
            pack_refresh_delay: Duration::ZERO,
            model_phase_in_flight: DEFAULT_MODEL_PHASE_IN_FLIGHT,
            files_setup: Arc::default(),
            extract_reads: Arc::new(tokio::sync::Semaphore::new(MAX_EXTRACT_READS)),
            files_reading: Arc::default(),
        }
    }

    /// Where every tenant's upload vault keeps media and how it runs `ffmpeg` (spec 0216),
    /// instead of the environment's ([`ko_files::MediaConfig::from_env`]). Shared by every clone
    /// of this runtime, also those made before the call.
    pub fn set_media_config(&self, config: ko_files::MediaConfig) {
        self.files_setup
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .media = Some(config);
    }

    /// How every tenant's upload vault reads the free space of the data volume (spec 0216),
    /// instead of asking the file system. For tests and for a host that knows better.
    pub fn set_free_space_probe(&self, probe: ko_files::FreeSpaceProbe) {
        self.files_setup
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .free_space = Some(probe);
    }

    pub(crate) fn files_setup(&self) -> FilesSetup {
        self.files_setup
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The slots for file reads beside the lanes (spec 0216).
    pub(crate) fn extract_reads(&self) -> &Arc<tokio::sync::Semaphore> {
        &self.extract_reads
    }

    /// The files being read beside the lanes in this process (spec 0216).
    pub(crate) fn files_reading(&self) -> &FilesReading {
        &self.files_reading
    }

    /// Searches the head of `main` through `index` (ADR 0017, spec 0143) instead of the store's
    /// search, for every graph this runtime builds: the index is kept current by every commit
    /// to `main` made through it, catches up after another process's, is rebuilt when empty,
    /// and forgets erased nodes in a purge. Other branches and old commits keep using the store.
    pub fn with_text_index(mut self, index: Arc<dyn ko_index::TextIndex>) -> Self {
        self.text = Some(Arc::new(TextIndexing::new(self.store.clone(), index)));
        self
    }

    /// The text index, when the runtime has one.
    pub fn text_indexing(&self) -> Option<&Arc<TextIndexing>> {
        self.text.as_ref()
    }

    /// Waits for the work this runtime started in the background: the text index's queued and
    /// running catch-ups (spec 0146). A host calls it when it stops, after it stopped accepting
    /// requests, so no catch-up task outlives it. Nothing else here runs detached.
    pub async fn shutdown(&self) {
        let repairs: Vec<_> =
            std::mem::take(&mut *self.repairs.lock().unwrap_or_else(|e| e.into_inner()));
        for repair in repairs {
            let _ = repair.await;
        }
        if let Some(text) = &self.text {
            text.settle().await;
        }
    }

    /// From now on, for this runtime and every clone of it, a tenant's first crash repair in
    /// this process runs in a task of its own, so the first use of the tenant (a server's start,
    /// or the request that woke it) does not wait for it. The repair only queues `Ingest` jobs
    /// for sources a crash left behind, and a worker runs those later anyway. A host that stops
    /// waits for it in [`Runtime::shutdown`]. Off by default: tests and tools see the repair done
    /// when [`Runtime::tenant`] returns.
    pub fn repair_in_background(&self) {
        self.background_repair
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The same runtime over another job queue (spec 0111: a test, or a host, that wraps or
    /// replaces the queue; jobs already in the old queue stay there).
    pub fn with_queue(mut self, queue: Arc<dyn JobQueue>) -> Self {
        self.queue = queue;
        self
    }

    /// How failed jobs are retried (see [`JobRetry`]).
    pub fn with_job_retry(mut self, retry: JobRetry) -> Self {
        self.job_retry = retry;
        self
    }

    /// The most sources of one tenant's waiting `Ingest` jobs that a [`crate::Worker`] over this
    /// runtime ingests as one job (spec 0110; [`crate::MAX_COALESCED_SOURCES`] is the value the
    /// server should use). Default 1: every job runs alone, as before this spec. A worker's own
    /// `with_max_coalesced` wins.
    pub fn with_ingest_coalescing(mut self, sources: usize) -> Self {
        self.ingest_coalescing = sources.max(1);
        self
    }

    pub(crate) fn ingest_coalescing(&self) -> usize {
        self.ingest_coalescing
    }

    pub(crate) fn job_retry(&self) -> &JobRetry {
        &self.job_retry
    }

    pub(crate) fn lanes(&self) -> &Lanes {
        &self.lanes
    }

    /// The number of days within which an erasure's purge must have run and every backup taken
    /// before it must have expired (1 to 365; anything else is clamped). Default
    /// [`ko_graph::DEFAULT_PURGE_DAYS`]. After this, a purge still pending is overdue.
    pub fn with_erasure_purge_days(mut self, days: u32) -> Self {
        self.purge_days = days.clamp(1, 365);
        self
    }

    /// Turns the kept sets of this runtime (spec 0165) on (the default) or off. Off, every engine
    /// keeps its own, for the one job it lives in, as before 0165. The results are the same;
    /// only the number of reads differs. A measurement switch and an incident lever. Turning it
    /// on again starts empty.
    #[must_use]
    pub fn with_kept_sets(mut self, on: bool) -> Self {
        self.kept = on.then(|| KeptSets::with_max_tenants(KeptSets::DEFAULT_MAX_TENANTS));
        self
    }

    /// Keeps at most `max` tenants (at least one) in each kept set, and turns them on. Replaces
    /// the sets (empty).
    #[must_use]
    pub fn with_kept_tenants(mut self, max: usize) -> Self {
        self.kept = Some(KeptSets::with_max_tenants(max));
        self
    }

    /// The kept sets of this runtime, when on.
    pub fn kept_sets(&self) -> Option<&KeptSets> {
        self.kept.as_ref()
    }

    /// Runs `future` so that engines that others build for it (the ingest pipeline) keep their
    /// sets in this runtime's, not in their own for one job. A future that spawns must wrap again.
    pub(crate) async fn with_kept_scope<F: std::future::Future>(&self, future: F) -> F::Output {
        // Boxed: the job's future is large, and a debug build keeps every future of a test on
        // one small stack; the wrappers must not copy it around.
        let future = Box::pin(future);
        match &self.kept {
            Some(kept) => Box::pin(kept.conflicts.scope(kept.packs.scope(future))).await,
            None => future.await,
        }
    }

    /// How long after a save the packs it made stale are rebuilt (spec 0164, ADR 0018). Default
    /// zero: the save's own job rebuilds them before it ends, exactly as before. Above zero a
    /// save's job rebuilds none; it makes sure one `Job::PackRefresh` is waiting for the
    /// tenant, due `delay` after the first save it covers, and that job rebuilds every pack
    /// made stale since, once. Erasure, retraction and every other path that removes text
    /// rebuild at once whatever the delay. The server's default is 30 seconds
    /// (`KO_PACK_REFRESH_DELAY_SECS`); a delay is only as good as the polling that runs the
    /// job when it is due, so a pack may be behind by the delay plus one poll.
    #[must_use]
    pub fn with_pack_refresh_delay(mut self, delay: Duration) -> Self {
        self.pack_refresh_delay = delay;
        self
    }

    /// How many ingest groups of one tenant may be between their extraction and their end at once
    /// (spec 0192, ADR 0020), and how many may be extracting at once (spec 0225). A group holds
    /// the tenant's lane only to start; it makes its extraction's model requests **without** the
    /// lane and takes it briefly to write each window, then makes its conflict checks (the model
    /// phase) without it, and takes it again only to write what the checks found, score beliefs and
    /// mark the sources. Groups of a tenant end in the order their extractions were committed.
    /// A correction's checks (`Job::Detect`), a re-check batch and interview work run the same way
    /// and count toward the same bound (spec 0226). `0` or `1` keeps everything on the lane, as
    /// before spec 0192; the default is [`DEFAULT_MODEL_PHASE_IN_FLIGHT`].
    #[must_use]
    pub fn with_model_phase_in_flight(mut self, groups: usize) -> Self {
        self.model_phase_in_flight = groups;
        self
    }

    /// See [`Runtime::with_model_phase_in_flight`].
    pub fn model_phase_in_flight(&self) -> usize {
        self.model_phase_in_flight
    }

    /// See [`Runtime::with_pack_refresh_delay`].
    pub fn pack_refresh_delay(&self) -> Duration {
        self.pack_refresh_delay
    }

    /// See [`Runtime::with_erasure_purge_days`].
    pub fn erasure_purge_days(&self) -> u32 {
        self.purge_days
    }

    /// A counter that changes whenever a job working an interview ends (spec 0062): a client
    /// that waits for interview work looks again each time it changes.
    pub fn interview_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.interviews.subscribe()
    }

    /// The vault that seals sources and holds secrets, when the runtime has one.
    pub fn vault(&self) -> Option<&Arc<Vault>> {
        self.vault.as_ref()
    }

    /// The embedding index (and its embedder), when the runtime has one.
    pub fn index(&self) -> Option<IndexHandles> {
        self.index
            .as_ref()
            .map(|i| (i.index.clone(), i.embedder.clone()))
    }

    /// The summary of the connector's last sync job for the tenant, if one ran.
    pub fn last_sync(&self, tenant: TenantId, connector: &str) -> Option<SyncSummary> {
        self.syncs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(tenant, connector.to_owned()))
            .cloned()
    }

    pub(crate) fn record_sync(&self, tenant: TenantId, connector: &str, summary: SyncSummary) {
        self.syncs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((tenant, connector.to_owned()), summary);
    }

    /// Actions that regulated tenants may use in addition to being in `allowed_actions`.
    /// Default empty: a regulated tenant runs no outbound actions.
    pub fn with_regulated_actions(mut self, actions: BTreeSet<String>) -> Self {
        self.regulated_actions = actions;
        self
    }

    /// How every tenant's chat calls are retried. Default: [`ChatRetry::default`].
    pub fn with_chat_retry(mut self, retry: ChatRetry) -> Self {
        self.chat_retry = retry;
        self
    }

    /// All-in-memory runtime for dev and tests.
    pub fn in_memory(models: ModelSet) -> Self {
        Self::in_memory_with(models, Arc::new(NoConnectors), ActionRegistry::new())
    }

    /// Like [`Runtime::in_memory`] with connectors and outbound actions.
    pub fn in_memory_with(
        models: ModelSet,
        connectors: Arc<dyn ConnectorSource>,
        actions: ActionRegistry,
    ) -> Self {
        Self::new(RuntimeParts {
            store: Arc::new(MemoryStore::new()),
            registry: Arc::new(MemoryRegistry::new()),
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(FixedModels(models)),
            queue: Arc::new(MemoryQueue::new()),
            policies: PolicySet::default_policies(),
            connectors,
            actions,
            allowed_actions: BTreeSet::new(),
            vault: Some(Arc::new(Vault::in_memory())),
            index: None,
        })
        .with_text_index(Arc::new(ko_index::TantivyTextIndex::in_memory()))
    }

    /// All-in-memory runtime whose tenants may choose their own model provider (spec 0038):
    /// tenants without a setting use `default` (the environment-configured set), the rest use
    /// the provider their admin saved, with keys in a `MemorySecrets`. `policy` is the
    /// operator's rule for private model hosts. The same registry serves both.
    pub fn in_memory_with_tenant_models(
        default: ModelSet,
        connectors: Arc<dyn ConnectorSource>,
        actions: ActionRegistry,
        policy: ko_control::HostPolicy,
    ) -> Self {
        let registry = Arc::new(MemoryRegistry::new());
        let vault = Arc::new(Vault::in_memory());
        let models = crate::TenantModels::new(
            Arc::new(FixedModels(default)),
            registry.clone(),
            Arc::new(crate::VaultSecrets::new(vault.clone())),
        )
        .with_host_policy(policy);
        Self::new(RuntimeParts {
            store: Arc::new(MemoryStore::new()),
            registry,
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(models),
            queue: Arc::new(MemoryQueue::new()),
            policies: PolicySet::default_policies(),
            connectors,
            actions,
            allowed_actions: BTreeSet::new(),
            vault: Some(vault),
            index: None,
        })
        .with_text_index(Arc::new(ko_index::TantivyTextIndex::in_memory()))
    }

    /// Registers the tenant, bootstraps its graph with the admin, marks it Active.
    ///
    /// If bootstrap fails the tenant stays `Provisioning` and the error is returned.
    pub async fn provision(
        &self,
        new: NewTenant,
        now: DateTime<Utc>,
    ) -> Result<Tenant, RuntimeError> {
        let mut tenant = Tenant {
            id: TenantId::new(),
            slug: new.slug,
            name: new.name,
            region: new.region,
            domains: new.domains,
            regulated: new.regulated,
            status: TenantStatus::Provisioning,
            created_at: now,
        };
        self.registry.create(tenant.clone()).await?;
        // Domains are stored lowercase by the registry; return what it holds.
        let ctx = TenantCtx::new(tenant.id, tenant.region.clone(), Actor::System);
        self.graph().bootstrap(&ctx, new.admin).await?;
        self.registry
            .set_status(tenant.id, TenantStatus::Active)
            .await?;
        tenant.domains = tenant.domains.iter().map(|d| d.to_lowercase()).collect();
        tenant.status = TenantStatus::Active;
        Ok(tenant)
    }

    /// Builds the tenant's engines. Fails with `UnknownTenant` for a missing id and with the
    /// control error for a tenant that is not active.
    pub async fn tenant(&self, id: TenantId) -> Result<TenantRuntime, RuntimeError> {
        let rt = self.build_tenant(id).await?;
        // Crash repair, once per tenant after start. A failure is logged and tried again on
        // the tenant's next use; it never keeps the tenant from working.
        let first = self
            .repaired_tenants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id);
        if first
            && self
                .background_repair
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            let runtime = self.clone();
            let task = tokio::spawn(async move {
                let repaired = match runtime.build_tenant(id).await {
                    Ok(rt) => rt.repair().await,
                    Err(e) => Err(e),
                };
                if let Err(e) = repaired {
                    runtime.repair_failed(id, &e);
                }
            });
            let mut repairs = self.repairs.lock().unwrap_or_else(|e| e.into_inner());
            repairs.retain(|t| !t.is_finished());
            repairs.push(task);
            start_step("tenant runtime: crash repair started in the background");
        } else if first {
            if let Err(e) = rt.repair().await {
                self.repair_failed(id, &e);
            }
            start_step("tenant runtime: crash repair done");
        }
        Ok(rt)
    }

    /// A tenant's engines, without the crash repair of [`Runtime::tenant`].
    async fn build_tenant(&self, id: TenantId) -> Result<TenantRuntime, RuntimeError> {
        let tenant = self
            .registry
            .get(id)
            .await?
            .ok_or(RuntimeError::UnknownTenant(id))?;
        start_step("tenant runtime: registry read");
        // Also the active-status gate.
        tenant_ctx(&tenant, Actor::System)?;
        let models = self.models.models_for(&tenant).await?;
        start_step("tenant runtime: models ready");
        models.validate(tenant.regulated)?;
        // A tenant's own provider settings mean its own credential, so its own rate limit; every
        // other tenant calls with the platform's credential and shares one limiter.
        let limit_scope = self.models.limit_scope(&tenant).await?;
        start_step("tenant runtime: limit scope read");
        let connectors = self.connectors.connectors_for(&tenant).await?;
        start_step("tenant runtime: connectors ready");
        let settings = SkillSettings {
            allowed_actions: self.allowed_actions.clone(),
            regulated: tenant.regulated,
            regulated_actions: self.regulated_actions.clone(),
        };
        let rt = TenantRuntime::build(
            tenant,
            self.graph(),
            models,
            self.meter.clone(),
            self.queue.clone(),
            Extras {
                connectors,
                actions: self.actions.clone(),
                settings,
                retry: self.chat_retry.clone(),
                limit_scope,
                index: self.index.clone(),
                repaired: self.repaired_sources.clone(),
                board: self.interviews.clone(),
                vault: self.vault.clone(),
                purge_days: self.purge_days,
                text: self.text.clone(),
                kept: self.kept.clone(),
                pack_refresh_delay: self.pack_refresh_delay,
                files_setup: self.files_setup(),
                files_reading: self.files_reading.clone(),
            },
        );
        start_step("tenant runtime: built");
        Ok(rt)
    }

    /// A failed crash repair is logged and tried again on the tenant's next use; it never keeps
    /// the tenant from working.
    fn repair_failed(&self, id: TenantId, e: &RuntimeError) {
        tracing::warn!(tenant = %id, error = %e, "crash repair failed");
        self.repaired_tenants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// The tenant-settable model providers, when the runtime was built over `TenantModels`.
    pub fn tenant_models(&self) -> Option<&crate::TenantModels> {
        self.models.tenant_models()
    }

    /// The tenants this process can serve: registered tenants whose graph its store holds (for
    /// the in-memory store the graphs of this process, for a persistent one every tenant whose
    /// data directory it has opened). A tenant whose graph cannot be reached, for any reason,
    /// is left out: its jobs wait for a process that holds it (spec 0075). Registry or store
    /// trouble yields fewer tenants, never a job run against a graph that is not there.
    pub async fn served_tenants(&self) -> Vec<TenantId> {
        let tenants = match self.registry.list().await {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!(error = %e, "cannot list tenants to find the ones this process serves");
                return Vec::new();
            }
        };
        let mut served = Vec::new();
        for tenant in tenants {
            // Any status: a suspended tenant's job still runs here and fails on the active
            // gate in `Runtime::tenant`, as before; whether the graph is here is what counts.
            let ctx = TenantCtx::new(tenant.id, tenant.region.clone(), Actor::System);
            if self
                .store
                .resolve(&ctx, &ko_store::Ref::main())
                .await
                .is_ok()
            {
                served.push(tenant.id);
            }
        }
        served
    }

    pub fn registry(&self) -> &Arc<dyn TenantRegistry> {
        &self.registry
    }

    pub fn meter(&self) -> &Arc<dyn Meter> {
        &self.meter
    }

    pub fn queue(&self) -> &Arc<dyn JobQueue> {
        &self.queue
    }

    pub fn store(&self) -> &Arc<dyn Store> {
        &self.store
    }

    pub fn authorizer(&self) -> &Arc<Authorizer> {
        &self.authorizer
    }

    fn graph(&self) -> Graph {
        // Every handle shares one scope cache, so a commit's scope table is loaded once however
        // many jobs and requests read it (spec 0107); a fresh cache per call is always cold.
        let mut graph = Graph::new(self.store.clone(), self.authorizer.clone())
            .with_scope_cache(self.scope_cache.clone());
        if let Some(text) = &self.text {
            graph = graph.with_text_search(text.clone());
        }
        match &self.vault {
            Some(vault) => graph.with_vault((**vault).clone()),
            None => graph,
        }
    }
}

pub(crate) async fn record(
    meter: &dyn Meter,
    tenant: TenantId,
    metric: Metric,
    quantity: u64,
    at: DateTime<Utc>,
) {
    meter
        .record(UsageEvent {
            tenant,
            metric,
            quantity,
            at,
        })
        .await;
}
