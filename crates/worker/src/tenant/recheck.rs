//! The state of the tenant's re-check pass and how it is started (spec 0199).
//!
//! The pass itself is stored in the graph as one internal node (`ko_conflict::recheck`): its
//! cursor and counters, ids and numbers only. This file reads and writes it; the batch job that
//! advances it is `worker/recheck.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_conflict::recheck::{RecheckPass, RecheckStatus, claims_in_scope, read_pass};
use ko_kernel::{Cause, TenantCtx};
use ko_models::{ChatModel, ChatRequest, ChatResponse, EgressProxy, ModelError, ProviderInfo};
use ko_policy::{Action, Resource};
use ko_store::Ref;
use uuid::Uuid;

use super::TenantRuntime;
use crate::error::RuntimeError;
use crate::queue::Job;

/// Model requests a pass may make when the caller names no ceiling and the tenant has no daily
/// token quota to derive one from. The API derives a smaller one from the quota (see `ko-api`).
pub const DEFAULT_RECHECK_MODEL_CALLS: u64 = 500;

/// Rounds a write of the pass node is tried again after losing a head race.
const PASS_TRIES: usize = 100;

/// What [`TenantRuntime::start_recheck`] did.
#[derive(Debug, Clone, PartialEq)]
pub enum RecheckStart {
    /// A new pass began.
    Started(RecheckPass),
    /// A pass is running: a job of it is queued or leased. Nothing was started.
    AlreadyRunning(RecheckPass),
    /// A pass was marked running but no job of it was left in the queue (the process that ran it
    /// went away): it carries on from its stored cursor.
    Resumed(RecheckPass),
}

/// A model that counts the requests made through it and refuses the one after the ceiling.
/// Wraps the tenant's metered, retrying model, so each request counted is one the engine asked
/// for (the provider's own retries are the resilient wrapper's and are metered, not counted).
pub(crate) struct CountingChat {
    inner: Arc<dyn ChatModel>,
    used: AtomicU64,
    ceiling: u64,
    refused: AtomicBool,
}

impl CountingChat {
    pub(crate) fn new(inner: Arc<dyn ChatModel>, ceiling: u64) -> Self {
        Self {
            inner,
            used: AtomicU64::new(0),
            ceiling,
            refused: AtomicBool::new(false),
        }
    }

    /// Requests made so far.
    pub(crate) fn used(&self) -> u64 {
        self.used.load(Ordering::SeqCst)
    }

    /// Whether a request was refused for being over the ceiling.
    pub(crate) fn refused(&self) -> bool {
        self.refused.load(Ordering::SeqCst)
    }

    /// Takes one place, or says the ceiling is reached.
    fn take(&self) -> Result<(), ModelError> {
        let mut n = self.used.load(Ordering::SeqCst);
        let taken = loop {
            if n >= self.ceiling {
                break Err(n);
            }
            match self
                .used
                .compare_exchange(n, n + 1, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break Ok(n),
                Err(now) => n = now,
            }
        };
        match taken {
            Ok(_) => Ok(()),
            Err(_) => {
                self.refused.store(true, Ordering::SeqCst);
                Err(ModelError::NotPermitted(
                    "the re-check pass reached its ceiling on model calls".to_owned(),
                ))
            }
        }
    }
}

#[async_trait]
impl ChatModel for CountingChat {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        self.take()?;
        self.inner.chat(request).await
    }

    async fn chat_pinned(
        &self,
        request: ChatRequest,
        addrs: &[std::net::SocketAddr],
    ) -> Result<ChatResponse, ModelError> {
        self.take()?;
        self.inner.chat_pinned(request, addrs).await
    }

    async fn chat_via_proxy(
        &self,
        request: ChatRequest,
        proxy: &EgressProxy,
    ) -> Result<ChatResponse, ModelError> {
        self.take()?;
        self.inner.chat_via_proxy(request, proxy).await
    }
}

impl TenantRuntime {
    /// Only an admin starts or reads a pass (`Action::Admin`, the check the admin routes make).
    async fn require_recheck_admin(&self, ctx: &TenantCtx) -> Result<(), RuntimeError> {
        let principal = self.graph.principal(ctx, &Ref::main()).await?;
        self.graph.authorizer().authorize(
            &principal,
            Action::Admin,
            &Resource::of_type("Connector"),
            (),
        )?;
        Ok(())
    }

    /// The tenant's latest pass, `None` when none was ever started (the API says `idle`). Admin.
    pub async fn recheck_status(
        &self,
        ctx: &TenantCtx,
    ) -> Result<Option<RecheckPass>, RuntimeError> {
        self.require_recheck_admin(ctx).await?;
        self.read_recheck().await
    }

    pub(crate) async fn read_recheck(&self) -> Result<Option<RecheckPass>, RuntimeError> {
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        Ok(read_pass(&*store, &sys, &Ref::main()).await?)
    }

    /// Whether a job of a re-check pass of this tenant is waiting or being worked.
    async fn recheck_job_unfinished(&self) -> bool {
        self.queue.unfinished().await.iter().any(
            |q| matches!(&q.job, Job::RecheckConflicts { tenant, .. } if *tenant == self.tenant.id),
        )
    }

    /// Starts a pass over the tenant's current statements: records it (cursor empty, counters
    /// zero, `max_model_calls` as the ceiling, `DEFAULT_RECHECK_MODEL_CALLS` when none is given)
    /// and queues its first batch. Admin only.
    ///
    /// - A pass that is running (a job of it is queued or leased) is [`RecheckStart::AlreadyRunning`].
    /// - A pass marked running whose job is gone is carried on from its cursor.
    /// - Otherwise a new pass begins. Unless `full`, it covers only what the last pass did not
    ///   reach (it stopped at its ceiling or failed, or the model gave no usable answer for a
    ///   statement) and what was asserted after it: a pass with nothing to cover is `done` with no
    ///   model call. `full` covers every statement again (after a detection upgrade). Either way a
    ///   pair already recorded as a conflict (in any state) is never recorded twice.
    ///
    /// The record is written pinned to the head it was read at, so two requests at once cannot
    /// both start a pass.
    pub async fn start_recheck(
        &self,
        ctx: &TenantCtx,
        max_model_calls: Option<u64>,
        full: bool,
        now: DateTime<Utc>,
    ) -> Result<RecheckStart, RuntimeError> {
        self.require_recheck_admin(ctx).await?;
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        let main = ko_kernel::BranchName::main();
        let ceiling = max_model_calls.unwrap_or(DEFAULT_RECHECK_MODEL_CALLS);
        for _ in 0..PASS_TRIES {
            let head = store.resolve(&sys, &Ref::Branch(main.clone())).await?;
            let current = read_pass(&*store, &sys, &Ref::Commit(head.clone())).await?;
            if let Some(pass) = current.clone()
                && pass.status == RecheckStatus::Running
            {
                if self.recheck_job_unfinished().await {
                    return Ok(RecheckStart::AlreadyRunning(pass));
                }
                self.enqueue_recheck(pass.id).await?;
                return Ok(RecheckStart::Resumed(pass));
            }
            // The new pass covers what the last one did not reach and what was asserted since;
            // `full` covers everything.
            let mut pass = RecheckPass::begin(Uuid::new_v4(), 0, ceiling, now)
                .following(current.as_ref(), full);
            pass.total = claims_in_scope(&self.graph, &sys, &main, &pass.scope())
                .await?
                .len() as u64;
            let mut tx = self.graph.tx_at(&sys, &main, &head).await?;
            tx.put_node(pass.to_node()?)?;
            let committed = tx
                .commit_at(
                    Cause::System {
                        job: "conflict-recheck".to_owned(),
                    },
                    "start conflict re-check",
                    Vec::new(),
                    now,
                )
                .await;
            match committed {
                Ok(_) => {
                    self.enqueue_recheck(pass.id).await?;
                    return Ok(RecheckStart::Started(pass));
                }
                Err(ko_graph::GraphError::Store(ko_store::StoreError::HeadMoved { .. })) => {
                    tokio::task::yield_now().await;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(ko_store::StoreError::HeadMoved {
            expected: "re-check pass".to_owned(),
            actual: "re-check pass".to_owned(),
        }
        .into())
    }

    pub(crate) async fn enqueue_recheck(&self, pass: Uuid) -> Result<(), RuntimeError> {
        self.queue
            .enqueue(Job::RecheckConflicts {
                tenant: self.tenant.id,
                pass,
            })
            .await?;
        Ok(())
    }

    /// Writes `new` as the pass record when the stored one is still `expect` (same pass, same
    /// cursor, same count): `false` when another process moved it on, so the caller does nothing
    /// more. Retries a lost head race, which only means another writer committed.
    pub(crate) async fn advance_recheck(
        &self,
        expect: &RecheckPass,
        new: &RecheckPass,
        now: DateTime<Utc>,
    ) -> Result<bool, RuntimeError> {
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        let main = ko_kernel::BranchName::main();
        for _ in 0..PASS_TRIES {
            let head = store.resolve(&sys, &Ref::Branch(main.clone())).await?;
            let stored = read_pass(&*store, &sys, &Ref::Commit(head.clone())).await?;
            if stored.as_ref() != Some(expect) {
                return Ok(false);
            }
            let mut tx = self.graph.tx_at(&sys, &main, &head).await?;
            tx.put_node(new.to_node()?)?;
            let committed = tx
                .commit_at(
                    Cause::System {
                        job: "conflict-recheck".to_owned(),
                    },
                    "conflict re-check progress",
                    Vec::new(),
                    now,
                )
                .await;
            match committed {
                Ok(_) => return Ok(true),
                Err(ko_graph::GraphError::Store(ko_store::StoreError::HeadMoved { .. })) => {
                    tokio::task::yield_now().await;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(ko_store::StoreError::HeadMoved {
            expected: "re-check pass".to_owned(),
            actual: "re-check pass".to_owned(),
        }
        .into())
    }

    /// The queue gave up on a batch of pass `pass`: the pass is `failed` (best effort; a pass
    /// that already ended, or is another's, is left alone).
    pub(crate) async fn fail_recheck(&self, pass: Uuid, now: DateTime<Utc>) {
        let Ok(Some(stored)) = self.read_recheck().await else {
            return;
        };
        if stored.id != pass || stored.status != RecheckStatus::Running {
            return;
        }
        let mut failed = stored.clone();
        failed.status = RecheckStatus::Failed;
        failed.finished_at = Some(now);
        if let Err(e) = self.advance_recheck(&stored, &failed, now).await {
            tracing::warn!(tenant = %self.tenant.id, error = %e, "could not record a failed re-check pass");
        }
    }

    /// A pass marked running with no job in the queue (the process died between two batches, or
    /// the queue lost its jobs with it) gets a job again. Called by the tick; cheap when no pass
    /// is running (one node read).
    pub(crate) async fn resume_orphaned_recheck(&self) -> Result<(), RuntimeError> {
        let Some(pass) = self.read_recheck().await? else {
            return Ok(());
        };
        if pass.status == RecheckStatus::Running && !self.recheck_job_unfinished().await {
            tracing::info!(tenant = %self.tenant.id, "a re-check pass had no job; queueing its next batch");
            self.enqueue_recheck(pass.id).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use ko_models::{MockChat, Purpose};

    fn request() -> ChatRequest {
        ChatRequest::new(Purpose::ConflictCheck, "x")
    }

    #[tokio::test]
    async fn the_request_past_the_ceiling_is_refused_and_never_reaches_the_model() {
        let mock = Arc::new(MockChat::new());
        mock.push_json(serde_json::json!({ "results": [] }));
        mock.push_json(serde_json::json!({ "results": [] }));
        let counter = CountingChat::new(mock.clone(), 2);
        assert!(counter.chat(request()).await.is_ok());
        assert!(!counter.refused());
        assert!(counter.chat(request()).await.is_ok());
        let refused = counter.chat(request()).await;
        assert!(
            matches!(refused, Err(ModelError::NotPermitted(_))),
            "{refused:?}"
        );
        assert!(counter.refused());
        assert_eq!(counter.used(), 2);
        assert_eq!(mock.requests().len(), 2);
    }
}
