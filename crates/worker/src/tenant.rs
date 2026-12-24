//! A tenant's engines over one shared graph.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use crate::text_search::TextIndexing;
use chrono::{DateTime, Utc};
use ko_answer::{AnswerConfig, AnswerEngine, Outcome, StepSink};
use ko_belief::{BeliefConfig, BeliefEngine};
use ko_chat::{Asked, ChatConfig, ChatEngine, ProposalId, Saved, Stop, ThreadId, TurnId};
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_connectors::{Connector, SyncConfig, SyncEngine, SyncReport};
use ko_control::{Meter, MeteredChat, Metric, Tenant};
use ko_files::{Changed, Erased, Files, ItemId, Placement, Target, Upload, Uploaded};
use ko_graph::{Erasure, Graph, PersonErasure, PurgeReport};
use ko_index::Indexer;
use ko_interview::{Agenda, AutonomyPolicy, Completed, Pipeline, Sessions};
use ko_kernel::{
    Actor, BranchName, Cause, ClaimId, CommitId, ConflictId, DERIVED_FROM, Goal, InterviewId,
    KernelType, Label, LabelSet, Node, NodeId, PersonId, Record, ScopeKind, Source, SourceContent,
    SourceId, TenantCtx, TypeName,
};
use ko_models::{Embedder, ModelError, ModelSet, ResilientChat};
use ko_ontology::Proposal;
use ko_packs::{PackBuilder, PackConfig};
use ko_policy::{Action, Resource};
use ko_skills::{ActionRegistry, SkillEngine, SkillSettings, TriggerEvent};
use ko_store::{Commit, Ref, records_of};

use crate::board::InterviewBoard;
use crate::error::RuntimeError;
use crate::queue::{Job, JobQueue};
use crate::runtime::{ChatRetry, IndexParts, KeptSets, record};

/// A tenant's engines, built on demand; cheap to build.
pub struct TenantRuntime {
    pub tenant: Tenant,
    pub graph: Graph,
    /// `chat` retries transient failures and replies that miss a required field
    /// (`ResilientChat`) around a `MeteredChat` for this tenant: every attempt that returned a
    /// reply is metered, retries included.
    pub models: ModelSet,
    pub agenda: Agenda,
    pub sessions: Sessions,
    pub conflicts: ConflictEngine,
    pub beliefs: BeliefEngine,
    pub packs: PackBuilder,
    pub pipeline: Pipeline,
    pub answers: AnswerEngine,
    pub sync: SyncEngine,
    pub skills: SkillEngine,
    /// Threads, personal memory and capture. Its models are metered for this tenant.
    pub chat: ChatEngine,
    /// The connectors configured for this tenant.
    pub connectors: Vec<Arc<dyn Connector>>,
    /// The upload vault; `None` when the runtime has no vault to seal files with.
    files: Option<Files>,
    /// The semantic index questions search, kept to build per-conversation answer engines.
    search_index: Option<Arc<dyn ko_index::EmbeddingIndex>>,
    meter: Arc<dyn Meter>,
    queue: Arc<dyn JobQueue>,
    indexer: Option<Indexer>,
    /// The text index, forgotten from in a purge (spec 0143).
    text: Option<Arc<TextIndexing>>,
    repaired: Arc<Mutex<BTreeSet<SourceId>>>,
    board: InterviewBoard,
    purge_days: u32,
    pack_refresh_delay: std::time::Duration,
    /// Files read beside the lanes in this process now (spec 0216), shared by the runtime.
    files_reading: crate::runtime::FilesReading,
}

/// A file still `Pending` this long after its upload, with no job to read it, is queued again or
/// given up on by the stuck-file sweep (spec 0216).
pub const STUCK_FILE_AFTER: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// What a file whose reading kept stopping says in the Vault (spec 0216).
pub const STUCK_FILE_REASON: &str = "reading this file stopped too often; upload it again";

/// What the stuck-file sweep did (spec 0216).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweptFiles {
    /// Files queued to be read again.
    pub requeued: usize,
    /// Files marked failed (queued again too often already).
    pub failed: usize,
}

mod erasures;
mod interview_work;
mod recheck;

pub use erasures::{CANNOT_PURGE_REASON, ErasureEntry, PurgeInfo, PurgeState, PurgeTick};

pub(crate) use interview_work::InterviewLane;
pub use interview_work::{InterviewWork, WorkState};
pub(crate) use recheck::CountingChat;
pub use recheck::{DEFAULT_RECHECK_MODEL_CALLS, RecheckStart};

/// Node type of the marker that says a source has been through ingest.
const MARKER_TYPE: &str = "IngestMarker";
/// Sources per `Ingest` job queued by repair.
/// Rounds a marker commit is written again after losing a head race.
const MARK_TRIES: usize = 50;

const REPAIR_BATCH: usize = 25;
/// Commits of `main` inspected when looking for what a handler just wrote.
const LOG_SCAN: usize = 1000;

fn marker_id(source: SourceId) -> NodeId {
    NodeId::from_uuid(uuid::Uuid::new_v5(
        &source.as_uuid(),
        b"ko-worker/ingest-marker",
    ))
}

/// Meters embedding calls like chat calls: after a successful call, the (estimated) input
/// tokens of the texts, four characters to a token. Providers report no usage for embeddings.
struct MeteredEmbedder {
    inner: Arc<dyn Embedder>,
    meter: Arc<dyn Meter>,
    tenant: ko_kernel::TenantId,
}

#[async_trait::async_trait]
impl Embedder for MeteredEmbedder {
    fn info(&self) -> ko_models::ProviderInfo {
        self.inner.info()
    }

    fn dimensions(&self) -> usize {
        self.inner.dimensions()
    }

    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError> {
        let vectors = self.inner.embed(texts).await?;
        let tokens: u64 = texts
            .iter()
            .map(|t| (t.chars().count() as u64).div_ceil(4))
            .sum();
        record(
            &*self.meter,
            self.tenant,
            Metric::InputTokens,
            tokens,
            Utc::now(),
        )
        .await;
        Ok(vectors)
    }
}

/// The embedder answers use: the index's embedder, and when it fails the tenant's own, so a
/// failing embedding service costs semantic retrieval but never an answer.
struct FallbackEmbedder {
    primary: Arc<dyn Embedder>,
    fallback: Arc<dyn Embedder>,
}

#[async_trait::async_trait]
impl Embedder for FallbackEmbedder {
    fn info(&self) -> ko_models::ProviderInfo {
        self.primary.info()
    }

    fn dimensions(&self) -> usize {
        self.primary.dimensions()
    }

    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError> {
        match self.primary.embed(texts).await {
            Ok(vectors) => Ok(vectors),
            Err(_) => {
                tracing::warn!("index embedder failed; answering with the tenant's embedder");
                self.fallback.embed(texts).await
            }
        }
    }
}

/// Host-configured pieces of a tenant's runtime.
pub(crate) struct Extras {
    pub connectors: Vec<Arc<dyn Connector>>,
    pub actions: ActionRegistry,
    pub settings: SkillSettings,
    pub retry: ChatRetry,
    /// The credential scope of the tenant's chat model for rate limiting: empty for the platform's
    /// shared credential, the tenant's own scope when it brought its own provider settings.
    pub limit_scope: String,
    pub index: Option<IndexParts>,
    pub repaired: Arc<Mutex<BTreeSet<SourceId>>>,
    pub board: InterviewBoard,
    pub vault: Option<Arc<ko_vault::Vault>>,
    pub purge_days: u32,
    pub text: Option<Arc<TextIndexing>>,
    /// The kept sets of the runtime (spec 0165); `None`: every engine keeps its own, for a job.
    pub kept: Option<KeptSets>,
    /// Zero: a save's job rebuilds the packs it made stale; above: it schedules a refresh.
    pub pack_refresh_delay: std::time::Duration,
    /// The upload vault's media setup and free-space probe, when the host set them (spec 0216).
    pub files_setup: crate::runtime::FilesSetup,
    /// Files read beside the lanes in this process now (spec 0216).
    pub files_reading: crate::runtime::FilesReading,
}

/// How often a request's own write is run again when other writers keep moving the head under
/// it. The chat engine already tries five times in a row; this adds rounds, each after a
/// yield, so a burst of writers (jobs and people) does not turn a save into an error.
const DIRECT_WRITE_ROUNDS: u32 = 20;

/// Runs a direct write (one that commits in the request, not in a job) again while it fails
/// only because the head moved. The write must be one atomic commit that checks its own
/// preconditions again on each run: when it returns an error, nothing was stored. After the
/// last round the head-moved error is returned: the caller answers with an error, never with
/// success for a write that was not stored.
async fn retry_direct_write<T, F, Fut>(mut attempt: F) -> Result<T, RuntimeError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, RuntimeError>>,
{
    let mut round = 1;
    loop {
        match attempt().await {
            Err(e) if e.is_head_moved() && round < DIRECT_WRITE_ROUNDS => {
                round += 1;
                tokio::task::yield_now().await;
            }
            other => return other,
        }
    }
}

impl TenantRuntime {
    pub(crate) fn build(
        tenant: Tenant,
        graph: Graph,
        raw: ModelSet,
        meter: Arc<dyn Meter>,
        queue: Arc<dyn JobQueue>,
        extras: Extras,
    ) -> Self {
        let mut models = raw;
        // Metering sits inside the retries so that each attempt that cost money is counted.
        let metered = Arc::new(MeteredChat::new(models.chat, meter.clone(), tenant.id));
        // The limiter follows the credential (empty scope: the platform's, shared); the tenant's
        // name only orders callers waiting on a shared limiter. No key, nothing derived from one.
        let mut resilient = ResilientChat::new(metered, extras.retry.policy)
            .with_limit_scope(&extras.limit_scope)
            .with_tenant(tenant.id.to_string());
        if let Some(sleeper) = extras.retry.sleeper {
            resilient = resilient.with_sleeper(sleeper);
        }
        if let Some(seed) = extras.retry.seed {
            resilient = resilient.with_seed(seed);
        }
        models.chat = Arc::new(resilient);
        let chat = models.chat.clone();
        // With an index, one metered embedder serves indexing, conflict candidates and
        // questions, so what is stored and what is asked live in the same vector space.
        let semantic = extras.index.map(|parts| {
            let embedder: Arc<dyn Embedder> = Arc::new(MeteredEmbedder {
                inner: parts.embedder,
                meter: meter.clone(),
                tenant: tenant.id,
            });
            (parts.index, embedder)
        });
        let search_index = semantic.as_ref().map(|(index, _)| index.clone());
        let files_setup = extras.files_setup;
        let files = extras.vault.map(|vault| {
            let mut files = Files::new(graph.clone(), vault);
            if let Some(media) = files_setup.media {
                files = files.with_media(media);
            }
            if let Some(probe) = files_setup.free_space {
                files = files.with_free_space_probe(probe);
            }
            match &models.stt {
                Some(stt) => files.with_stt(stt.clone(), tenant.regulated),
                None => files,
            }
        });
        let mut indexer = None;
        let mut pipeline = Pipeline::new(graph.clone(), chat.clone());
        let mut conflicts =
            ConflictEngine::new(graph.clone(), chat.clone(), DetectConfig::default());
        let mut packs = PackBuilder::new(graph.clone(), chat.clone(), PackConfig::default());
        if let Some(kept) = &extras.kept {
            conflicts = conflicts.with_kept(kept.conflicts.clone());
            packs = packs.with_kept(kept.packs.clone());
        }
        let answer_engine = |models: &ModelSet| {
            let engine = AnswerEngine::new(graph.clone(), models.clone(), AnswerConfig::default());
            match &semantic {
                Some((index, _)) => engine.with_index(index.clone()),
                None => engine,
            }
        };
        if let Some((index, embedder)) = &semantic {
            models.embedder = Arc::new(FallbackEmbedder {
                primary: embedder.clone(),
                fallback: models.embedder.clone(),
            });
            conflicts = conflicts.with_index(index.clone(), embedder.clone());
            pipeline = pipeline.with_index(index.clone(), embedder.clone());
            let sys = TenantCtx::new(tenant.id, tenant.region.clone(), Actor::System);
            if let Ok(store) = graph.system_store(&sys) {
                indexer = Some(Indexer::new(store, embedder.clone(), index.clone()));
            }
        }
        // With a delay, a save's ingest leaves the packs to the refresh job (spec 0164).
        if !extras.pack_refresh_delay.is_zero() {
            pipeline = pipeline.without_pack_refresh();
        }
        Self {
            agenda: Agenda::new(graph.clone()),
            sessions: Sessions::new(graph.clone(), chat.clone(), AutonomyPolicy::default()),
            conflicts,
            beliefs: BeliefEngine::new(graph.clone(), BeliefConfig::default()),
            packs,
            pipeline,
            answers: answer_engine(&models),
            sync: SyncEngine::new(graph.clone()),
            skills: SkillEngine::new(
                graph.clone(),
                models.clone(),
                answer_engine(&models),
                extras.actions,
                extras.settings,
            ),
            chat: ChatEngine::new(
                graph.clone(),
                models.clone(),
                answer_engine(&models),
                ChatConfig::default(),
            ),
            connectors: extras.connectors,
            files,
            search_index,
            tenant,
            graph,
            models,
            meter,
            queue,
            indexer,
            text: extras.text,
            repaired: extras.repaired,
            board: extras.board,
            purge_days: extras.purge_days,
            pack_refresh_delay: extras.pack_refresh_delay,
            files_reading: extras.files_reading,
        }
    }

    /// Whether a save's ingest leaves the pack refresh to a delayed job (spec 0164).
    pub(crate) fn defers_packs(&self) -> bool {
        !self.pack_refresh_delay.is_zero()
    }

    /// Makes sure one `PackRefresh` is waiting for this tenant, covering everything after
    /// `before` (the head of `main` before the save's first commit), due `delay` after `now`
    /// (spec 0164). A refresh already waiting is left as it is: it covers an earlier point and
    /// is due earlier, so a later save neither moves its time nor adds a second job. One that
    /// is running does not count (the queue only looks at waiting jobs): its saves are not
    /// all covered, so this adds the next one.
    pub(crate) async fn schedule_pack_refresh(
        &self,
        before: &CommitId,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        let delay = chrono::Duration::from_std(self.pack_refresh_delay)
            .unwrap_or_else(|_| chrono::Duration::hours(1));
        let job = Job::PackRefresh {
            tenant: self.tenant.id,
            after: before.clone(),
            due: now + delay,
            generation: 0,
        };
        self.queue.enqueue_once(job).await?;
        Ok(())
    }

    pub fn ctx(&self, actor: Actor) -> TenantCtx {
        TenantCtx::new(self.tenant.id, self.tenant.region.clone(), actor)
    }

    pub fn system_ctx(&self) -> TenantCtx {
        self.ctx(Actor::System)
    }

    /// The head of `main`.
    pub(crate) async fn head(&self) -> Result<CommitId, RuntimeError> {
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        Ok(store.resolve(&sys, &Ref::main()).await?)
    }

    /// Commits of `main` made after `before`, oldest first.
    pub(crate) async fn commits_since(
        &self,
        before: &CommitId,
    ) -> Result<Vec<Commit>, RuntimeError> {
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        let mut fresh = Vec::new();
        for commit in store.log(&sys, &Ref::main(), LOG_SCAN).await? {
            if &commit.id == before {
                break;
            }
            fresh.push(commit);
        }
        fresh.reverse();
        Ok(fresh)
    }

    /// Brings the embedding index up to date with the commits of `main` after `before`. Does
    /// nothing without an index. A failing index or embedder is logged (never its text) and
    /// ignored: it must not fail ingest, an answer or an erasure; `Job::Reindex` repairs it.
    pub(crate) async fn index_since(&self, before: &CommitId) {
        let Some(indexer) = &self.indexer else {
            return;
        };
        let commits = match self.commits_since(before).await {
            Ok(commits) => commits,
            Err(e) => {
                tracing::warn!(tenant = %self.tenant.id, error = %e, "index update skipped: cannot read the log");
                return;
            }
        };
        let sys = self.system_ctx();
        for commit in &commits {
            if let Err(e) = indexer.apply(&sys, commit).await {
                tracing::warn!(tenant = %self.tenant.id, error = %e, "index update failed");
                return;
            }
        }
    }

    /// [`TenantRuntime::index_since`] for exactly these commits (the ones one ingest group made,
    /// spec 0192: its window on the log also holds the commits of the next group, which that group
    /// indexes itself).
    pub(crate) async fn index_commits(&self, commits: &[Commit]) {
        let Some(indexer) = &self.indexer else {
            return;
        };
        let sys = self.system_ctx();
        for commit in commits {
            if let Err(e) = indexer.apply(&sys, commit).await {
                tracing::warn!(tenant = %self.tenant.id, error = %e, "index update failed");
                return;
            }
        }
    }

    /// Re-embeds everything on `main` (`Job::Reindex`). Without an index there is nothing to
    /// do. Unlike the incremental update this reports failure so the job is retried.
    pub async fn reindex(&self) -> Result<usize, RuntimeError> {
        match &self.indexer {
            Some(indexer) => Ok(indexer.rebuild(&self.system_ctx()).await?),
            None => Ok(0),
        }
    }

    /// Removes erased text from stored history (`Job::PurgeErased`, ADR 0014): the redacted
    /// claims and removed entities leave the retrieval index first (so a failure there retries
    /// with nothing written), then `Graph::apply_purge` rewrites history and records the purge.
    /// A store that cannot purge leaves the erasures pending: that is logged (never any text)
    /// and the job completes, since a retry cannot help; `Graph::purge_state` shows `Pending`.
    /// Idempotent: nothing pending, nothing done.
    pub async fn purge_erased(&self, now: DateTime<Utc>) -> Result<PurgeReport, RuntimeError> {
        let sys = self.system_ctx();
        let plan = self.graph.plan_purge(&sys).await?;
        if plan.is_empty() {
            return Ok(PurgeReport::default());
        }
        // Ask the store first (spec 0085): on storage it refuses to purge safely, nothing is
        // forgotten and no purge is attempted. The job completes; the erasures stay pending
        // and the tick keeps reporting `Blocked`.
        if self.purge_block().await?.is_some() {
            tracing::warn!(
                tenant = %self.tenant.id,
                reason = ko_store::PurgeBlock::StorageCannotPurgeSafely.as_str(),
                "erasure purge is blocked: the storage cannot purge history safely"
            );
            return Ok(PurgeReport::default());
        }
        if let Some(indexer) = &self.indexer {
            indexer.forget(&sys, &plan.index_nodes()).await?;
        }
        // The text index covers every node type: forget every node the erasures rewrote or
        // deleted, whatever its type. A failure here also retries with nothing written.
        if let Some(text) = &self.text {
            self.forget_text(text, &sys, &plan.text_nodes()).await?;
        }
        // A purge rewrites history under unchanged commit ids: nothing cached for the tenant
        // may outlive it, before or after (`apply_purge` clears the scope cache itself). The kept
        // sets of the runtime (spec 0165) go the same way, and a run that holds a set while this
        // happens drops it instead of giving it back.
        ko_ontology::forget_cached(&sys);
        self.packs.forget_tenant(self.tenant.id);
        self.conflicts.forget_tenant(self.tenant.id);
        let applied = self.graph.apply_purge(&sys, plan, now).await;
        ko_ontology::forget_cached(&sys);
        // The runtime's pack builders keep the tenant's open conflicts (ids) from job to job
        // (spec 0156), conflict detection the claims of a subject (spec 0161): the handles are
        // the runtime's (spec 0165), so this drops what lasts.
        self.packs.forget_tenant(self.tenant.id);
        self.conflicts.forget_tenant(self.tenant.id);
        let report = applied?;
        if let Some(text) = &self.text {
            self.forget_text_after(text, &sys, &report).await;
        }
        if report.pending_reason.is_some() {
            tracing::warn!(
                tenant = %self.tenant.id,
                erasures = report.erasures.len(),
                "erasure purge is pending: the store backend cannot purge history"
            );
        }
        Ok(report)
    }

    /// Removes `nodes` from the text index and rewrites its files so no term that only they held
    /// remains. An index that cannot prove that is cleared (it is rebuilt by the next search),
    /// so a purge that reports incomplete never leaves old terms behind. Other errors are
    /// returned: the purge job retries.
    async fn forget_text(
        &self,
        text: &Arc<TextIndexing>,
        sys: &TenantCtx,
        nodes: &[NodeId],
    ) -> Result<(), RuntimeError> {
        if nodes.is_empty() {
            return Ok(());
        }
        let index = text.index().clone();
        let tenant = sys.tenant();
        let purged = text
            .exclusive(sys, async { index.purge(tenant, nodes).await })
            .await;
        match purged {
            Ok(()) => Ok(()),
            Err(e) if ko_index::purge_incomplete(&e) => {
                tracing::warn!(tenant = %tenant, "text index purge incomplete: the index is cleared and rebuilt");
                Ok(text.clear(sys).await?)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// After the purge rewrote history: the derived nodes it rewrote at the head, and those
    /// whose old versions it targeted, may still be indexed with their old words (the rewrite
    /// is a commit of the store's own). They are purged from the index, then read again so the
    /// index holds their present text. Whatever goes wrong here clears the tenant's index (a
    /// rebuild is the proof); the purge itself is done and is not retried.
    async fn forget_text_after(
        &self,
        text: &Arc<TextIndexing>,
        sys: &TenantCtx,
        report: &PurgeReport,
    ) {
        let mut nodes: Vec<NodeId> = report.nodes.clone();
        nodes.extend(report.scrubbed.iter().copied());
        nodes.sort();
        nodes.dedup();
        if nodes.is_empty() {
            return;
        }
        let done = async {
            self.forget_text(text, sys, &nodes).await?;
            text.exclusive(sys, async { text.indexer().refresh(sys, &nodes).await })
                .await?;
            Ok::<(), RuntimeError>(())
        }
        .await;
        if done.is_err() {
            tracing::warn!(tenant = %self.tenant.id, "text index could not be purged after the rewrite: it is cleared and rebuilt");
            if let Err(e) = text.clear(sys).await {
                tracing::warn!(tenant = %self.tenant.id, error = %e, "text index could not be cleared");
            }
        }
    }

    /// Erases a source (see `Graph::erase_source`), then queues `Settle` for the erasure's
    /// commit and drops the retracted claims from the index. The erasure's commit on `main`
    /// is the ledger entry: it names the actor and the source id, never text.
    ///
    /// Idempotent, and safe to retry after a queue failure: once the settle is queued a marker
    /// node records it, and a call that finds the source already erased without that marker
    /// queues the settle again.
    pub async fn erase_source(
        &self,
        ctx: &TenantCtx,
        id: SourceId,
        now: DateTime<Utc>,
    ) -> Result<Erasure, RuntimeError> {
        let before = self.head().await?;
        let erasure = self.graph.erase_source(ctx, id, now).await?;
        self.index_since(&before).await;
        match &erasure.commit {
            Some(commit) => {
                self.enqueue_settle(commit).await?;
                self.mark_erasure_settled(&[(id, commit.clone())], now)
                    .await?;
            }
            None => self.settle_unsettled_erasures(&[id], now).await?,
        }
        Ok(erasure)
    }

    /// Erases every source the person authored, as [`TenantRuntime::erase_source`] does for
    /// one: one `Settle` per erasure commit, and a retry settles what an earlier call erased
    /// but could not queue.
    pub async fn erase_person(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<PersonErasure, RuntimeError> {
        let before = self.head().await?;
        let erasure = self.graph.erase_person(ctx, person, now).await;
        // Some sources may be gone even if a later one failed: index and settle what happened.
        self.index_since(&before).await;
        let erasure = erasure?;
        // `sources_erased` and `commits` are parallel: one commit per source erased by the call.
        for commit in &erasure.commits {
            self.enqueue_settle(commit).await?;
        }
        let marked: Vec<(SourceId, CommitId)> = erasure
            .sources_erased
            .iter()
            .copied()
            .zip(erasure.commits.iter().cloned())
            .collect();
        self.mark_erasure_settled(&marked, now).await?;
        self.settle_unsettled_erasures(&erasure.already_erased_sources, now)
            .await?;
        Ok(erasure)
    }

    async fn enqueue_settle(&self, commit: &CommitId) -> Result<(), RuntimeError> {
        self.queue
            .enqueue(Job::Settle {
                tenant: self.tenant.id,
                commit: commit.clone(),
            })
            .await?;
        Ok(())
    }

    /// Node type of the marker saying that the `Settle` for a source's erasure was queued.
    const ERASURE_MARKER_TYPE: &'static str = "ErasureSettleMarker";

    fn erasure_marker_id(source: SourceId) -> NodeId {
        NodeId::from_uuid(uuid::Uuid::new_v5(
            &source.as_uuid(),
            b"ko-worker/erasure-settle-marker",
        ))
    }

    /// Records that the settle of each erasure commit was queued. One commit; the marker
    /// nodes are internal and carry only ids.
    async fn mark_erasure_settled(
        &self,
        erasures: &[(SourceId, CommitId)],
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        if erasures.is_empty() {
            return Ok(());
        }
        let sys = self.system_ctx();
        let mut tx = self.graph.tx(&sys, &BranchName::main()).await?;
        for (source, commit) in erasures {
            let mut props = ko_kernel::Props::new();
            props.insert(
                "sources".to_owned(),
                serde_json::json!([source.to_string()]),
            );
            props.insert(
                "commits".to_owned(),
                serde_json::json!([commit.to_string()]),
            );
            tx.put_node(Node {
                id: Self::erasure_marker_id(*source),
                ty: TypeName::new(Self::ERASURE_MARKER_TYPE),
                props,
                labels: LabelSet::from_labels([Label::new("internal")?]),
                scopes: BTreeSet::new(),
            })?;
        }
        tx.commit_at(
            Cause::System {
                job: "erasure_marker".to_owned(),
            },
            "mark erasures settled",
            Vec::new(),
            now,
        )
        .await?;
        Ok(())
    }

    /// For sources found already erased: queues `Settle` for the erasure commit of each one
    /// whose settle was never queued (no marker), then marks it. A source that was shredded
    /// without an erasure commit of its own (a connector deletion) has nothing to settle here.
    async fn settle_unsettled_erasures(
        &self,
        sources: &[SourceId],
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        let mut marked = Vec::new();
        for source in sources {
            if store
                .get_node(&sys, &Ref::main(), Self::erasure_marker_id(*source))
                .await?
                .is_some()
            {
                continue;
            }
            let Some(commit) = self.graph.erasure_commit(&sys, *source).await? else {
                continue;
            };
            self.enqueue_settle(&commit).await?;
            marked.push((*source, commit));
        }
        self.mark_erasure_settled(&marked, now).await
    }

    /// Records that `sources` went through ingest, so crash repair leaves them alone even
    /// when they produced no claims. One commit; the marker nodes are internal, never indexed.
    pub(crate) async fn mark_ingested(
        &self,
        sources: &[SourceId],
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        let sys = self.system_ctx();
        // The marker commit depends on nothing that was read, so a lost head race is simply
        // written again on the new head. A marker lost here makes the same sources be
        // ingested again (an interview derives what it still owes from the markers).
        let mut tries = 0;
        loop {
            let mut tx = self.graph.tx(&sys, &BranchName::main()).await?;
            for source in sources {
                let mut props = ko_kernel::Props::new();
                props.insert(
                    "sources".to_owned(),
                    serde_json::json!([source.to_string()]),
                );
                tx.put_node(Node {
                    id: marker_id(*source),
                    ty: TypeName::new(MARKER_TYPE),
                    props,
                    labels: LabelSet::from_labels([Label::new("internal")?]),
                    scopes: BTreeSet::new(),
                })?;
            }
            if tx.is_empty() {
                return Ok(());
            }
            let committed = tx
                .commit_at(
                    Cause::System {
                        job: "ingest_marker".to_owned(),
                    },
                    "mark sources ingested",
                    Vec::new(),
                    now,
                )
                .await;
            match committed {
                Ok(_) => return Ok(()),
                Err(ko_graph::GraphError::Store(ko_store::StoreError::HeadMoved { .. }))
                    if tries < MARK_TRIES =>
                {
                    tries += 1;
                    tokio::task::yield_now().await;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Crash repair: queues `Ingest` for sources that were committed but never ingested, that
    /// is sources that are not erased, have no claim derived from them, carry no ingest marker
    /// and are not already in an unfinished ingest job. Idempotent: a source it queued is not
    /// queued again by this process, and ingest writes the marker. Returns how many sources
    /// were queued.
    pub async fn repair(&self) -> Result<usize, RuntimeError> {
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        let at = Ref::main();
        let mut waiting: BTreeSet<SourceId> = BTreeSet::new();
        for queued in self.queue.unfinished().await {
            match queued.job {
                Job::Ingest {
                    tenant, sources, ..
                } if tenant == self.tenant.id => waiting.extend(sources),
                // A file whose sources are being queued a few at a time (spec 0216): the rest
                // are on their way.
                Job::IngestFile { tenant, item, from } if tenant == self.tenant.id => {
                    if let Some(files) = &self.files
                        && let Ok(item) = files.get(&sys, item).await
                    {
                        waiting.extend(item.sources.into_iter().skip(from));
                    }
                }
                _ => {}
            }
        }
        // Text of files that are not the company's yet (personal, thread) waits for sharing.
        let held = match &self.files {
            Some(files) => files.held_sources(&sys).await?,
            None => BTreeSet::new(),
        };
        let mut todo: Vec<SourceId> = Vec::new();
        for node in store
            .nodes_by_type(&sys, &at, &TypeName::new(Source::TYPE))
            .await?
        {
            let source = Record::<Source>::from_node(&node)?.value;
            if matches!(source.content, SourceContent::Shredded { .. })
                || held.contains(&source.id)
                || waiting.contains(&source.id)
                || self
                    .repaired
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&source.id)
            {
                continue;
            }
            if store
                .get_node(&sys, &at, marker_id(source.id))
                .await?
                .is_some()
            {
                continue;
            }
            let mut has_claim = false;
            for edge in store
                .edges_to(&sys, &at, source.id.into(), Some(DERIVED_FROM))
                .await?
            {
                if let Some(from) = store.get_node(&sys, &at, edge.from).await?
                    && from.ty.as_str() == ko_kernel::Claim::TYPE
                {
                    has_claim = true;
                    break;
                }
            }
            if !has_claim {
                todo.push(source.id);
            }
        }
        for batch in todo.chunks(REPAIR_BATCH) {
            self.queue
                .enqueue(Job::Ingest {
                    tenant: self.tenant.id,
                    sources: batch.to_vec(),
                    cause: Cause::System {
                        job: "repair".to_owned(),
                    },
                })
                .await?;
            self.repaired
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(batch.iter().copied());
        }
        if !todo.is_empty() {
            tracing::info!(tenant = %self.tenant.id, sources = todo.len(), "queued ingest for uningested sources");
        }
        Ok(todo.len())
    }

    /// Files still `Pending` [`STUCK_FILE_AFTER`] after their upload with no job to read them
    /// (none waiting or leased in the queue, none being read in this process): a job lost with a
    /// process, or given up on. Each is queued again, at most [`ko_files::MAX_REQUEUES`] times;
    /// after that it is marked failed with [`STUCK_FILE_REASON`], so the Vault stops saying
    /// "Reading…" (spec 0216). A queue that cannot list its jobs while it has jobs waiting is
    /// not trusted to say none is on its way: nothing is swept then.
    pub async fn sweep_stuck_files(&self, now: DateTime<Utc>) -> Result<SweptFiles, RuntimeError> {
        let mut swept = SweptFiles::default();
        let Some(files) = &self.files else {
            return Ok(swept);
        };
        let sys = self.system_ctx();
        let since = chrono::Duration::from_std(STUCK_FILE_AFTER)
            .unwrap_or_else(|_| chrono::Duration::minutes(10));
        let stuck = files.stuck_items(&sys, now - since).await?;
        if stuck.is_empty() {
            return Ok(swept);
        }
        let listed = self.queue.unfinished().await;
        if listed.is_empty() && self.queue.pending().await > 0 {
            return Ok(swept);
        }
        let mut has_job: BTreeSet<ko_files::ItemId> = listed
            .into_iter()
            .filter_map(|q| match q.job {
                Job::ExtractFile { tenant, item } if tenant == self.tenant.id => Some(item),
                _ => None,
            })
            .collect();
        has_job.extend(
            self.files_reading
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|(t, _)| *t == self.tenant.id)
                .map(|(_, item)| *item),
        );
        for s in stuck {
            if has_job.contains(&s.item) {
                continue;
            }
            if s.requeued < ko_files::MAX_REQUEUES {
                files.note_requeued(&sys, s.item).await?;
                self.queue
                    .enqueue(Job::ExtractFile {
                        tenant: self.tenant.id,
                        item: s.item,
                    })
                    .await?;
                swept.requeued += 1;
            } else if files.give_up(&sys, s.item, STUCK_FILE_REASON).await? {
                swept.failed += 1;
            }
        }
        if swept != SweptFiles::default() {
            tracing::warn!(
                tenant = %self.tenant.id,
                requeued = swept.requeued,
                failed = swept.failed,
                "files whose reading had stopped were queued again or given up on"
            );
        }
        Ok(swept)
    }

    /// Completes the session and queues ingest of its replies. Meters `InterviewTurns`.
    pub async fn complete_interview(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<Completed, RuntimeError> {
        let completed = self.sessions.complete(ctx, interview, now).await?;
        let sources = self
            .interview_sources(ctx, interview, &completed.sources)
            .await?;
        if !sources.is_empty() {
            self.queue
                .enqueue(Job::Ingest {
                    tenant: self.tenant.id,
                    sources,
                    cause: Cause::Interview(interview),
                })
                .await?;
            record(
                &*self.meter,
                self.tenant.id,
                Metric::InterviewTurns,
                completed.sources.len() as u64,
                now,
            )
            .await;
        }
        Ok(completed)
    }

    /// The sources an interview's ingest covers: its replies, then the files the interviewee
    /// attached. Files uploaded straight into the interview are ingested when extracted
    /// (`Job::ExtractFile`), and a source that already went through ingest is left out.
    async fn interview_sources(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        replies: &[SourceId],
    ) -> Result<Vec<SourceId>, RuntimeError> {
        let mut sources = replies.to_vec();
        if let Some(files) = &self.files {
            for item in files
                .attachments(ctx, Target::Interview(interview))
                .await?
                .items
            {
                // A shared entry is evidence a person can point at, never text to ingest (0235).
                if matches!(item.placement, Placement::Interview(_)) || item.entry.is_some() {
                    continue;
                }
                for source in item.sources {
                    if !sources.contains(&source) && !self.is_marked(source).await? {
                        sources.push(source);
                    }
                }
            }
        }
        Ok(sources)
    }

    pub(crate) fn meter(&self) -> &Arc<dyn Meter> {
        &self.meter
    }

    async fn is_marked(&self, source: SourceId) -> Result<bool, RuntimeError> {
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        Ok(store
            .get_node(&sys, &Ref::main(), marker_id(source))
            .await?
            .is_some())
    }

    // ---- uploaded files ----------------------------------------------------------------

    /// The upload vault (`NoVault` when the runtime has none).
    pub fn files(&self) -> Result<&Files, RuntimeError> {
        self.files.as_ref().ok_or(RuntimeError::NoVault)
    }

    /// Stores an upload (`Files::upload`), meters the bytes stored and queues
    /// `Job::ExtractFile` (also for a duplicate that was never extracted).
    pub async fn upload_file(
        &self,
        ctx: &TenantCtx,
        upload: Upload,
    ) -> Result<Uploaded, RuntimeError> {
        let now = upload.now;
        let uploaded = self.files()?.upload(ctx, upload).await?;
        if !uploaded.duplicate {
            record(
                &*self.meter,
                self.tenant.id,
                Metric::StorageBytes,
                uploaded.item.size,
                now,
            )
            .await;
        }
        if !uploaded.duplicate || uploaded.item.extraction == ko_files::Extraction::Pending {
            self.queue
                .enqueue(Job::ExtractFile {
                    tenant: self.tenant.id,
                    item: uploaded.item.id,
                })
                .await?;
        }
        Ok(uploaded)
    }

    /// Widens who sees a file (`Files::share`), then settles beliefs and packs for the
    /// commit, and queues ingest of its text when it just became the company's or a team's.
    pub async fn share_file(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
        to: Placement,
    ) -> Result<Changed, RuntimeError> {
        let files = self.files()?;
        let was = files.get(ctx, item).await?;
        let before = self.head().await?;
        let changed = files.share(ctx, item, to).await?;
        self.index_since(&before).await;
        if let Some(commit) = &changed.commit {
            self.enqueue_settle(commit).await?;
        }
        if !was.is_ingested() && changed.item.is_ingested() && !changed.item.sources.is_empty() {
            self.queue
                .enqueue(Job::Ingest {
                    tenant: self.tenant.id,
                    sources: changed.item.sources.clone(),
                    cause: Cause::Human,
                })
                .await?;
        }
        Ok(changed)
    }

    /// Replaces a file's labels (`Files::relabel`) and settles beliefs and packs.
    pub async fn relabel_file(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
        labels: LabelSet,
    ) -> Result<Changed, RuntimeError> {
        let before = self.head().await?;
        let changed = self.files()?.relabel(ctx, item, labels).await?;
        self.index_since(&before).await;
        if let Some(commit) = &changed.commit {
            self.enqueue_settle(commit).await?;
        }
        Ok(changed)
    }

    /// Erases a file (`Files::erase`): bytes, text and the claims drawn only from it. Queues
    /// `Settle` for each commit, and drops the retracted claims from the index.
    pub async fn erase_file(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
        now: DateTime<Utc>,
    ) -> Result<Erased, RuntimeError> {
        let before = self.head().await?;
        let erased = self.files()?.erase(ctx, item, now).await;
        self.index_since(&before).await;
        let erased = erased?;
        for commit in &erased.commits {
            self.enqueue_settle(commit).await?;
        }
        Ok(erased)
    }

    /// Asks in a thread with the files attached to it. `attach` names files to attach first
    /// (the asker must be able to read them); the files read are those attached to the
    /// thread that the asker may read, nothing else. The text is quoted material for the
    /// answer, never evidence in the graph. A file the asker may not read is not read, and
    /// the rest of the thread's readers are unaffected. The new files are also attached to
    /// the stored turn. `stop` stops it until the turn begins to be stored (spec 0229); a
    /// stopped ask is neither metered nor remembered.
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_ask_with_files(
        &self,
        ctx: &TenantCtx,
        thread: ThreadId,
        message: &str,
        attach: &[ItemId],
        sink: &dyn StepSink,
        stop: &Stop,
        now: DateTime<Utc>,
    ) -> Result<Asked, RuntimeError> {
        let files = self.files()?;
        let target = Target::Thread(ko_files::ThreadId::from(NodeId::from(thread)));
        for item in attach {
            files.attach(ctx, *item, target).await?;
        }
        let mut texts = Vec::new();
        for item in files.attachments(ctx, target).await?.items {
            if let Some(text) = files.text(ctx, item.id).await? {
                texts.push(ko_answer::AttachedText {
                    name: item.title.clone(),
                    text,
                });
            }
        }
        let mut engine = AnswerEngine::new(
            self.graph.clone(),
            self.models.clone(),
            AnswerConfig::default(),
        )
        .with_attachments(texts);
        if let Some(index) = &self.search_index {
            engine = engine.with_index(index.clone());
        }
        let chat = ChatEngine::new(
            self.graph.clone(),
            self.models.clone(),
            engine,
            ChatConfig::default(),
        );
        let asked = chat
            .ask_stoppable(ctx, thread, message, sink, stop, now)
            .await?;
        for item in attach {
            let turn = ko_files::TurnId::from(NodeId::from(asked.turn.id));
            if let Err(e) = files.attach(ctx, *item, Target::Turn(turn)).await {
                tracing::warn!(error = %e, "could not attach the file to the turn");
            }
        }
        record(&*self.meter, self.tenant.id, Metric::Questions, 1, now).await;
        self.queue
            .enqueue(Job::Remember {
                tenant: self.tenant.id,
                turn: asked.turn.id,
            })
            .await?;
        Ok(asked)
    }

    /// Resolves, learns reliability from the outcome, and queues a settle of beliefs and packs.
    pub async fn resolve_conflict(
        &self,
        ctx: &TenantCtx,
        conflict: ConflictId,
        winner: Option<ClaimId>,
        note: &str,
        now: DateTime<Utc>,
    ) -> Result<Commit, RuntimeError> {
        let main = BranchName::main();
        let before = self.head().await?;
        let commit = self
            .conflicts
            .resolve(ctx, &main, conflict, winner, note, now)
            .await?;
        self.beliefs
            .learn_from_resolution(&self.system_ctx(), &main, conflict, now)
            .await?;
        self.index_since(&before).await;
        self.queue
            .enqueue(Job::Settle {
                tenant: self.tenant.id,
                commit: commit.id.clone(),
            })
            .await?;
        self.enqueue_triggered(&commit).await?;
        Ok(commit)
    }

    /// Queues `RunSkill` for every graph-event skill that `commit` triggers. Commits caused
    /// by skills trigger nothing.
    pub(crate) async fn enqueue_triggered(&self, commit: &Commit) -> Result<usize, RuntimeError> {
        let matches = self.skills.triggered_by(&self.system_ctx(), commit).await?;
        let mut n = 0;
        for (skill, event, people) in matches {
            for audience in people {
                self.queue
                    .enqueue(Job::RunSkill {
                        tenant: self.tenant.id,
                        skill,
                        audience,
                        trigger: TriggerEvent::GraphEvent {
                            event: event.clone(),
                            commit: commit.id.clone(),
                        },
                    })
                    .await?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Queues `Settle` for every erasure commit made on `main` after `before` (the erasures a
    /// connector sync made for items deleted at the source; a settle done twice is harmless),
    /// and brings the index up to date with them. The purge follows the settle.
    async fn settle_erasures_since(&self, before: &CommitId) -> Result<(), RuntimeError> {
        let sys = self.system_ctx();
        let mut settle = Vec::new();
        for commit in self.commits_since(before).await? {
            if self.graph.is_erasure_commit(&sys, &commit).await? {
                settle.push(commit.id);
            }
        }
        if settle.is_empty() {
            return Ok(());
        }
        self.index_since(before).await;
        for commit in &settle {
            self.enqueue_settle(commit).await?;
        }
        Ok(())
    }

    /// Queues ingest of the sources of the connector commits made on `main` after `before`.
    /// Best effort: a failure to read the log leaves them for a later full re-ingest.
    async fn enqueue_committed(&self, name: &str, before: &CommitId) -> Result<(), RuntimeError> {
        let sys = self.system_ctx();
        let Ok(store) = self.graph.system_store(&sys) else {
            return Ok(());
        };
        let Ok(log) = store.log(&sys, &Ref::main(), 1000).await else {
            return Ok(());
        };
        let mut sources = Vec::new();
        for commit in log {
            if &commit.id == before {
                break;
            }
            if matches!(&commit.meta.cause, Cause::Connector { name: n } if n == name) {
                sources.extend(commit.meta.derived_from.iter().copied());
            }
        }
        if !sources.is_empty() {
            self.queue
                .enqueue(Job::Ingest {
                    tenant: self.tenant.id,
                    sources,
                    cause: Cause::Connector {
                        name: name.to_owned(),
                    },
                })
                .await?;
        }
        Ok(())
    }

    /// Runs one sync for the named connector into the tenant scope and queues ingest of the
    /// new sources (`Cause::Connector`). The ingest job meters `SourcesIngested`.
    pub async fn sync_connector(
        &self,
        name: &str,
        now: DateTime<Utc>,
    ) -> Result<SyncReport, RuntimeError> {
        let connector = self
            .connectors
            .iter()
            .find(|c| c.name() == name)
            .ok_or_else(|| RuntimeError::UnknownConnector(name.to_owned()))?;
        let sys = self.system_ctx();
        let view = self.graph.view(&sys, &Ref::main()).await?;
        let scope = view.scope_for(&ScopeKind::Tenant).ok_or_else(|| {
            RuntimeError::Graph(ko_graph::GraphError::Store(ko_store::StoreError::Backend(
                "tenant scope is missing".to_owned(),
            )))
        })?;
        let store = self.graph.system_store(&sys)?;
        let before = store.resolve(&sys, &Ref::main()).await?;
        let report = match self
            .sync
            .sync(&sys, &**connector, &SyncConfig::new(scope), now)
            .await
        {
            Ok(report) => report,
            Err(e) => {
                // Pages committed before the failure stay, and a retry resumes after them, so
                // their sources would never be reported again: queue them for ingest now.
                if let Err(queue_error) = self.enqueue_committed(connector.name(), &before).await {
                    tracing::warn!(error = %queue_error, "could not queue ingest after a failed sync");
                }
                if let Err(queue_error) = self.settle_erasures_since(&before).await {
                    tracing::warn!(error = %queue_error, "could not queue settle after a failed sync");
                }
                return Err(e.into());
            }
        };
        self.settle_erasures_since(&before).await?;
        if !report.new_sources.is_empty() {
            self.queue
                .enqueue(Job::Ingest {
                    tenant: self.tenant.id,
                    sources: report.new_sources.clone(),
                    cause: Cause::Connector {
                        name: connector.name().to_owned(),
                    },
                })
                .await?;
        }
        Ok(report)
    }

    /// Answers and meters `Questions`.
    pub async fn ask(
        &self,
        ctx: &TenantCtx,
        question: &str,
        sink: &dyn StepSink,
        now: DateTime<Utc>,
    ) -> Result<Outcome, RuntimeError> {
        let outcome = self.answers.ask(ctx, question, sink, now).await?;
        record(&*self.meter, self.tenant.id, Metric::Questions, 1, now).await;
        Ok(outcome)
    }

    /// Asks in a thread, meters `Questions` and queues `Remember` for the stored turn. `stop`
    /// stops it until the turn begins to be stored (spec 0229): `ChatError::Stopped`, nothing
    /// stored, metered or queued.
    pub async fn chat_ask(
        &self,
        ctx: &TenantCtx,
        thread: ThreadId,
        message: &str,
        sink: &dyn StepSink,
        stop: &Stop,
        now: DateTime<Utc>,
    ) -> Result<Asked, RuntimeError> {
        let asked = self
            .chat
            .ask_stoppable(ctx, thread, message, sink, stop, now)
            .await?;
        record(&*self.meter, self.tenant.id, Metric::Questions, 1, now).await;
        self.queue
            .enqueue(Job::Remember {
                tenant: self.tenant.id,
                turn: asked.turn.id,
            })
            .await?;
        Ok(asked)
    }

    /// One-click save of a capture offer; queues ingest of the new source (`Cause::Human`).
    pub async fn save_capture(
        &self,
        ctx: &TenantCtx,
        proposal: ProposalId,
        confidential: bool,
        now: DateTime<Utc>,
    ) -> Result<Saved, RuntimeError> {
        let saved = retry_direct_write(|| async {
            Ok(self
                .chat
                .save_capture(ctx, proposal, confidential, now)
                .await?)
        })
        .await?;
        self.queue
            .enqueue(Job::Ingest {
                tenant: self.tenant.id,
                sources: vec![saved.source],
                cause: Cause::Human,
            })
            .await?;
        Ok(saved)
    }

    /// "This is wrong": stores the correction and queues conflict detection for its claim.
    pub async fn correct(
        &self,
        ctx: &TenantCtx,
        turn: TurnId,
        claim: ClaimId,
        correction: &str,
        confidential: bool,
        now: DateTime<Utc>,
    ) -> Result<Saved, RuntimeError> {
        let before = self.head().await?;
        let saved = retry_direct_write(|| async {
            Ok(self
                .chat
                .correct(ctx, turn, claim, correction, confidential, now)
                .await?)
        })
        .await?;
        self.index_since(&before).await;
        if let Some(new_claim) = saved.claim {
            self.queue
                .enqueue(Job::Detect {
                    tenant: self.tenant.id,
                    claims: vec![new_claim],
                })
                .await?;
        }
        Ok(saved)
    }

    /// Runs the goals-interview-to-ontology proposal (admin only: `Action::ManageOntology`).
    pub async fn propose_ontology(
        &self,
        ctx: &TenantCtx,
        transcript: &str,
        slug: &str,
        now: DateTime<Utc>,
    ) -> Result<Proposal, RuntimeError> {
        let principal = self.graph.principal(ctx, &Ref::main()).await?;
        self.graph.authorizer().authorize(
            &principal,
            Action::ManageOntology,
            &Resource::of_type("OntologyType"),
            (),
        )?;
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        let goals: Vec<Goal> = records_of::<Goal>(&*store, &sys, &Ref::main())
            .await?
            .into_iter()
            .map(|r| r.value)
            .collect();
        Ok(ko_ontology::propose(
            &*store,
            &*self.models.chat,
            ctx,
            &goals,
            transcript,
            slug,
            now,
        )
        .await?)
    }
}
