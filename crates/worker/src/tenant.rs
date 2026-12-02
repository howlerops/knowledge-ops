//! A tenant's engines over one shared graph.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_answer::{AnswerConfig, AnswerEngine, Outcome, StepSink};
use ko_belief::{BeliefConfig, BeliefEngine};
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_control::{Meter, MeteredChat, Metric, Tenant};
use ko_graph::Graph;
use ko_interview::{Agenda, AutonomyPolicy, Completed, Pipeline, Sessions};
use ko_kernel::{Actor, BranchName, Cause, ClaimId, ConflictId, Goal, InterviewId, TenantCtx};
use ko_models::ModelSet;
use ko_ontology::Proposal;
use ko_packs::{PackBuilder, PackConfig};
use ko_policy::{Action, Resource};
use ko_store::{Commit, Ref, records_of};

use crate::error::RuntimeError;
use crate::queue::{Job, JobQueue};
use crate::runtime::record;

/// A tenant's engines, built on demand; cheap to build.
pub struct TenantRuntime {
    pub tenant: Tenant,
    pub graph: Graph,
    /// `chat` is wrapped in `MeteredChat` for this tenant.
    pub models: ModelSet,
    pub agenda: Agenda,
    pub sessions: Sessions,
    pub conflicts: ConflictEngine,
    pub beliefs: BeliefEngine,
    pub packs: PackBuilder,
    pub pipeline: Pipeline,
    pub answers: AnswerEngine,
    meter: Arc<dyn Meter>,
    queue: Arc<dyn JobQueue>,
}

impl TenantRuntime {
    pub(crate) fn build(
        tenant: Tenant,
        graph: Graph,
        raw: ModelSet,
        meter: Arc<dyn Meter>,
        queue: Arc<dyn JobQueue>,
    ) -> Self {
        let mut models = raw;
        models.chat = Arc::new(MeteredChat::new(models.chat, meter.clone(), tenant.id));
        let chat = models.chat.clone();
        Self {
            agenda: Agenda::new(graph.clone()),
            sessions: Sessions::new(graph.clone(), chat.clone(), AutonomyPolicy::default()),
            conflicts: ConflictEngine::new(graph.clone(), chat.clone(), DetectConfig::default()),
            beliefs: BeliefEngine::new(graph.clone(), BeliefConfig::default()),
            packs: PackBuilder::new(graph.clone(), chat.clone(), PackConfig::default()),
            pipeline: Pipeline::new(graph.clone(), chat),
            answers: AnswerEngine::new(graph.clone(), models.clone(), AnswerConfig::default()),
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
        Ok(commit)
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
