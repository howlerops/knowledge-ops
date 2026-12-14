//! The job queue contract and an in-memory FIFO implementation.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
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
    /// Queues the ingest of a file's sources a few at a time (spec 0216): `Ingest` of the
    /// sources from `from` on, at most [`crate::FILE_INGEST_BATCH`] of them, then this job again
    /// for the rest, at the back of the queue. A long transcript's claims are then extracted in
    /// small turns of the lane, with other work in between. Carries no text. A file erased or
    /// taken out of the company's knowledge since ends the chain.
    IngestFile {
        tenant: TenantId,
        item: ItemId,
        from: usize,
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
    /// Rebuilds the packs the tenant's saves made stale since `after` (spec 0164, ADR 0018).
    /// A save's job no longer rebuilds them; it makes sure one of these is waiting for the
    /// tenant. `after` is the head of `main` before the first save this job covers, so the job
    /// reads the log from there to the head and refreshes every pack those commits made stale,
    /// once, however many saves they came from. It is the "covered up to" record: it lives in
    /// the queue row, so it survives a restart, and a retry (or a successor, after the third
    /// failure) carries it unchanged. `due` is when it may first run: the queue holds the job
    /// until then (`Job::not_before`). Carries no text. Idempotent.
    ///
    /// `generation` counts the backed-off successors of a refresh the model could not finish: 0
    /// for one a save made, +1 for each successor (spec 0164, review). It defaults to 0 so a job
    /// queued before it existed still decodes. A successor is a different kind word
    /// (`pack_refresh_retry`), so a save's own `enqueue_once` never finds it waiting and is not
    /// held behind its back-off.
    PackRefresh {
        tenant: TenantId,
        after: CommitId,
        due: DateTime<Utc>,
        #[serde(default)]
        generation: u32,
    },
    /// One batch of the tenant's conflict re-check pass (spec 0199): the next few statements
    /// after the stored cursor are put through conflict detection, the cursor moves on, and the
    /// job queues the next batch behind whatever else is waiting (so a save never waits for more
    /// than one batch). Carries the pass id only; the cursor, the counters and the ceiling on
    /// model calls are in the graph, so a job queued twice or left over from an earlier pass
    /// does nothing. Idempotent.
    RecheckConflicts {
        tenant: TenantId,
        pass: uuid::Uuid,
    },
}

/// What [`JobQueue::enqueue_once`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enqueued {
    /// The job was queued under this id.
    Added(u64),
    /// A job of the same tenant and kind was already waiting (not leased): this id. Nothing
    /// was queued and the waiting job was not changed.
    AlreadyWaiting(u64),
}

impl Enqueued {
    pub fn id(&self) -> u64 {
        match self {
            Enqueued::Added(id) | Enqueued::AlreadyWaiting(id) => *id,
        }
    }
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
            Job::IngestFile { .. } => "ingest_file",
            Job::InterviewWork { .. } => "interview_work",
            Job::PurgeErased { .. } => "purge_erased",
            Job::RecheckConflicts { .. } => "recheck_conflicts",
            Job::PackRefresh { generation: 0, .. } => "pack_refresh",
            Job::PackRefresh { .. } => "pack_refresh_retry",
        }
    }

    /// The time before which a queue must not hand the job out, if it has one (spec 0164):
    /// the queue is given the job and reads this, so a job and its time never come apart.
    /// Only [`Job::PackRefresh`] waits; every other job is ready when queued.
    pub fn not_before(&self) -> Option<DateTime<Utc>> {
        match self {
            Job::PackRefresh { due, .. } => Some(*due),
            _ => None,
        }
    }

    /// A pack refresh, a save's or a back-off successor (spec 0168): the jobs a queue leases
    /// ahead of older jobs of their tenant once their time has come.
    pub fn is_pack_refresh(&self) -> bool {
        matches!(self, Job::PackRefresh { .. })
    }

    /// An erasure job (`Settle`, `PurgeErased`): a due pack refresh is never leased before one
    /// that was queued earlier (spec 0168).
    pub fn is_erasure(&self) -> bool {
        matches!(self, Job::Settle { .. } | Job::PurgeErased { .. })
    }

    /// Whether the job is held back at `now` (it has a time and it has not come).
    pub fn is_held_at(&self, now: DateTime<Utc>) -> bool {
        self.not_before().is_some_and(|due| due > now)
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
            | Job::IngestFile { tenant, .. }
            | Job::InterviewWork { tenant, .. }
            | Job::PurgeErased { tenant }
            | Job::RecheckConflicts { tenant, .. }
            | Job::PackRefresh { tenant, .. } => *tenant,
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
    /// Queues `job` unless a job of the same tenant and [`Job::kind`] is already waiting, that
    /// is queued and not leased (spec 0164: one pending pack refresh per tenant). A job under
    /// lease does not count: work that arrives while it runs gets a job of its own. The check
    /// and the insert are one step for every process that shares the queue. The default queues
    /// the job every time (a queue that cannot look), which costs a repeated job, never a lost
    /// one.
    async fn enqueue_once(&self, job: Job) -> Result<Enqueued, QueueError> {
        self.enqueue(job).await.map(Enqueued::Added)
    }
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
    /// [`JobQueue::next_for`] at the worker's clock (spec 0164): a job with a time
    /// ([`Job::not_before`]) after `now` is not leased and does not stand in front of the jobs
    /// behind it. `next_for` and `next` judge by the queue's own clock instead. The default
    /// is `next_for`, for a queue that cannot hold a job back: such a queue runs a delayed job
    /// as soon as it is queued (correct, only early).
    async fn next_for_at(&self, tenants: &[TenantId], now: DateTime<Utc>) -> Option<QueuedJob> {
        let _ = now;
        self.next_for(tenants).await
    }
    /// Leases the oldest queued job of one of `tenants` for the tenant's lane (spec 0180): like
    /// [`JobQueue::next_for_at`], except that it never hands out a pack refresh (those go
    /// through [`JobQueue::next_refresh_for_at`] and run beside the lane) and that an erasure
    /// job ([`Job::is_erasure`]) is not leased while a refresh of its tenant is leased: it waits,
    /// and so do the tenant's jobs queued behind it, which keep their order. Other tenants' jobs
    /// are not held back. Default: `next_for_at`, for a queue without these rules; the worker
    /// then meets refreshes here, runs each beside the lane one at a time in this process, and
    /// makes an erasing job wait for the refresh in the process.
    async fn next_lane_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        self.next_for_at(tenants, now).await
    }
    /// Leases the oldest pack refresh ([`Job::is_pack_refresh`]) of one of `tenants` whose time
    /// has come at `now`, and no other job (spec 0180). The caller runs it beside the tenant's
    /// lane, so the tenant need not be idle: this is how a due refresh is started while the
    /// lane is busy. The refresh rules hold between this method and
    /// [`JobQueue::next_lane_for_at`]; the older `next`, `next_for` and `next_for_at` keep
    /// their first-in-first-out order and the promotion of spec 0168 and apply none of them:
    ///
    /// - at most one refresh (either kind word) of a tenant is leased at a time: none is handed
    ///   out while another is leased (for a queue whose leases expire: and has not expired);
    /// - a refresh and an erasure job of one tenant are never leased at the same time, either
    ///   way round (this method leases no refresh while an erasure job of the tenant is leased;
    ///   `next_lane_for_at` leases no erasure job while a refresh is);
    /// - a refresh is not leased while an erasure job of its tenant was queued before it
    ///   (spec 0168).
    ///
    /// Default: none, for a queue that cannot (its refreshes come through `next_for_at`).
    async fn next_refresh_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        let _ = (tenants, now);
        None
    }
    /// [`JobQueue::has_unfinished`], without the jobs that are held back until after `now`
    /// (spec 0164): a pack refresh that is only waiting for its time is not work in progress,
    /// so a save is not reported as still being worked on because of it. The default is
    /// `has_unfinished`.
    async fn has_unfinished_due(&self, tenant: TenantId, now: DateTime<Utc>) -> bool {
        let _ = now;
        self.has_unfinished(tenant).await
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

    /// Leases the oldest queued job that is not held back at `now` (and, with `tenants`, is
    /// one of theirs). A held job keeps its place and does not stand in front of the others.
    fn next_for_at_inner(
        &self,
        tenants: Option<&[TenantId]>,
        now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        let mut st = lock(&self.state);
        let first = st.queued.iter().position(|j| {
            !j.job.is_held_at(now) && tenants.is_none_or(|t| t.contains(&j.job.tenant()))
        })?;
        let at = promoted_refresh(&st.queued, first, now).unwrap_or(first);
        let job = st.queued.remove(at)?;
        st.leased.insert(job.id, job.clone());
        Some(job)
    }

    /// [`JobQueue::next_lane_for_at`]: the oldest queued job of `tenants` that is not a pack
    /// refresh, passing over an erasure job while a refresh of its tenant is leased, and with it
    /// the jobs of that tenant queued behind it (the tenant's lane jobs keep their order).
    fn next_lane_inner(&self, tenants: &[TenantId]) -> Option<QueuedJob> {
        let mut st = lock(&self.state);
        let running = Running::of(&st);
        let mut barred: BTreeSet<TenantId> = BTreeSet::new();
        let mut found = None;
        for (at, j) in st.queued.iter().enumerate() {
            let tenant = j.job.tenant();
            if j.job.is_pack_refresh() || !tenants.contains(&tenant) || barred.contains(&tenant) {
                continue;
            }
            if j.job.is_erasure() && running.refresh.contains(&tenant) {
                barred.insert(tenant);
                continue;
            }
            found = Some(at);
            break;
        }
        let job = st.queued.remove(found?)?;
        st.leased.insert(job.id, job.clone());
        Some(job)
    }

    /// [`JobQueue::next_refresh_for_at`].
    fn next_refresh_inner(&self, tenants: &[TenantId], now: DateTime<Utc>) -> Option<QueuedJob> {
        let mut st = lock(&self.state);
        let running = Running::of(&st);
        let mut erasure_ahead: BTreeSet<TenantId> = BTreeSet::new();
        let mut found = None;
        for (at, j) in st.queued.iter().enumerate() {
            let tenant = j.job.tenant();
            if j.job.is_erasure() {
                erasure_ahead.insert(tenant);
            } else if j.job.is_pack_refresh()
                && !j.job.is_held_at(now)
                && tenants.contains(&tenant)
                && !running.refresh.contains(&tenant)
                && !running.erasure.contains(&tenant)
                && !erasure_ahead.contains(&tenant)
            {
                found = Some(at);
                break;
            }
        }
        let job = st.queued.remove(found?)?;
        st.leased.insert(job.id, job.clone());
        Some(job)
    }
}

/// The tenants that have a refresh, and the tenants that have an erasure job, under lease.
struct Running {
    refresh: BTreeSet<TenantId>,
    erasure: BTreeSet<TenantId>,
}

impl Running {
    fn of(st: &State) -> Self {
        let tenants = |keep: fn(&Job) -> bool| {
            st.leased
                .values()
                .filter(|q| keep(&q.job))
                .map(|q| q.job.tenant())
                .collect()
        };
        Self {
            refresh: tenants(Job::is_pack_refresh),
            erasure: tenants(Job::is_erasure),
        }
    }
}

/// The place of a pack refresh that goes before the job at `first` (spec 0168), if one does.
///
/// `first` is the oldest job that could be leased. When its tenant has a `PackRefresh` queued
/// whose time has come, that refresh is leased instead: a pack is then as late as the delay and
/// one run, not as late as the backlog. The walk stops at the first erasure job (`Settle`,
/// `PurgeErased`) of the tenant, `first` itself included: a refresh never passes an erasure
/// job queued before it, so erasure jobs keep their place and the refresh runs after them.
/// Other tenants' jobs are not looked at, and `first` is still the job of the tenant that would
/// have been served, so their order is unchanged.
fn promoted_refresh(
    queued: &VecDeque<QueuedJob>,
    first: usize,
    now: DateTime<Utc>,
) -> Option<usize> {
    let tenant = queued.get(first)?.job.tenant();
    for (at, q) in queued.iter().enumerate().skip(first) {
        if q.job.tenant() != tenant {
            continue;
        }
        if q.job.is_erasure() {
            return None;
        }
        if q.job.is_pack_refresh() && !q.job.is_held_at(now) {
            return Some(at);
        }
    }
    None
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

    async fn enqueue_once(&self, job: Job) -> Result<Enqueued, QueueError> {
        let mut st = lock(&self.state);
        let (tenant, kind) = (job.tenant(), job.kind());
        if let Some(waiting) = st
            .queued
            .iter()
            .find(|q| q.job.tenant() == tenant && q.job.kind() == kind)
        {
            return Ok(Enqueued::AlreadyWaiting(waiting.id));
        }
        st.last_id += 1;
        let id = st.last_id;
        st.queued.push_back(QueuedJob {
            id,
            job,
            attempts: 0,
        });
        Ok(Enqueued::Added(id))
    }

    async fn next(&self) -> Option<QueuedJob> {
        self.next_for_at_inner(None, Utc::now())
    }

    async fn next_for(&self, tenants: &[TenantId]) -> Option<QueuedJob> {
        self.next_for_at_inner(Some(tenants), Utc::now())
    }

    async fn next_for_at(&self, tenants: &[TenantId], now: DateTime<Utc>) -> Option<QueuedJob> {
        self.next_for_at_inner(Some(tenants), now)
    }

    async fn next_refresh_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        self.next_refresh_inner(tenants, now)
    }

    async fn next_lane_for_at(
        &self,
        tenants: &[TenantId],
        _now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        // Only refreshes have a time, and the lane never takes one.
        self.next_lane_inner(tenants)
    }

    async fn has_unfinished_due(&self, tenant: TenantId, now: DateTime<Utc>) -> bool {
        let st = lock(&self.state);
        st.queued
            .iter()
            .filter(|q| !q.job.is_held_at(now))
            .chain(st.leased.values())
            .any(|q| q.job.tenant() == tenant)
    }

    async fn take_waiting(
        &self,
        tenant: TenantId,
        max: usize,
        pick: &(dyn for<'j> Fn(&'j Job) -> bool + Send + Sync),
    ) -> Vec<QueuedJob> {
        let mut st = lock(&self.state);
        // An erasure job does not start beside a refresh of its tenant (spec 0180).
        let refreshing = Running::of(&st).refresh.contains(&tenant);
        let mut taken = Vec::new();
        let mut rest = VecDeque::with_capacity(st.queued.len());
        while let Some(job) = st.queued.pop_front() {
            // A job with a time is never run in a group: it waits for its own turn.
            if taken.len() < max
                && job.job.tenant() == tenant
                && job.job.not_before().is_none()
                && !(refreshing && job.job.is_erasure())
                && pick(&job.job)
            {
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
