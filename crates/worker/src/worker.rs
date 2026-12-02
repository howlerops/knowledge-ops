//! The job runner.

use chrono::{DateTime, Utc};
use ko_control::Metric;
use ko_kernel::{Cause, TenantCtx};
use ko_skills::{SkillError, TriggerEvent};
use ko_store::{Commit, Ref};

use crate::error::RuntimeError;
use crate::queue::{Job, QueuedJob};
use crate::runtime::{Runtime, SyncSummary, record};
use crate::tenant::TenantRuntime;

/// How many recent commits are inspected for graph events after a job.
const EVENT_SCAN: usize = 500;

/// Runs queued jobs against the runtime.
pub struct Worker {
    runtime: Runtime,
}

impl Worker {
    pub fn new(runtime: Runtime) -> Self {
        Self { runtime }
    }

    /// Runs one job if any is queued. Returns whether a job was taken.
    pub async fn run_once(&self, now: DateTime<Utc>) -> bool {
        let queue = self.runtime.queue().clone();
        let Some(QueuedJob { id, job, attempts }) = queue.next().await else {
            return false;
        };
        match self.handle(job, now).await {
            Ok(()) => queue.done(id).await,
            Err(e) => {
                tracing::warn!(job = id, attempts, error = %e, "job failed");
                queue.failed(id, e.to_string()).await;
            }
        }
        true
    }

    /// Runs until the queue is empty (jobs may enqueue more). Returns jobs processed.
    pub async fn run_until_idle(&self, now: DateTime<Utc>) -> usize {
        let mut n = 0;
        while self.run_once(now).await {
            n += 1;
        }
        n
    }

    async fn handle(&self, job: Job, now: DateTime<Utc>) -> Result<(), RuntimeError> {
        let rt = self.runtime.tenant(job.tenant()).await?;
        let sys = rt.system_ctx();
        match job {
            Job::Ingest {
                tenant,
                sources,
                cause,
            } => {
                let before = head(&rt, &sys).await?;
                rt.pipeline.ingest(&sys, &sources, cause, now).await?;
                record(
                    &**self.runtime.meter(),
                    tenant,
                    Metric::SourcesIngested,
                    sources.len() as u64,
                    now,
                )
                .await;
                trigger_since(&rt, &sys, &before).await?;
            }
            Job::Settle { commit, .. } => {
                let store = rt.graph.system_store(&sys)?;
                let commit = store.get_commit(&sys, &commit).await?;
                let before = head(&rt, &sys).await?;
                rt.pipeline.settle(&sys, &commit, now).await?;
                trigger_since(&rt, &sys, &before).await?;
            }
            Job::FindGaps { .. } => {
                rt.agenda.find_gaps(&sys, now).await?;
            }
            Job::Sync { tenant, connector } => {
                let mut summary = SyncSummary {
                    at: now,
                    new_sources: 0,
                    documents_created: 0,
                    documents_updated: 0,
                    unchanged: 0,
                    shredded: 0,
                    done: false,
                    failed: true,
                };
                let report = match rt.sync_connector(&connector, now).await {
                    Ok(report) => report,
                    Err(e) => {
                        self.runtime.record_sync(tenant, &connector, summary);
                        return Err(e);
                    }
                };
                summary = SyncSummary {
                    at: now,
                    new_sources: report.new_sources.len(),
                    documents_created: report.documents_created,
                    documents_updated: report.documents_updated,
                    unchanged: report.unchanged,
                    shredded: report.shredded,
                    done: report.done,
                    failed: false,
                };
                self.runtime.record_sync(tenant, &connector, summary);
                if !report.done {
                    self.runtime
                        .queue()
                        .enqueue(Job::Sync { tenant, connector })
                        .await;
                }
            }
            Job::RunSkill {
                skill,
                audience,
                trigger,
                ..
            } => match rt.skills.run(&sys, skill, audience, trigger, now).await {
                Ok(_) => {}
                Err(e @ (SkillError::NotInAudience(_) | SkillError::Disabled(_))) => {
                    tracing::info!(%skill, error = %e, "skill run skipped");
                }
                Err(e) => return Err(e.into()),
            },
            Job::Tick { tenant } => {
                let queue = self.runtime.queue();
                for (skill, people) in rt.skills.due(&sys, now).await? {
                    for audience in people {
                        queue
                            .enqueue(Job::RunSkill {
                                tenant,
                                skill,
                                audience,
                                trigger: TriggerEvent::Schedule { fired_at: now },
                            })
                            .await;
                    }
                }
                for connector in &rt.connectors {
                    queue
                        .enqueue(Job::Sync {
                            tenant,
                            connector: connector.name().to_owned(),
                        })
                        .await;
                }
            }
        }
        Ok(())
    }
}

async fn head(rt: &TenantRuntime, sys: &TenantCtx) -> Result<ko_kernel::CommitId, RuntimeError> {
    let store = rt.graph.system_store(sys)?;
    Ok(store.resolve(sys, &Ref::main()).await?)
}

/// Queues graph-event skills for every commit on `main` made after `before`, oldest first.
async fn trigger_since(
    rt: &TenantRuntime,
    sys: &TenantCtx,
    before: &ko_kernel::CommitId,
) -> Result<(), RuntimeError> {
    let store = rt.graph.system_store(sys)?;
    let mut fresh: Vec<Commit> = Vec::new();
    for commit in store.log(sys, &Ref::main(), EVENT_SCAN).await? {
        if &commit.id == before {
            break;
        }
        fresh.push(commit);
    }
    for commit in fresh.iter().rev() {
        if !matches!(commit.meta.cause, Cause::Skill(_)) {
            rt.enqueue_triggered(commit).await?;
        }
    }
    Ok(())
}
