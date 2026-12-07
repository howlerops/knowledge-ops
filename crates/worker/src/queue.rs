//! The job queue contract and an in-memory FIFO implementation.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use ko_chat::TurnId;
use ko_files::ItemId;
use ko_kernel::{Cause, ClaimId, CommitId, InterviewId, PersonId, SkillId, SourceId, TenantId};
use ko_skills::TriggerEvent;
use serde::{Deserialize, Serialize};

/// Why a job could not be queued. The message never contains job content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueueError {
    /// The queue backend could not take the job (connection lost, store full, ...).
    #[error("job queue unavailable: {0}")]
    Unavailable(String),
}

/// Failures after which a job is dead-lettered.
pub const MAX_ATTEMPTS: u32 = 3;

/// A unit of background work. Handlers are idempotent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Job {
    Ingest {
        tenant: TenantId,
        sources: Vec<SourceId>,
        cause: Cause,
    },
    Settle {
        tenant: TenantId,
        commit: CommitId,
    },
    FindGaps {
        tenant: TenantId,
    },
    /// One sync run of a connector, then `Ingest` for the new sources.
    Sync {
        tenant: TenantId,
        connector: String,
    },
    /// Runs a skill for one person as the system.
    RunSkill {
        tenant: TenantId,
        skill: SkillId,
        audience: PersonId,
        trigger: TriggerEvent,
    },
    /// Enqueues due skills and connector syncs, and refreshes the packs of popular subjects.
    Tick {
        tenant: TenantId,
    },
    /// Extracts personal memories from a finished chat turn.
    Remember {
        tenant: TenantId,
        turn: TurnId,
    },
    /// Conflict detection for the given claims (for example a correction), then settle.
    Detect {
        tenant: TenantId,
        claims: Vec<ClaimId>,
    },
    /// Rebuilds the tenant's embedding index from the graph (`Indexer::rebuild`).
    Reindex {
        tenant: TenantId,
    },
    /// Crash repair: queues `Ingest` for sources that were committed but never ingested.
    Repair {
        tenant: TenantId,
    },
    /// Reads an uploaded file (text, or a transcript for audio), then queues `Ingest` of the
    /// new sources when the file belongs to the company, a team or an interview.
    ExtractFile {
        tenant: TenantId,
        item: ItemId,
    },
    /// Works an interview's backlog in order (spec 0062): the interviewer's answer to each
    /// stored reply nobody has answered yet, then, when the person asked to finish, the
    /// completion and the ingest of its sources. Carries no text. The person is the
    /// interviewee the request was made as; the job checks it again.
    InterviewWork {
        tenant: TenantId,
        interview: InterviewId,
        person: PersonId,
    },
    /// Removes erased text from stored history (ADR 0014, spec 0066): `Graph::purge_erased`,
    /// then the purged nodes leave the retrieval index. Queued when the settle of an erasure
    /// commit is done. Carries no text. Idempotent: it finds what is still pending itself.
    PurgeErased {
        tenant: TenantId,
    },
}

impl Job {
    /// The job's kind as a fixed word (never any content), for logs and the admin view.
    pub fn kind(&self) -> &'static str {
        match self {
            Job::Ingest { .. } => "ingest",
            Job::Settle { .. } => "settle",
            Job::FindGaps { .. } => "find_gaps",
            Job::Sync { .. } => "sync",
            Job::RunSkill { .. } => "run_skill",
            Job::Tick { .. } => "tick",
            Job::Remember { .. } => "remember",
            Job::Detect { .. } => "detect",
            Job::Reindex { .. } => "reindex",
            Job::Repair { .. } => "repair",
            Job::ExtractFile { .. } => "extract_file",
            Job::InterviewWork { .. } => "interview_work",
            Job::PurgeErased { .. } => "purge_erased",
        }
    }

    pub fn tenant(&self) -> TenantId {
        match self {
            Job::Ingest { tenant, .. }
            | Job::Settle { tenant, .. }
            | Job::FindGaps { tenant }
            | Job::Sync { tenant, .. }
            | Job::RunSkill { tenant, .. }
            | Job::Tick { tenant }
            | Job::Remember { tenant, .. }
            | Job::Detect { tenant, .. }
            | Job::Reindex { tenant }
            | Job::Repair { tenant }
            | Job::ExtractFile { tenant, .. }
            | Job::InterviewWork { tenant, .. }
            | Job::PurgeErased { tenant } => *tenant,
        }
    }
}

/// A job with its queue id and the number of failures so far.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuedJob {
    pub id: u64,
    pub job: Job,
    pub attempts: u32,
}

#[async_trait]
pub trait JobQueue: Send + Sync {
    /// Queues a job and returns its id. An error means the job was NOT queued: callers
    /// propagate it and must not report success for the work.
    async fn enqueue(&self, job: Job) -> Result<u64, QueueError>;
    /// Leases the oldest queued job.
    async fn next(&self) -> Option<QueuedJob>;
    async fn done(&self, id: u64);
    /// Requeues at the back, or dead-letters after the third failure.
    async fn failed(&self, id: u64, error: String);
    async fn dead(&self) -> Vec<(QueuedJob, String)>;
    /// Jobs waiting to be leased (leased jobs are not counted).
    async fn pending(&self) -> usize;
    /// Jobs waiting or leased (not dead), so crash repair can tell which sources already have
    /// an ingest on its way. A backend that cannot list returns none, and repair may then
    /// queue an ingest that is already queued (ingest is idempotent).
    async fn unfinished(&self) -> Vec<QueuedJob> {
        Vec::new()
    }
    /// Whether `tenant` has a job waiting or leased (spec 0136): the answer of
    /// [`JobQueue::unfinished`] for that tenant, without listing every tenant's jobs. The
    /// default asks `unfinished`; an implementation or wrapper that leaves it there keeps the
    /// cost of listing the whole queue, so each one overrides or forwards it. A queue that
    /// cannot answer says no.
    async fn has_unfinished(&self, tenant: TenantId) -> bool {
        self.unfinished()
            .await
            .iter()
            .any(|q| q.job.tenant() == tenant)
    }
    /// Leases the oldest queued job of one of `tenants` and no other (spec 0075). A process
    /// that does not hold a tenant's graph must neither run nor fail that tenant's jobs: they
    /// stay queued, with their attempt count unchanged, for a process that does. The default
    /// ignores the filter (a queue that only one process reads); `MemoryQueue` and the
    /// Postgres queue filter.
    async fn next_for(&self, tenants: &[TenantId]) -> Option<QueuedJob> {
        let _ = tenants;
        self.next().await
    }
    /// Jobs waiting to be leased whose tenant is not in `tenants`: what this process leaves
    /// to others. The default lists none.
    async fn waiting_outside(&self, tenants: &[TenantId]) -> Vec<QueuedJob> {
        let _ = tenants;
        Vec::new()
    }
    /// The runner that leased job `id` went away without calling `done` or `failed` (its
    /// future was dropped, say because the request that drove the drain was cancelled): make
    /// the job leasable again with its attempt count unchanged. Not a failure. A job that is
    /// not leased is left alone. Synchronous, so a `Drop` can call it. The default does
    /// nothing, which is right for a queue whose leases expire on their own (spec 0105).
    fn abandon(&self, id: u64) {
        let _ = id;
    }
    /// Leases up to `max` further waiting jobs of `tenant` for which `pick` is true, oldest
    /// first (spec 0110: the worker ingests the waiting sources of a tenant together). The
    /// caller owns each returned lease exactly as one from `next`: it ends with `done`,
    /// `failed` or `abandon`. `pick` is called at most once per candidate, in queue order,
    /// without awaiting; a job it rejects, or any job beyond `max`, stays queued untouched.
    /// A job another process holds is never returned. Default: none, so a queue that does not
    /// implement it keeps running one job at a time.
    async fn take_waiting(
        &self,
        tenant: TenantId,
        max: usize,
        pick: &(dyn for<'j> Fn(&'j Job) -> bool + Send + Sync),
    ) -> Vec<QueuedJob> {
        let _ = (tenant, max, pick);
        Vec::new()
    }
    /// The runner that leased job `id` is still working on it: a queue whose leases expire
    /// makes the lease last a full period again (spec 0111). Default: nothing.
    async fn heartbeat(&self, id: u64) {
        let _ = id;
    }
    /// How often a runner calls [`JobQueue::heartbeat`] for a job it holds, for a queue whose
    /// leases expire (a third of the lease). `None`, the default, means leases do not expire
    /// and no heartbeat runs.
    fn heartbeat_every(&self) -> Option<std::time::Duration> {
        None
    }
}

#[derive(Debug, Default)]
struct State {
    last_id: u64,
    queued: VecDeque<QueuedJob>,
    leased: BTreeMap<u64, QueuedJob>,
    dead: Vec<(QueuedJob, String)>,
}

/// In-memory FIFO queue; clones share state.
#[derive(Debug, Clone, Default)]
pub struct MemoryQueue {
    state: Arc<Mutex<State>>,
}

impl MemoryQueue {
    pub fn new() -> Self {
        Self::default()
    }
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[async_trait]
impl JobQueue for MemoryQueue {
    async fn enqueue(&self, job: Job) -> Result<u64, QueueError> {
        let mut st = lock(&self.state);
        st.last_id += 1;
        let id = st.last_id;
        st.queued.push_back(QueuedJob {
            id,
            job,
            attempts: 0,
        });
        Ok(id)
    }

    async fn next(&self) -> Option<QueuedJob> {
        let mut st = lock(&self.state);
        let job = st.queued.pop_front()?;
        st.leased.insert(job.id, job.clone());
        Some(job)
    }

    async fn next_for(&self, tenants: &[TenantId]) -> Option<QueuedJob> {
        let mut st = lock(&self.state);
        let at = st
            .queued
            .iter()
            .position(|j| tenants.contains(&j.job.tenant()))?;
        let job = st.queued.remove(at)?;
        st.leased.insert(job.id, job.clone());
        Some(job)
    }

    async fn take_waiting(
        &self,
        tenant: TenantId,
        max: usize,
        pick: &(dyn for<'j> Fn(&'j Job) -> bool + Send + Sync),
    ) -> Vec<QueuedJob> {
        let mut st = lock(&self.state);
        let mut taken = Vec::new();
        let mut rest = VecDeque::with_capacity(st.queued.len());
        while let Some(job) = st.queued.pop_front() {
            if taken.len() < max && job.job.tenant() == tenant && pick(&job.job) {
                taken.push(job);
            } else {
                rest.push_back(job);
            }
        }
        st.queued = rest;
        for job in &taken {
            st.leased.insert(job.id, job.clone());
        }
        taken
    }

    async fn waiting_outside(&self, tenants: &[TenantId]) -> Vec<QueuedJob> {
        lock(&self.state)
            .queued
            .iter()
            .filter(|j| !tenants.contains(&j.job.tenant()))
            .cloned()
            .collect()
    }

    async fn done(&self, id: u64) {
        lock(&self.state).leased.remove(&id);
    }

    fn abandon(&self, id: u64) {
        let mut st = lock(&self.state);
        if let Some(job) = st.leased.remove(&id) {
            // Back at the front: it was the oldest when it was leased.
            st.queued.push_front(job);
        }
    }

    async fn failed(&self, id: u64, error: String) {
        let mut st = lock(&self.state);
        let Some(mut job) = st.leased.remove(&id) else {
            return;
        };
        job.attempts += 1;
        if job.attempts >= MAX_ATTEMPTS {
            st.dead.push((job, error));
        } else {
            st.queued.push_back(job);
        }
    }

    async fn dead(&self) -> Vec<(QueuedJob, String)> {
        lock(&self.state).dead.clone()
    }

    async fn pending(&self) -> usize {
        lock(&self.state).queued.len()
    }

    async fn unfinished(&self) -> Vec<QueuedJob> {
        let st = lock(&self.state);
        st.queued
            .iter()
            .chain(st.leased.values())
            .cloned()
            .collect()
    }

    async fn has_unfinished(&self, tenant: TenantId) -> bool {
        let st = lock(&self.state);
        st.queued
            .iter()
            .chain(st.leased.values())
            .any(|q| q.job.tenant() == tenant)
    }
}
