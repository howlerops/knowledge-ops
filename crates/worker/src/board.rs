//! In-process bookkeeping for interview work (spec 0062, ADR 0013): which interviews a job is
//! working right now, a lock per interview so two workers of one process never do the same
//! step twice, and a counter that wakes clients that are waiting for the work to finish.
//!
//! Nothing here is the source of truth: what is answered and what is owed is read from the
//! graph. A restart empties this board and the work state is still right.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use ko_kernel::{InterviewId, TenantId};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, watch};

type Key = (TenantId, InterviewId);

#[derive(Default)]
struct Inner {
    running: BTreeSet<Key>,
    locks: BTreeMap<Key, Arc<AsyncMutex<()>>>,
}

/// Cheap to clone; clones share state.
#[derive(Clone)]
pub(crate) struct InterviewBoard {
    inner: Arc<Mutex<Inner>>,
    changes: Arc<watch::Sender<u64>>,
}

impl Default for InterviewBoard {
    fn default() -> Self {
        Self {
            inner: Arc::default(),
            changes: Arc::new(watch::channel(0).0),
        }
    }
}

/// Held while one job works an interview.
pub(crate) struct WorkGuard {
    key: Key,
    guard: OwnedMutexGuard<()>,
}

impl InterviewBoard {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for the interview's lock.
    pub(crate) async fn lock(&self, tenant: TenantId, interview: InterviewId) -> WorkGuard {
        let key = (tenant, interview);
        let mutex = self.inner().locks.entry(key).or_default().clone();
        let guard = mutex.lock_owned().await;
        WorkGuard { key, guard }
    }

    /// Releases the lock and forgets it when nobody else is waiting for it.
    pub(crate) fn release(&self, work: WorkGuard) {
        let WorkGuard { key, guard } = work;
        let mut inner = self.inner();
        // The map holds one reference and the guard another: any more is a waiter.
        if let Some(mutex) = inner.locks.get(&key)
            && Arc::strong_count(mutex) <= 2
        {
            inner.locks.remove(&key);
        }
        drop(inner);
        drop(guard);
    }

    pub(crate) fn set_running(&self, tenant: TenantId, interview: InterviewId, running: bool) {
        let mut inner = self.inner();
        if running {
            inner.running.insert((tenant, interview));
        } else {
            inner.running.remove(&(tenant, interview));
        }
    }

    pub(crate) fn is_running(&self, tenant: TenantId, interview: InterviewId) -> bool {
        self.inner().running.contains(&(tenant, interview))
    }

    /// Wakes everyone waiting on [`InterviewBoard::subscribe`].
    pub(crate) fn changed(&self) {
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}
