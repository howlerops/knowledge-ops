//! A tenant's engines over one shared graph.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_answer::{AnswerConfig, AnswerEngine, Outcome, StepSink};
use ko_belief::{BeliefConfig, BeliefEngine};
use ko_chat::{Asked, ChatConfig, ChatEngine, ProposalId, Saved, ThreadId, TurnId};
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_connectors::{Connector, SyncConfig, SyncEngine, SyncReport};
use ko_control::{Meter, MeteredChat, Metric, Tenant};
use ko_graph::Graph;
use ko_interview::{Agenda, AutonomyPolicy, Completed, Pipeline, Sessions};
use ko_kernel::{
    Actor, BranchName, Cause, ClaimId, CommitId, ConflictId, Goal, InterviewId, ScopeKind,
    TenantCtx,
};
use ko_models::{ModelSet, ResilientChat};
use ko_ontology::Proposal;
use ko_packs::{PackBuilder, PackConfig};
use ko_policy::{Action, Resource};
use ko_skills::{ActionRegistry, SkillEngine, SkillSettings, TriggerEvent};
use ko_store::{Commit, Ref, records_of};

use crate::error::RuntimeError;
use crate::queue::{Job, JobQueue};
use crate::runtime::{ChatRetry, record};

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
}

/// Host-configured pieces of a tenant's runtime.
pub(crate) struct Extras {
    pub connectors: Vec<Arc<dyn Connector>>,
    pub actions: ActionRegistry,
    pub settings: SkillSettings,
    pub retry: ChatRetry,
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
        Self {
            agenda: Agenda::new(graph.clone()),
            sessions: Sessions::new(graph.clone(), chat.clone(), AutonomyPolicy::default()),
            conflicts: ConflictEngine::new(graph.clone(), chat.clone(), DetectConfig::default()),
            beliefs: BeliefEngine::new(graph.clone(), BeliefConfig::default()),
            packs: PackBuilder::new(graph.clone(), chat.clone(), PackConfig::default()),
            pipeline: Pipeline::new(graph.clone(), chat),
            answers: AnswerEngine::new(graph.clone(), models.clone(), AnswerConfig::default()),
            sync: SyncEngine::new(graph.clone()),
            skills: SkillEngine::new(
                graph.clone(),
                models.clone(),
                AnswerEngine::new(graph.clone(), models.clone(), AnswerConfig::default()),
                extras.actions,
                extras.settings,
            ),
            chat: ChatEngine::new(
                graph.clone(),
                models.clone(),
                AnswerEngine::new(graph.clone(), models.clone(), AnswerConfig::default()),
                ChatConfig::default(),
            ),
            connectors: extras.connectors,
            tenant,
            graph,
            models,
            meter,
            queue,
        }
    }

    pub fn ctx(&self, actor: Actor) -> TenantCtx {
        TenantCtx::new(self.tenant.id, self.tenant.region.clone(), actor)
    }

    pub fn system_ctx(&self) -> TenantCtx {
        self.ctx(Actor::System)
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
                .await;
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
        let commit = self
            .conflicts
            .resolve(ctx, &main, conflict, winner, note, now)
            .await?;
        self.beliefs
            .learn_from_resolution(&self.system_ctx(), &main, conflict, now)
            .await?;
        self.queue
            .enqueue(Job::Settle {
                tenant: self.tenant.id,
                commit: commit.id.clone(),
            })
            .await;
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
                    .await;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Queues ingest of the sources of the connector commits made on `main` after `before`.
    /// Best effort: a failure to read the log leaves them for a later full re-ingest.
    async fn enqueue_committed(&self, name: &str, before: &CommitId) {
        let sys = self.system_ctx();
        let Ok(store) = self.graph.system_store(&sys) else {
            return;
        };
        let Ok(log) = store.log(&sys, &Ref::main(), 1000).await else {
            return;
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
                .await;
        }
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
                self.enqueue_committed(connector.name(), &before).await;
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
                .await;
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
            .await;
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
            .await;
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
        let saved = self
            .chat
            .correct(ctx, turn, claim, correction, confidential, now)
            .await?;
        if let Some(new_claim) = saved.claim {
            self.queue
                .enqueue(Job::Detect {
                    tenant: self.tenant.id,
                    claims: vec![new_claim],
                })
                .await;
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
