//! Group commit: commits without an expected head queue per (tenant, branch) and a worker writes
//! up to `GROUP_MAX` of them in one transaction, each still its own commit (its own id, its
//! parent the commit before it).
//!
//! Durability. A request is answered only after the transaction that holds it has committed
//! with `synchronous_commit = on` (pinned in `lock_branch`), so a commit whose call returned is
//! on disk. If the caller drops its future while it waits, the commit may still be written (it
//! was already queued); it is never half written, and a caller that did not get an answer must
//! not assume the commit failed. If the transaction fails, every request in it gets an error and
//! nothing of the batch is stored.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use ko_kernel::{BranchName, CommitId, CommitMeta, TenantCtx};
use ko_store::{ChangeSet, Commit, StoreError};
use uuid::Uuid;

use crate::error::be;
use crate::lineage::Head;
use crate::write::write_commit;
use crate::{GROUP_MAX, PgStore};

pub(crate) type GroupMap = HashMap<(Uuid, String), Arc<Group>>;

type Reply = tokio::sync::oneshot::Sender<Result<Commit, StoreError>>;

struct GroupReq {
    ctx: TenantCtx,
    changes: ChangeSet,
    meta: CommitMeta,
    reply: Reply,
}

/// Commits waiting for one branch, and whether a worker is draining them.
#[derive(Default)]
pub(crate) struct Group {
    queue: Mutex<Vec<GroupReq>>,
    running: AtomicBool,
}

/// Clears `running` when the worker ends, even by a panic; after a panic the queued requests are
/// dropped, so their callers get an error instead of waiting for ever.
struct RunGuard(Arc<Group>);

impl Drop for RunGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0
                .queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
        self.0.running.store(false, SeqCst);
    }
}

impl PgStore {
    pub(crate) async fn commit_grouped(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        changes: ChangeSet,
        meta: CommitMeta,
    ) -> Result<Commit, StoreError> {
        let key = (ctx.tenant().as_uuid(), branch.to_string());
        let group = {
            let mut g = self.groups.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(g.entry(key).or_default())
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        group
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(GroupReq {
                ctx: ctx.clone(),
                changes,
                meta,
                reply: tx,
            });
        if !group.running.swap(true, SeqCst) {
            let (store, branch, group) = (self.clone(), branch.clone(), Arc::clone(&group));
            tokio::spawn(async move { store.drain_group(branch, group).await });
        }
        rx.await.map_err(|_| be("group commit worker stopped"))?
    }

    /// Writes queued commits, a batch per transaction, until the queue is empty.
    async fn drain_group(&self, branch: BranchName, group: Arc<Group>) {
        let _guard = RunGuard(Arc::clone(&group));
        loop {
            let batch: Vec<GroupReq> = {
                let mut q = group.queue.lock().unwrap_or_else(|e| e.into_inner());
                let n = q.len().min(GROUP_MAX);
                q.drain(..n).collect()
            };
            if batch.is_empty() {
                group.running.store(false, SeqCst);
                let empty = group
                    .queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty();
                // A request that arrived between the empty check and the store above saw
                // `running` and started no worker: take the flag back and go on.
                if empty || group.running.swap(true, SeqCst) {
                    return;
                }
                continue;
            }
            self.write_batch(&branch, batch).await;
        }
    }

    async fn write_batch(&self, branch: &BranchName, batch: Vec<GroupReq>) {
        let mut results: Vec<Result<Commit, StoreError>> = Vec::with_capacity(batch.len());
        let mut tried = 0;
        let written = loop {
            results.clear();
            match self.write_batch_tx(branch, &batch, &mut results).await {
                // A deadlock victim wrote nothing (spec 0175): the whole batch is tried again.
                Err(e)
                    if crate::error::is_deadlock(&e)
                        && tried < crate::store_impl::DEADLOCK_RETRIES =>
                {
                    tried += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(5 * u64::from(tried)))
                        .await;
                }
                other => break other,
            }
        };
        match written {
            Ok(()) => {
                for (req, res) in batch.into_iter().zip(results) {
                    let _ = req.reply.send(res);
                }
            }
            Err(e) => {
                // The transaction failed as a whole: nothing was written.
                let msg = e.to_string();
                for req in batch {
                    let _ = req.reply.send(Err(StoreError::Backend(msg.clone())));
                }
            }
        }
    }

    async fn write_batch_tx(
        &self,
        branch: &BranchName,
        batch: &[GroupReq],
        results: &mut Vec<Result<Commit, StoreError>>,
    ) -> Result<(), StoreError> {
        let Some(first) = batch.first() else {
            return Ok(());
        };
        let tenant = first.ctx.tenant().as_uuid();
        let typed_text = self.has_ty_column().await.map_err(be)?;
        let mut tx = self.pool.begin().await.map_err(be)?;
        let (mut head, seq0) = match self.lock_branch(&mut tx, tenant, branch).await {
            Ok(x) => x,
            Err(e) => {
                // e.g. no such branch: every request gets the same answer.
                for _ in batch {
                    results.push(Err(match &e {
                        StoreError::BranchNotFound(b) => StoreError::BranchNotFound(b.clone()),
                        StoreError::GraphNotFound => StoreError::GraphNotFound,
                        other => StoreError::Backend(other.to_string()),
                    }));
                }
                return Ok(());
            }
        };
        // One sequence value per request, increasing.
        let mut seqs: Vec<i64> = vec![seq0];
        if batch.len() > 1 {
            let more: Vec<i64> =
                sqlx::query_scalar("SELECT nextval('ko_seq') FROM generate_series(1, $1::int)")
                    .bind(i32::try_from(batch.len() - 1).unwrap_or(i32::MAX))
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(be)?;
            seqs.extend(more);
        }
        let mut heads: Vec<Head> = Vec::new();
        for (req, seq) in batch.iter().zip(seqs) {
            if req.changes.is_empty() {
                results.push(Err(StoreError::EmptyCommit));
                continue;
            }
            match write_commit(
                &mut tx,
                &req.ctx,
                branch.as_str(),
                &head,
                seq,
                vec![CommitId::new(head.id.clone())],
                head.depth + 1,
                &req.changes.changes,
                req.meta.clone(),
                typed_text,
            )
            .await
            {
                Ok(w) => {
                    head = w.head.clone();
                    heads.push(w.head);
                    results.push(Ok(w.commit));
                }
                // A refused request (dangling edge) wrote nothing: its checks run before its
                // first insert.
                Err(e @ StoreError::DanglingEdge { .. }) => results.push(Err(e)),
                Err(e) => return Err(e),
            }
        }
        tx.commit().await.map_err(be)?;
        for h in &heads {
            self.cache_put(tenant, h);
        }
        Ok(())
    }
}
