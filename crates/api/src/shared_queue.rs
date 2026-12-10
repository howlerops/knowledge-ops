//! The Postgres job queue for several server processes (spec 0075).
//!
//! [`SharedJobQueue`] is [`PgJobQueue`] plus the two methods that make a second process safe:
//! `next_for` leases only the jobs of tenants the caller serves (the graph is in its memory or
//! data directory), so a job for a graph another process holds is never taken here, never
//! fails here and never has its attempt count raised here; `waiting_outside` lists what is
//! left for others. Everything else is the same queue.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_control_pg::{JsonJobQueue, QueuedValue};
use ko_kernel::TenantId;
use ko_worker::{Enqueued, Job, JobQueue, QueueError, QueuedJob};

use crate::config::PgJobQueue;

/// See the module documentation.
#[derive(Clone)]
pub struct SharedJobQueue {
    base: PgJobQueue,
    inner: Arc<dyn JsonJobQueue>,
}

impl SharedJobQueue {
    pub fn new(inner: Arc<dyn JsonJobQueue>) -> Self {
        Self {
            base: PgJobQueue::new(inner.clone()),
            inner,
        }
    }
}

impl std::fmt::Debug for SharedJobQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedJobQueue")
    }
}

fn decode(value: &QueuedValue) -> Option<QueuedJob> {
    let job: Job = serde_json::from_value(value.job.clone()).ok()?;
    Some(QueuedJob {
        id: value.id,
        job,
        attempts: value.attempts,
    })
}

#[async_trait]
impl JobQueue for SharedJobQueue {
    async fn enqueue(&self, job: Job) -> Result<u64, QueueError> {
        self.base.enqueue(job).await
    }

    async fn enqueue_once(&self, job: Job) -> Result<Enqueued, QueueError> {
        self.base.enqueue_once(job).await
    }

    async fn next_for_at(&self, tenants: &[TenantId], now: DateTime<Utc>) -> Option<QueuedJob> {
        self.base.next_for_at(tenants, now).await
    }

    async fn next_lane_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        self.base.next_lane_for_at(tenants, now).await
    }

    async fn next_refresh_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        self.base.next_refresh_for_at(tenants, now).await
    }

    async fn has_unfinished_due(&self, tenant: TenantId, now: DateTime<Utc>) -> bool {
        self.base.has_unfinished_due(tenant, now).await
    }

    async fn next(&self) -> Option<QueuedJob> {
        self.base.next().await
    }

    async fn next_for(&self, tenants: &[TenantId]) -> Option<QueuedJob> {
        loop {
            let leased = match self.inner.next_for(tenants).await {
                Ok(Some(v)) => v,
                Ok(None) => return None,
                Err(e) => {
                    tracing::error!(error = %e, "job queue lease failed");
                    return None;
                }
            };
            if let Some(job) = decode(&leased) {
                return Some(job);
            }
            // Written by another version: fail it so it dead-letters instead of blocking.
            tracing::error!(job = leased.id, "undecodable job payload");
            if let Err(e) = self
                .inner
                .failed(leased.id, "undecodable job".to_owned())
                .await
            {
                tracing::error!(error = %e, "job queue fail failed");
                return None;
            }
        }
    }

    async fn waiting_outside(&self, tenants: &[TenantId]) -> Vec<QueuedJob> {
        match self.inner.waiting_outside(tenants).await {
            Ok(rows) => rows.iter().filter_map(decode).collect(),
            Err(e) => {
                tracing::error!(error = %e, "job queue waiting list failed");
                Vec::new()
            }
        }
    }

    async fn done(&self, id: u64) {
        self.base.done(id).await;
    }

    async fn failed(&self, id: u64, error: String) {
        self.base.failed(id, error).await;
    }

    async fn dead(&self) -> Vec<(QueuedJob, String)> {
        self.base.dead().await
    }

    async fn pending(&self) -> usize {
        self.base.pending().await
    }

    async fn unfinished(&self) -> Vec<QueuedJob> {
        self.base.unfinished().await
    }

    async fn has_unfinished(&self, tenant: TenantId) -> bool {
        self.base.has_unfinished(tenant).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::atomic::{AtomicUsize, Ordering};

    use ko_control_pg::PgError;
    use serde_json::Value;

    use super::*;

    /// Answers `has_unfinished` for one tenant and counts the lists it is asked for.
    struct Counting {
        lists: AtomicUsize,
        busy: TenantId,
    }

    #[async_trait]
    impl JsonJobQueue for Counting {
        async fn enqueue(&self, _t: TenantId, _j: Value) -> Result<u64, PgError> {
            Ok(0)
        }
        async fn next(&self) -> Result<Option<QueuedValue>, PgError> {
            Ok(None)
        }
        async fn done(&self, _id: u64) -> Result<(), PgError> {
            Ok(())
        }
        async fn failed(&self, _id: u64, _e: String) -> Result<(), PgError> {
            Ok(())
        }
        async fn dead(&self) -> Result<Vec<(QueuedValue, String)>, PgError> {
            Ok(Vec::new())
        }
        async fn pending(&self) -> Result<usize, PgError> {
            Ok(0)
        }
        async fn unfinished(&self) -> Result<Vec<QueuedValue>, PgError> {
            self.lists.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        }
        async fn has_unfinished(&self, tenant: TenantId) -> Result<bool, PgError> {
            Ok(tenant == self.busy)
        }
    }

    /// Spec 0136: the shared queue forwards the per-tenant question; it must not fall back to
    /// listing every tenant's jobs.
    #[tokio::test]
    async fn has_unfinished_is_forwarded_not_answered_from_a_list() {
        let busy = TenantId::new();
        let backend = Arc::new(Counting {
            lists: AtomicUsize::new(0),
            busy,
        });
        let queue = SharedJobQueue::new(backend.clone());
        assert!(queue.has_unfinished(busy).await);
        assert!(!queue.has_unfinished(TenantId::new()).await);
        assert_eq!(backend.lists.load(Ordering::SeqCst), 0);
    }
}
