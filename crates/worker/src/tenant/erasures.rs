//! The state of erasures and of their purge, for the API and the periodic tick (spec 0068).
//!
//! Everything here is ids and times: no text of an erased item is read or returned.

use chrono::{DateTime, Duration, Utc};
use ko_graph::{ErasureRecord, PurgeStatus};
use ko_kernel::{CommitId, NodeId, SourceId};
use ko_store::{PurgeBlock, StoreError};

use super::TenantRuntime;
use crate::error::RuntimeError;
use crate::queue::Job;

/// A pending erasure is only retried by the tick once it has waited this long (the purge job
/// queued when its settle finished normally runs well before).
const RETRY_AFTER_HOURS: i64 = 1;

/// Why an erasure stays pending when the store cannot purge. Fixed text, never any content.
pub const CANNOT_PURGE_REASON: &str =
    "this storage cannot remove erased text from stored history yet";

/// Where an erasure's purge stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeState {
    /// Not yet run, and not yet due.
    Pending,
    /// The old text was removed from stored history.
    Done,
    /// Not yet run, and past `KO_ERASURE_PURGE_DAYS`.
    Overdue,
}

impl PurgeState {
    pub fn as_str(&self) -> &'static str {
        match self {
            PurgeState::Pending => "pending",
            PurgeState::Done => "done",
            PurgeState::Overdue => "overdue",
        }
    }
}

/// The purge state of one erasure, or of several commits taken together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeInfo {
    pub state: PurgeState,
    /// When the (first) erasure commit was made.
    pub erased_at: DateTime<Utc>,
    /// When the purge ran (the last of them, when several commits are taken together); `None`
    /// until every one has run.
    pub purged_at: Option<DateTime<Utc>>,
    /// The time by which the purge must have run.
    pub due_at: DateTime<Utc>,
    /// Set only while the store cannot purge at all.
    pub reason: Option<String>,
    /// Set while the store implements the purge but refuses to run it because its storage
    /// cannot do it safely (spec 0082). A fixed code, never a path or text.
    pub blocked: Option<PurgeBlock>,
}

/// One erasure commit as listed for admins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErasureEntry {
    pub commit: CommitId,
    /// `source`, `person`, `file` or `connector`.
    pub kind: &'static str,
    pub sources: Vec<SourceId>,
    /// The person or the file item the erasure was for, when it was for one.
    pub subject: Option<NodeId>,
    pub purge: PurgeInfo,
}

/// What a tick did about pending purges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeTick {
    /// Nothing is pending past the wait, or a purge job is already waiting.
    Nothing,
    /// A `PurgeErased` job was queued.
    Queued,
    /// An erasure is waiting but the store cannot purge: logged, nothing queued.
    Unsupported,
    /// An erasure is waiting but the store refuses to purge on this storage (spec 0082):
    /// logged once, nothing queued.
    Blocked,
}

fn info_of(
    records: &[&ErasureRecord],
    days: u32,
    now: DateTime<Utc>,
    can_purge: bool,
    blocked: Option<PurgeBlock>,
) -> Option<PurgeInfo> {
    let erased_at = records.iter().map(|r| r.erased_at).min()?;
    let pending: Vec<&&ErasureRecord> = records
        .iter()
        .filter(|r| r.purge == PurgeStatus::Pending)
        .collect();
    if pending.is_empty() {
        let purged_at = records
            .iter()
            .filter_map(|r| match r.purge {
                PurgeStatus::Done { at } => Some(at),
                PurgeStatus::Pending => None,
            })
            .max();
        return Some(PurgeInfo {
            state: PurgeState::Done,
            erased_at,
            purged_at,
            due_at: erased_at + Duration::days(i64::from(days)),
            reason: None,
            blocked: None,
        });
    }
    let due_at = pending
        .iter()
        .map(|r| r.purge_due(days))
        .min()
        .unwrap_or(erased_at);
    Some(PurgeInfo {
        state: if now > due_at {
            PurgeState::Overdue
        } else {
            PurgeState::Pending
        },
        erased_at,
        purged_at: None,
        due_at,
        reason: (!can_purge).then(|| CANNOT_PURGE_REASON.to_owned()),
        blocked,
    })
}

impl TenantRuntime {
    /// Days within which a purge must have run (`KO_ERASURE_PURGE_DAYS`).
    pub fn erasure_purge_days(&self) -> u32 {
        self.purge_days
    }

    /// Whether the store can purge history at all (it answers `redacted_commits`).
    pub async fn store_can_purge(&self) -> Result<bool, RuntimeError> {
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        match store.redacted_commits(&sys).await {
            Ok(_) => Ok(true),
            Err(StoreError::Unsupported) => Ok(false),
            Err(e) => Err(ko_graph::GraphError::from(e).into()),
        }
    }

    /// Why the store would refuse a purge on its storage right now, if it would (spec 0082).
    /// Takes no tenant lock: a running or failing purge is not waited for.
    pub async fn purge_block(&self) -> Result<Option<PurgeBlock>, RuntimeError> {
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        match store.purge_blocked(&sys).await {
            Ok(block) => Ok(block),
            Err(StoreError::Unsupported) => Ok(None),
            Err(e) => Err(ko_graph::GraphError::from(e).into()),
        }
    }

    /// The purge state of the erasure commits `commits` taken together: `Done` only when every
    /// one is, else `Pending` or, past the deadline, `Overdue`. `None` when none of them is an
    /// erasure commit (an erasure that had nothing to do writes none).
    pub async fn purge_info(
        &self,
        commits: &[CommitId],
        now: DateTime<Utc>,
    ) -> Result<Option<PurgeInfo>, RuntimeError> {
        let records = self.graph.erasures(&self.system_ctx()).await?;
        let wanted: Vec<&ErasureRecord> = records
            .iter()
            .filter(|r| commits.contains(&r.commit))
            .collect();
        if wanted.is_empty() {
            return Ok(None);
        }
        let (can_purge, blocked) = if wanted.iter().any(|r| r.purge == PurgeStatus::Pending) {
            (self.store_can_purge().await?, self.purge_block().await?)
        } else {
            (true, None)
        };
        Ok(info_of(&wanted, self.purge_days, now, can_purge, blocked))
    }

    /// Every erasure commit, newest first, with its purge state.
    pub async fn erasure_entries(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<ErasureEntry>, RuntimeError> {
        let records = self.graph.erasures(&self.system_ctx()).await?;
        let (can_purge, blocked) = if records.iter().any(|r| r.purge == PurgeStatus::Pending) {
            (self.store_can_purge().await?, self.purge_block().await?)
        } else {
            (true, None)
        };
        let mut out: Vec<ErasureEntry> = records
            .iter()
            .filter_map(|r| {
                Some(ErasureEntry {
                    commit: r.commit.clone(),
                    kind: r.origin.kind(),
                    sources: r.sources.clone(),
                    subject: r.origin.subject(),
                    purge: info_of(&[r], self.purge_days, now, can_purge, blocked)?,
                })
            })
            .collect();
        out.reverse();
        Ok(out)
    }

    /// The periodic check (spec 0068): when an erasure has been pending for more than an hour
    /// and no purge job is waiting, queues one. A store that cannot purge, or refuses to on its
    /// storage ([`PurgeTick::Blocked`]), is logged once per
    /// call at warn with the tenant id (no text) and nothing is queued, since a retry cannot
    /// help.
    pub async fn purge_tick(&self, now: DateTime<Utc>) -> Result<PurgeTick, RuntimeError> {
        let cutoff = now - Duration::hours(RETRY_AFTER_HOURS);
        let stale = self
            .graph
            .erasures(&self.system_ctx())
            .await?
            .iter()
            .any(|r| r.purge == PurgeStatus::Pending && r.erased_at <= cutoff);
        if !stale {
            return Ok(PurgeTick::Nothing);
        }
        if !self.store_can_purge().await? {
            tracing::warn!(
                tenant = %self.tenant.id,
                "erasure purge is pending and the store cannot purge history"
            );
            return Ok(PurgeTick::Unsupported);
        }
        // A store that refuses on this storage is asked once per tick (the probe is kept) and
        // logs one line; the purge job is not queued to fail again.
        if self.purge_block().await?.is_some() {
            tracing::warn!(
                tenant = %self.tenant.id,
                reason = PurgeBlock::StorageCannotPurgeSafely.as_str(),
                "erasure purge is blocked: the storage cannot purge history safely"
            );
            return Ok(PurgeTick::Blocked);
        }
        let tenant = self.tenant.id;
        let waiting = self
            .queue
            .unfinished()
            .await
            .into_iter()
            .any(|q| matches!(q.job, Job::PurgeErased { tenant: t } if t == tenant));
        if waiting {
            return Ok(PurgeTick::Nothing);
        }
        self.queue.enqueue(Job::PurgeErased { tenant }).await?;
        Ok(PurgeTick::Queued)
    }
}
