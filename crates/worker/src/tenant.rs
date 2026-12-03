//! A tenant's engines over one shared graph.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use ko_answer::{AnswerConfig, AnswerEngine, Outcome, StepSink};
use ko_belief::{BeliefConfig, BeliefEngine};
use ko_chat::{Asked, ChatConfig, ChatEngine, ProposalId, Saved, ThreadId, TurnId};
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_connectors::{Connector, SyncConfig, SyncEngine, SyncReport};
use ko_control::{Meter, MeteredChat, Metric, Tenant};
use ko_graph::{Erasure, Graph, PersonErasure};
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

use crate::error::RuntimeError;
use crate::queue::{Job, JobQueue};
use crate::runtime::{ChatRetry, IndexParts, record};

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
    meter: Arc<dyn Meter>,
    queue: Arc<dyn JobQueue>,
    indexer: Option<Indexer>,
    repaired: Arc<Mutex<BTreeSet<SourceId>>>,
}

/// Node type of the marker that says a source has been through ingest.
const MARKER_TYPE: &str = "IngestMarker";
/// Sources per `Ingest` job queued by repair.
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
    pub index: Option<IndexParts>,
    pub repaired: Arc<Mutex<BTreeSet<SourceId>>>,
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
        let mut resilient = ResilientChat::new(metered, extras.retry.policy);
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
        let mut indexer = None;
        let mut pipeline = Pipeline::new(graph.clone(), chat.clone());
        let mut conflicts =
            ConflictEngine::new(graph.clone(), chat.clone(), DetectConfig::default());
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
        Self {
            agenda: Agenda::new(graph.clone()),
            sessions: Sessions::new(graph.clone(), chat.clone(), AutonomyPolicy::default()),
            conflicts,
            beliefs: BeliefEngine::new(graph.clone(), BeliefConfig::default()),
            packs: PackBuilder::new(graph.clone(), chat.clone(), PackConfig::default()),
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
            tenant,
            graph,
            models,
            meter,
            queue,
            indexer,
            repaired: extras.repaired,
        }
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

    /// Re-embeds everything on `main` (`Job::Reindex`). Without an index there is nothing to
    /// do. Unlike the incremental update this reports failure so the job is retried.
    pub async fn reindex(&self) -> Result<usize, RuntimeError> {
        match &self.indexer {
            Some(indexer) => Ok(indexer.rebuild(&self.system_ctx()).await?),
            None => Ok(0),
        }
    }

    /// Erases a source (see `Graph::erase_source`), then queues `Settle` for the erasure's
    /// commit and drops the retracted claims from the index. The erasure's commit on `main`
    /// is the ledger entry: it names the actor and the source id, never text.
    pub async fn erase_source(
        &self,
        ctx: &TenantCtx,
        id: SourceId,
        now: DateTime<Utc>,
    ) -> Result<Erasure, RuntimeError> {
        let before = self.head().await?;
        let erasure = self.graph.erase_source(ctx, id, now).await?;
        self.index_since(&before).await;
        if let Some(commit) = &erasure.commit {
            self.enqueue_settle(commit).await?;
        }
        Ok(erasure)
    }

    /// Erases every source the person authored, as [`TenantRuntime::erase_source`] does for
    /// one: one `Settle` per erasure commit.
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
        for commit in &erasure.commits {
            self.enqueue_settle(commit).await?;
        }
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

    /// Records that `sources` went through ingest, so crash repair leaves them alone even
    /// when they produced no claims. One commit; the marker nodes are internal, never indexed.
    pub(crate) async fn mark_ingested(
        &self,
        sources: &[SourceId],
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        let sys = self.system_ctx();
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
        if !tx.is_empty() {
            tx.commit_at(
                Cause::System {
                    job: "ingest_marker".to_owned(),
                },
                "mark sources ingested",
                Vec::new(),
                now,
            )
            .await?;
        }
        Ok(())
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
            if let Job::Ingest {
                tenant, sources, ..
            } = queued.job
                && tenant == self.tenant.id
            {
                waiting.extend(sources);
            }
        }
        let mut todo: Vec<SourceId> = Vec::new();
        for node in store
            .nodes_by_type(&sys, &at, &TypeName::new(Source::TYPE))
            .await?
        {
            let source = Record::<Source>::from_node(&node)?.value;
            if matches!(source.content, SourceContent::Shredded { .. })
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

    /// Completes the session and queues ingest of its replies. Meters `InterviewTurns`.
    pub async fn complete_interview(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<Completed, RuntimeError> {
        let completed = self.sessions.complete(ctx, interview, now).await?;
        if !completed.sources.is_empty() {
            self.queue
                .enqueue(Job::Ingest {
                    tenant: self.tenant.id,
                    sources: completed.sources.clone(),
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
                return Err(e.into());
            }
        };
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

    /// Asks in a thread, meters `Questions` and queues `Remember` for the stored turn.
    pub async fn chat_ask(
        &self,
        ctx: &TenantCtx,
        thread: ThreadId,
        message: &str,
        sink: &dyn StepSink,
        now: DateTime<Utc>,
    ) -> Result<Asked, RuntimeError> {
        let asked = self.chat.ask(ctx, thread, message, sink, now).await?;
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
        let saved = self
            .chat
            .save_capture(ctx, proposal, confidential, now)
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
        let saved = self
            .chat
            .correct(ctx, turn, claim, correction, confidential, now)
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
