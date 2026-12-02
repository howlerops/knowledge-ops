//! The job runner.

use chrono::{DateTime, Utc};
use ko_control::Metric;

use crate::error::RuntimeError;
use crate::queue::{Job, QueuedJob};
use crate::runtime::{Runtime, record};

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
                rt.pipeline.ingest(&sys, &sources, cause, now).await?;
                record(
                    &**self.runtime.meter(),
                    tenant,
                    Metric::SourcesIngested,
                    sources.len() as u64,
                    now,
                )
                .await;
            }
            Job::Settle { commit, .. } => {
                let store = rt.graph.system_store(&sys)?;
                let commit = store.get_commit(&sys, &commit).await?;
                rt.pipeline.settle(&sys, &commit, now).await?;
            }
            Job::FindGaps { .. } => {
                rt.agenda.find_gaps(&sys, now).await?;
            }
        }
        Ok(())
    }
}
