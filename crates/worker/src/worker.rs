//! The job runner.

use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ko_chat::ChatError;
use ko_control::Metric;
use ko_files::{FilesError, Placement};
use ko_kernel::{BranchName, Cause, ClaimId, NodeId, PackTarget, TenantCtx, TenantId};
use ko_packs::PackKey;
use ko_skills::{SkillError, TriggerEvent};
use ko_store::{Commit, Ref};

use crate::error::RuntimeError;
use crate::queue::{Job, JobQueue, MAX_ATTEMPTS, QueuedJob};
use crate::runtime::{Runtime, SyncSummary, record};
use crate::tenant::TenantRuntime;

mod beside;
mod recheck;
mod staged;

/// How many recent commits are inspected for graph events after a job.
const EVENT_SCAN: usize = 500;
/// Popular subjects whose packs a tick keeps fresh.
const POPULAR_ON_TICK: usize = 20;
/// Popularity ranks used to order a pack refresh.
const POPULAR_FOR_REFRESH: usize = 500;
/// A popular subject's Node pack older than this is rebuilt on a tick.
const PACK_MAX_AGE_HOURS: i64 = 24;

/// The most sources of one file an `Ingest` job is queued with (spec 0216): a long transcript's
/// claims are extracted a few sources per turn of the lane, with other work in between
/// ([`Job::IngestFile`]).
pub const FILE_INGEST_BATCH: usize = 4;

/// How often a drain that has nothing for the lane looks at the queue again while work beside
/// the lane (a file read, a pack refresh) is still running (spec 0216).
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(250);

/// What a file whose reading failed for good says in the Vault (spec 0216).
const EXTRACT_DEAD_REASON: &str = "reading this file failed; upload it again";

/// Jobs of one kind waiting for one tenant that this process does not serve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unserved {
    pub tenant: TenantId,
    /// [`Job::kind`]: a fixed word, never content.
    pub kind: &'static str,
    pub count: usize,
}

/// What one [`Worker::drain`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drain {
    /// Jobs run.
    pub ran: usize,
    /// Queued jobs this process left alone, by tenant and kind.
    pub left: Vec<Unserved>,
}

/// A leased job's claim on the queue: when the runner is dropped before it has told the
/// queue how the job ended (`done` or `failed`), the job is given back (`JobQueue::abandon`)
/// instead of staying leased for ever.
///
/// While the lease is held, a queue whose leases expire (`JobQueue::heartbeat_every`) is told
/// every period that the job is still being worked on (`JobQueue::heartbeat`), so a long job
/// keeps its lease and only a job whose process died becomes leasable again (spec 0111). The
/// heartbeat stops with `settle` or with the drop.
struct Lease {
    queue: Arc<dyn JobQueue>,
    id: u64,
    settled: bool,
    beat: Option<tokio::task::JoinHandle<()>>,
}

impl Lease {
    fn new(queue: &Arc<dyn JobQueue>, id: u64) -> Self {
        let beat = queue.heartbeat_every().map(|every| {
            let queue = queue.clone();
            tokio::spawn(async move {
                let mut ticks =
                    tokio::time::interval(every.max(std::time::Duration::from_millis(1)));
                ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                // The lease was just taken: the first beat is one period away.
                ticks.tick().await;
                loop {
                    ticks.tick().await;
                    queue.heartbeat(id).await;
                }
            })
        });
        Self {
            queue: queue.clone(),
            id,
            settled: false,
            beat,
        }
    }

    fn stop_beat(&mut self) {
        if let Some(beat) = self.beat.take() {
            beat.abort();
        }
    }

    /// The queue has been told how the job ended.
    fn settle(&mut self) {
        self.settled = true;
        self.stop_beat();
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.stop_beat();
        if !self.settled {
            self.queue.abandon(self.id);
        }
    }
}

/// The most sources one coalesced `Ingest` job holds (spec 0110).
///
/// Why 20: extraction already packs short sources into one request of about 1,800 characters,
/// so twenty one-line saves cost one extraction request and one extraction commit instead of
/// twenty; the claims, belief, conflict and pack steps then run once for all of them. More would
/// save little more (a window is full at that size, and every added source makes a failed
/// combined attempt, which is run again one by one, more expensive) and a bigger group holds
/// the tenant's lane longer, which delays an interview or a settle queued behind it.
pub const MAX_COALESCED_SOURCES: usize = 20;

/// The most waiting `Remember` jobs of one tenant that run their model calls together
/// (spec 0162).
///
/// Why 8: it is the number of places the model limiter has by default
/// (`RetryPolicy::max_concurrency`), and a background call may use all of them while no ask
/// waits, so a group of 8 is one wave of calls: the group takes about one call time instead of
/// eight. More would not run sooner (the extra calls would wait in the limiter's background
/// queue, which is where the limiter wants them: it, not a second cap here, decides how many
/// are in flight, and when asks wait it gives background a quarter of the places, 2 of 8, so a
/// group then takes longer but never starves them), and it would hold the tenant's lane longer,
/// delaying an ingest or an interview queued behind it. Fewer leaves places unused.
pub const MAX_REMEMBER_GROUP: usize = 8;

/// Who may see a source: exactly what two sources must share to be extracted in one request
/// (spec 0111). Both parts are read from the source's own node on `main`: `scopes` is its
/// scope ids and `labels` its label set. A scope id fixes the scope's kind and owner (the
/// tenant, one team, one person's profile or private scope, a chat thread's people), so equal
/// ids mean the same owner kind and the same owner; nothing is compared that two readers could
/// not both see. The author is not compared: two people saving into the same scope with the
/// same labels are readable by the same people.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Visibility {
    scopes: BTreeSet<ko_kernel::ScopeId>,
    labels: ko_kernel::LabelSet,
}

/// A job this runner has leased, with the claim that gives it back if the runner is dropped.
struct Held {
    id: u64,
    job: Job,
    attempts: u32,
    lease: Lease,
}

impl Held {
    fn new(queue: &Arc<dyn JobQueue>, queued: QueuedJob) -> Self {
        let QueuedJob { id, job, attempts } = queued;
        Self {
            id,
            job,
            attempts,
            lease: Lease::new(queue, id),
        }
    }
}

/// The jobs one run holds. Dropped (a cancelled run) youngest first, so that each given-back
/// job goes to the front of the queue and the oldest ends up first again.
struct Group(Vec<Held>);

impl std::ops::Deref for Group {
    type Target = Vec<Held>;
    fn deref(&self) -> &Vec<Held> {
        &self.0
    }
}

impl std::ops::DerefMut for Group {
    fn deref_mut(&mut self) -> &mut Vec<Held> {
        &mut self.0
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        while let Some(job) = self.0.pop() {
            drop(job);
        }
    }
}

/// A pack refresh this runner has leased, with the tenant's refresh slot (spec 0180). It does
/// not hold the tenant's lane. Dropped before it has told the queue how the job ended (a
/// cancelled drain), the lease is given back like any other (`Held`), and the slot is freed.
struct RefreshRun {
    held: Held,
    _slot: tokio::sync::OwnedMutexGuard<()>,
}

/// What one look at the lane did (`Worker::run_lane_once`).
enum Lane<'a> {
    /// No lane job was ready for a tenant whose lane is free.
    Idle,
    /// A lane job ran to its end.
    Ran,
    /// The queue handed out a pack refresh through its ordinary lease (one that cannot lease
    /// them separately, `JobQueue::next_refresh_for_at`): the caller runs it beside the lane.
    Refresh(RefreshRun),
    /// An ingest group committed its extraction and let go of the lane (spec 0192, ADR 0020);
    /// the rest of it, its conflict checks and its commit phase, is this future. The caller runs
    /// it beside the next lane job (`run_until_idle`) or to its end (`run_once`).
    Detached(std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>>),
}

/// The pack refreshes one drain pass has started and not seen end (spec 0180).
///
/// They are futures of the drain's own task, polled together with whatever the drain waits for
/// (a lease, a lane job), not spawned tasks: the drain's future owns them, so dropping it drops
/// each one, and a dropped refresh gives its job back to the queue at once (`Held`), as any
/// job of a cancelled run does. Model-call markers that live in task locals (`ko_models::
/// background`, the read scopes) are set around each future's own polls only, so a refresh and
/// a lane job in one task do not see each other's.
#[derive(Default)]
struct Beside<'a> {
    running: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>>>,
}

impl<'a> Beside<'a> {
    fn start(&mut self, refresh: impl std::future::Future<Output = ()> + Send + 'a) {
        self.running.push(Box::pin(refresh));
    }

    fn is_empty(&self) -> bool {
        self.running.is_empty()
    }

    /// Advances every refresh as far as it can go; those that ended are dropped.
    fn advance(&mut self, cx: &mut std::task::Context<'_>) {
        self.running
            .retain_mut(|r| r.as_mut().poll(cx).is_pending());
    }

    /// Waits for `fut` while the refreshes make progress.
    async fn with<T>(&mut self, fut: impl std::future::Future<Output = T>) -> T {
        let mut fut = std::pin::pin!(fut);
        std::future::poll_fn(|cx| {
            self.advance(cx);
            fut.as_mut().poll(cx)
        })
        .await
    }

    /// Waits until at least one future beside the lane has ended (there must be one), or
    /// `at_most` has passed: a file read beside the lane may take an hour, and the jobs queued
    /// meanwhile must not wait for it (spec 0216).
    async fn one_ends_within(&mut self, at_most: std::time::Duration) {
        let before = self.running.len();
        let mut timer = std::pin::pin!(tokio::time::sleep(at_most));
        std::future::poll_fn(|cx| {
            self.advance(cx);
            if self.running.len() < before || timer.as_mut().poll(cx).is_ready() {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await
    }
}

/// The lane of a tenant, and for an erasing job its refresh slot as well (taken first): both
/// are given up together.
struct Entered {
    _lane: crate::runtime::LaneHold,
    _slot: Option<tokio::sync::OwnedMutexGuard<()>>,
}

/// A monotonic clock for the length of a drain pass (spec 0170): the time since some fixed
/// moment, never going back. Only differences are used.
pub type PassClock = Arc<dyn Fn() -> std::time::Duration + Send + Sync>;

/// The clock of a real process: time on the monotonic clock since it was made.
pub fn monotonic_clock() -> PassClock {
    let origin = std::time::Instant::now();
    Arc::new(move || origin.elapsed())
}

/// Runs queued jobs against the runtime.
pub struct Worker {
    runtime: Runtime,
    max_coalesced: Option<usize>,
    max_remember: usize,
    read_scopes: bool,
    clock: Option<PassClock>,
}

impl Worker {
    pub fn new(runtime: Runtime) -> Self {
        Self {
            runtime,
            max_coalesced: None,
            max_remember: MAX_REMEMBER_GROUP,
            read_scopes: true,
            clock: None,
        }
    }

    /// Lets time pass inside one drain pass (spec 0170). [`Worker::run_until_idle`] is given one
    /// `now` when a pass starts; a backlog can take a minute, and a job that falls due during it
    /// (a pack refresh queued by the pass's own first job, due one delay later) is never due at
    /// that `now`. With a clock, each lease and each job of the pass sees `now` plus the time the
    /// clock says has passed since the pass began, so such a job is leased next once it is due.
    /// Without one (the default) every lease of a pass sees the `now` it was given, which is what
    /// tests that fix the time rely on. The server uses [`monotonic_clock`]; a test may pass a
    /// clock that advances by itself, so nothing sleeps.
    pub fn with_pass_clock(mut self, clock: PassClock) -> Self {
        self.clock = Some(clock);
        self
    }

    /// The most waiting `Remember` jobs of one tenant that run together as a group (spec 0162;
    /// [`MAX_REMEMBER_GROUP`] by default). 1 runs every `Remember` job alone, as before.
    pub fn with_max_remember_group(mut self, jobs: usize) -> Self {
        self.max_remember = jobs.max(1);
        self
    }

    /// Whether each attempt of a job runs in a read scope (`ko_store::job_reads`, spec 0155):
    /// a question the job puts to the store twice is asked once. On by default; `false` is for
    /// measuring the cost of the repeats and for switching the memory off in an incident.
    pub fn with_read_scopes(mut self, on: bool) -> Self {
        self.read_scopes = on;
        self
    }

    /// The most sources of one tenant's waiting `Ingest` jobs that are ingested as one job
    /// ([`MAX_COALESCED_SOURCES`] is the value to use). Overrides the runtime's
    /// `with_ingest_coalescing`, whose default is 1: coalescing off, every job runs alone.
    pub fn with_max_coalesced(mut self, sources: usize) -> Self {
        self.max_coalesced = Some(sources.max(1));
        self
    }

    /// Runs one job of a tenant this process serves, if any is ready. Returns whether a job
    /// was taken. A job of a tenant whose graph this process does not hold is not touched.
    ///
    /// One lane job of a tenant runs at a time in this process (its lane), whatever number of
    /// drains are running; jobs of different tenants run in parallel. A job whose tenant is
    /// busy is left queued for the drain that holds the lane: that drain looks again when its
    /// job ends, so no job is stranded. A queue that cannot filter by tenant may hand out a
    /// job of a busy tenant; the job then waits its turn in the lane.
    ///
    /// A job that fails only because another writer moved the head is run again at once
    /// against the new head and is not a failure (see [`crate::JobRetry`]). Any other failure
    /// goes back to the queue after a delay, and the third dead-letters it, logged at error
    /// with the tenant and the job's kind.
    ///
    /// Coalescing (spec 0110, off unless the runtime or the worker sets a limit above 1): an
    /// `Ingest` that has not failed before takes the other waiting
    /// `Ingest` jobs of its tenant with an equal cause, up to `max_coalesced` sources in all
    /// (`JobQueue::take_waiting`), and runs their sources as one job. All of them are `done`
    /// when it succeeds. When it fails (anything but a lost head race, which is run again),
    /// nothing is failed on its account: each job is run alone in queue order, and ends or
    /// fails under the rules above, so one bad source never dead-letters the others. Jobs that
    /// already failed once are never coalesced, so a bad source cannot spoil a group again.
    ///
    /// A pack refresh does not take the lane (spec 0180, ADR 0019): a due one is leased first,
    /// even when its tenant's lane is busy, and runs to its end here, so a call that finds one
    /// returns when it is concluded. At most one refresh of a tenant runs at a time, in this
    /// process and across processes; one does not run beside a job that erases or purges
    /// ([`Job::is_erasure`]), nor such a job beside one. [`Worker::run_until_idle`] runs the
    /// refreshes beside the lane jobs it takes; `run_once` is one job at a time.
    pub async fn run_once(&self, now: DateTime<Utc>) -> bool {
        // The jobs' futures are large: on the heap, one at a time, not side by side in this one.
        if let Some(run) = self.lease_refresh(now).await {
            Box::pin(self.run_refresh(run, now)).await;
            return true;
        }
        match Box::pin(self.run_lane_once(now)).await {
            Lane::Idle => false,
            Lane::Ran => true,
            Lane::Refresh(run) => {
                Box::pin(self.run_refresh(run, now)).await;
                true
            }
            Lane::Detached(rest) => {
                rest.await;
                true
            }
        }
    }

    /// Leases the oldest due pack refresh of a tenant that has none running in this process,
    /// whatever its lane is doing (spec 0180). The slots are taken before the queue is asked, so
    /// a second drain of this process never leases a second refresh of a tenant; the queue holds
    /// the same rule for other processes.
    async fn lease_refresh(&self, now: DateTime<Utc>) -> Option<RefreshRun> {
        let queue = self.runtime.queue().clone();
        let lanes = self.runtime.lanes();
        let mut slots = BTreeMap::new();
        for tenant in self.runtime.served_tenants().await {
            if let Some(slot) = lanes.try_slot(tenant) {
                slots.insert(tenant, slot);
            }
        }
        let tenants: Vec<TenantId> = slots.keys().copied().collect();
        if tenants.is_empty() {
            return None;
        }
        let leased = queue.next_refresh_for_at(&tenants, now).await?;
        let tenant = leased.job.tenant();
        // From here on a dropped future gives the job back (spec 0105). A queue that handed out
        // something else, or a tenant that was not asked for, has it given back by the drop.
        let held = Held::new(&queue, leased);
        if !held.job.is_pack_refresh() {
            return None;
        }
        let slot = slots.remove(&tenant)?;
        Some(RefreshRun { held, _slot: slot })
    }

    /// Runs a leased refresh to its end and tells the queue how it ended. No lane is held; the
    /// slot is, until the queue knows (a failed refresh waits out its back-off with its lease
    /// and its slot, as a lane job waits with its lease).
    async fn run_refresh(&self, mut run: RefreshRun, now: DateTime<Utc>) {
        let outcome = self.run_in_lane(&run.held.job, now).await;
        self.conclude(&mut run.held, outcome, now).await;
    }

    /// One job through the tenant's lane (see [`Worker::run_once`] for the rules).
    async fn run_lane_once(&self, now: DateTime<Utc>) -> Lane<'_> {
        let queue = self.runtime.queue().clone();
        let lanes = self.runtime.lanes();
        let served = self.runtime.served_tenants().await;
        let staging = self.stages_ingest();
        let in_flight = self.runtime.model_phase_in_flight();
        // A tenant whose lane is free but whose ingest groups are all extracting, or all in their
        // second stage, waits for one to move on (specs 0192, 0225): a group is as big as the queue
        // is when it is taken.
        let idle: Vec<TenantId> = served
            .iter()
            .copied()
            .filter(|t| {
                lanes.is_free(*t)
                    && (!staging
                        || (lanes.in_flight(*t) < in_flight && lanes.extracting(*t) < in_flight))
            })
            .collect();
        if idle.is_empty() && !served.is_empty() {
            // Every served tenant has a job running: that drain takes the next one.
            return Lane::Idle;
        }
        let Some(first) = queue.next_lane_for_at(&idle, now).await else {
            return Lane::Idle;
        };
        let tenant = first.job.tenant();
        let erasing = first.job.is_erasure();
        // From here on a dropped future gives the job back (spec 0105).
        let mut held = Group(vec![Held::new(&queue, first)]);
        if matches!(held[0].job, Job::ExtractFile { .. }) {
            // A file is read beside the lane (spec 0216, ADR 0020): only its quick write takes
            // the lane, so a long video or recording does not hold up the tenant's other work.
            let Some(held) = held.0.pop() else {
                return Lane::Idle;
            };
            return Lane::Detached(Box::pin(self.run_extract(held, now)));
        }
        if held[0].job.is_pack_refresh() {
            // The queue's ordinary lease handed out a refresh: it runs beside the lane.
            let slot = lanes.slot(tenant).await;
            let Some(held) = held.0.pop() else {
                return Lane::Idle;
            };
            return Lane::Refresh(RefreshRun { held, _slot: slot });
        }
        // An erasing job waits for a refresh of its tenant that runs in this process (the slot),
        // before it takes the lane, so it never holds the lane while it waits.
        let slot = if erasing {
            Some(lanes.slot(tenant).await)
        } else {
            None
        };
        let lane = Entered {
            _lane: lanes.hold(tenant, "job").await,
            _slot: slot,
        };
        self.join_waiting(&queue, tenant, &mut held).await;
        self.join_remember(&queue, tenant, &mut held).await;

        if matches!(
            held.first(),
            Some(Held {
                job: Job::Remember { .. },
                ..
            })
        ) && held.len() > 1
        {
            // Several `Remember` jobs of one tenant: their model calls run together. A job
            // whose turn fails ends alone (the queue's rules); the others are done.
            let outcomes = self.run_remember_group(&held, now).await;
            drop(lane);
            for (job, outcome) in held.iter_mut().zip(outcomes) {
                self.conclude(job, outcome, now).await;
            }
            return Lane::Ran;
        }

        if staging && !erasing && held.len() == 1 && Self::runs_beside(&held[0].job) {
            // A correction's checks, a re-check batch or interview work: their model calls
            // beside the lane too (spec 0226).
            return self.run_beside(held, lane, now).await;
        }

        if staging
            && !erasing
            && matches!(
                held.first(),
                Some(Held {
                    job: Job::Ingest { .. },
                    ..
                })
            )
        {
            // Extraction on the lane, the conflict checks beside it (spec 0192).
            return self.run_staged(held, lane, now).await;
        }

        if let [only] = held.as_mut_slice() {
            let outcome = self.run_in_lane(&only.job, now).await;
            drop(lane);
            self.conclude(only, outcome, now).await;
            return Lane::Ran;
        }

        // Several `Ingest` jobs of one tenant and cause: their sources, once.
        let combined = combine(&held);
        let outcome = self.run_in_lane(&combined, now).await;
        match outcome {
            Ok(()) => {
                drop(lane);
                for job in held.iter_mut() {
                    self.conclude(job, Ok(()), now).await;
                }
            }
            Err(e) => {
                // Nothing is known about which source is at fault, and no job has failed yet:
                // run each alone (idempotent, so what the group committed is not written twice).
                tracing::warn!(
                    %tenant,
                    jobs = held.len(),
                    error = %e,
                    "combined ingest failed; running its jobs one by one"
                );
                let mut failed = Vec::new();
                for (i, job) in held.iter_mut().enumerate() {
                    match self.run_in_lane(&job.job, now).await {
                        Ok(()) => self.conclude(job, Ok(()), now).await,
                        Err(e) => failed.push((i, e)),
                    }
                }
                // Waits and dead-letters happen outside the lane, as for a single job.
                drop(lane);
                for (i, e) in failed {
                    self.conclude(&mut held[i], Err(e), now).await;
                }
            }
        }
        Lane::Ran
    }

    /// Reads a leased `ExtractFile` beside the lane, then tells the queue how it ended (spec
    /// 0216). At most [`crate::runtime::MAX_EXTRACT_READS`] run at once in a process; the lease
    /// is kept (and beats) while one waits for its turn.
    async fn run_extract(&self, mut held: Held, now: DateTime<Utc>) {
        let outcome = {
            let _slot = self.runtime.extract_reads().clone().acquire_owned().await;
            let Job::ExtractFile { tenant, item } = held.job else {
                return;
            };
            let key = (tenant, item);
            self.runtime
                .files_reading()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key);
            let attempt = Box::pin(self.extract_file(tenant, item, now, true));
            let outcome = ko_models::background(self.runtime.with_kept_scope(attempt)).await;
            self.runtime
                .files_reading()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            outcome
        };
        self.conclude(&mut held, outcome, now).await;
    }

    /// Marks a file whose reading job was dead-lettered as failed (spec 0216).
    async fn give_up_file(&self, tenant: TenantId, item: ko_files::ItemId) {
        if let Ok(rt) = self.runtime.tenant(tenant).await
            && let Ok(files) = rt.files()
            && let Err(e) = files
                .give_up(&rt.system_ctx(), item, EXTRACT_DEAD_REASON)
                .await
        {
            tracing::warn!(%tenant, error = %e, "could not mark a file as failed");
        }
    }

    /// Reads a file and records what it read (`Files::prepare_extract`, then
    /// `Files::record_extract`). With `own_lane`, the read runs without the tenant's lane and
    /// only the record takes it; without, the caller holds the lane already.
    ///
    /// A file erased while it was read gets nothing: the record reads the item again at the
    /// head it commits on, and the read's progress is sealed under the file's own key, which an
    /// erasure shreds. A read that should be tried again (a part whose transcription failed;
    /// the file counts the attempts and gives up itself) is queued again as a new job after a
    /// pause, so a long file that keeps making progress is never dead-lettered by the queue's
    /// count. Then the file's sources are queued for ingest, a few at a time.
    async fn extract_file(
        &self,
        tenant: TenantId,
        item: ko_files::ItemId,
        now: DateTime<Utc>,
        own_lane: bool,
    ) -> Result<(), RuntimeError> {
        let _ = now;
        let rt = self.runtime.tenant(tenant).await?;
        let sys = rt.system_ctx();
        let files = rt.files()?;
        let gone = |e: &FilesError| matches!(e, FilesError::UnknownItem(_));
        let prepared = match files.prepare_extract(&sys, item).await {
            Ok(p) => p,
            Err(e) if gone(&e) => {
                tracing::info!(%tenant, "extract skipped: the file is gone");
                return Ok(());
            }
            Err(e) => {
                // Erased while it was read (its chunks or its key went): nothing to do.
                if matches!(files.get(&sys, item).await, Err(FilesError::UnknownItem(_))) {
                    tracing::info!(%tenant, "extract stopped: the file was erased");
                    return Ok(());
                }
                return Err(e.into());
            }
        };
        let lane = if own_lane {
            Some(self.runtime.lanes().hold(tenant, "extract").await)
        } else {
            None
        };
        let before = head(&rt, &sys).await?;
        let recorded = files.record_extract(&sys, &prepared).await;
        rt.index_since(&before).await;
        let extracted = match recorded {
            Ok(e) => e,
            Err(e) if gone(&e) => {
                tracing::info!(%tenant, "extract dropped: the file was erased while it was read");
                return Ok(());
            }
            Err(FilesError::Transcription) => {
                drop(lane);
                // Not a failure of this job: the file keeps its own count of attempts.
                self.runtime.job_retry().wait(1).await;
                self.runtime
                    .queue()
                    .enqueue(Job::ExtractFile { tenant, item })
                    .await?;
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        drop(lane);
        let item = extracted.item;
        if extracted.written && item.placement.is_ingested() && !item.sources.is_empty() {
            queue_file_ingest(self.runtime.queue(), tenant, &item, 0).await?;
        }
        Ok(())
    }

    /// Adds to `held` the waiting `Ingest` jobs the leader may be run with (see `run_once`).
    ///
    /// A job joins only when its sources have the same [`Visibility`] as the leader's (spec
    /// 0111), so one extraction request never holds sources that different people may see.
    /// The leader runs alone when its own visibility cannot be read, or when its sources
    /// differ among themselves; a candidate whose visibility cannot be read is given back.
    async fn join_waiting(&self, queue: &Arc<dyn JobQueue>, tenant: TenantId, held: &mut Group) {
        let Some(Held {
            job: Job::Ingest { sources, cause, .. },
            attempts: 0,
            ..
        }) = held.first()
        else {
            return;
        };
        let limit = self
            .max_coalesced
            .unwrap_or_else(|| self.runtime.ingest_coalescing());
        let mut total = sources.len();
        if limit <= total {
            return;
        }
        let cause = cause.clone();
        let Some(same) = self.visibility_of(tenant, &held[0].job).await else {
            return;
        };
        let pick = move |job: &Job| {
            matches!(job, Job::Ingest { cause: c, sources, .. }
                if *c == cause && sources.len() < limit)
        };
        // A source is at least one of the limit, so no more jobs than that can fit.
        let taken = queue.take_waiting(tenant, limit - total, &pick).await;
        // Leases first: from here on, a dropped future gives every one of them back.
        let mut taken: Vec<Held> = taken.into_iter().map(|q| Held::new(queue, q)).collect();
        let mut kept = Vec::new();
        let mut returned = Vec::new();
        for job in taken.drain(..) {
            let n = match &job.job {
                Job::Ingest { sources, .. } => sources.len(),
                _ => usize::MAX,
            };
            // A job that failed before runs alone; one that would pass the limit waits; one
            // whose sources are seen by other people than the leader's runs on its own.
            let fits = job.attempts == 0 && total.saturating_add(n) <= limit;
            if fits && self.visibility_of(tenant, &job.job).await.as_ref() == Some(&same) {
                total += n;
                kept.push(job);
            } else {
                returned.push(job);
            }
        }
        // Youngest first, so each goes to the front and the oldest ends up first again.
        for mut job in returned.into_iter().rev() {
            queue.abandon(job.id);
            job.lease.settle();
        }
        held.extend(kept);
    }

    /// Adds to `held` the waiting `Remember` jobs of the tenant, up to the group size, when the
    /// leader is a `Remember` (spec 0162). They are taken in queue order, which is the order the
    /// group handles each person's turns in.
    async fn join_remember(&self, queue: &Arc<dyn JobQueue>, tenant: TenantId, held: &mut Group) {
        if !matches!(
            held.first(),
            Some(Held {
                job: Job::Remember { .. },
                ..
            })
        ) {
            return;
        }
        let room = self.max_remember.saturating_sub(held.len());
        if room == 0 {
            return;
        }
        let pick = |job: &Job| matches!(job, Job::Remember { .. });
        let taken = queue.take_waiting(tenant, room, &pick).await;
        // Leases first: from here on, a dropped future gives every one of them back.
        held.extend(taken.into_iter().map(|q| Held::new(queue, q)));
    }

    /// Runs the `Remember` jobs of `held` (one tenant) as one group: one outcome per job, in
    /// order. A job whose turn is gone is done; one whose model call failed gets its own error
    /// and no other job is touched by it.
    ///
    /// The group runs as one attempt in the background lane and one read scope (spec 0155), like
    /// a single job. A lost head race is handled inside the write and repeats no model call, so
    /// there is no attempt to run again here.
    async fn run_remember_group(
        &self,
        held: &Group,
        now: DateTime<Utc>,
    ) -> Vec<Result<(), RuntimeError>> {
        let tenant = held[0].job.tenant();
        let turns: Vec<(ko_chat::TurnId, DateTime<Utc>)> = held
            .iter()
            .filter_map(|h| match &h.job {
                Job::Remember { turn, .. } => Some((*turn, now)),
                _ => None,
            })
            .collect();
        let rt = match self.runtime.tenant(tenant).await {
            Ok(rt) => rt,
            Err(_) => {
                // Each job meets the same failure alone, and ends under the usual rules.
                let mut outcomes = Vec::with_capacity(held.len());
                for h in held.iter() {
                    outcomes.push(self.run_in_lane(&h.job, now).await);
                }
                return outcomes;
            }
        };
        let sys = rt.system_ctx();
        let attempt = async {
            let group = rt.chat.remember_group(&sys, &turns);
            if self.read_scopes {
                ko_store::job_reads::scope(group).await
            } else {
                group.await
            }
        };
        let results = ko_models::background(self.runtime.with_kept_scope(attempt)).await;
        results
            .into_iter()
            .map(|r| match r {
                Ok(_) => Ok(()),
                // The thread was deleted before the job ran: nothing to remember.
                Err(ChatError::UnknownTurn(turn)) => {
                    tracing::info!(%turn, "remember skipped: the turn is gone");
                    Ok(())
                }
                Err(ChatError::UnknownThread(_)) => {
                    tracing::info!("remember skipped: the thread is gone");
                    Ok(())
                }
                Err(e) => Err(e.into()),
            })
            .collect()
    }

    /// The visibility shared by every source of an `Ingest` job, read from the graph's `main`
    /// without opening any content. `None` when it cannot be decided cheaply: not an
    /// `Ingest`, no sources, a source that is missing or not a `Source`, sources that differ
    /// among themselves, or any error (an inactive tenant, a store failure).
    async fn visibility_of(&self, tenant: TenantId, job: &Job) -> Option<Visibility> {
        let Job::Ingest { sources, .. } = job else {
            return None;
        };
        let rt = self.runtime.tenant(tenant).await.ok()?;
        let sys = rt.system_ctx();
        let store = rt.graph.system_store(&sys).ok()?;
        let mut shared: Option<Visibility> = None;
        for id in sources {
            let node = store
                .get_node(&sys, &Ref::main(), (*id).into())
                .await
                .ok()??;
            if node.ty.as_str() != <ko_kernel::Source as ko_kernel::KernelType>::TYPE {
                return None;
            }
            let seen = Visibility {
                scopes: node.scopes,
                labels: node.labels,
            };
            match &shared {
                None => shared = Some(seen),
                Some(first) if *first == seen => {}
                Some(_) => return None,
            }
        }
        shared
    }

    /// Tells the queue how `job` ended. A failure waits (the job stays leased meanwhile), then
    /// is retried by the queue or dead-lettered on the third.
    async fn conclude(
        &self,
        held: &mut Held,
        outcome: Result<(), RuntimeError>,
        now: DateTime<Utc>,
    ) {
        let queue = self.runtime.queue();
        let (id, attempts, job) = (held.id, held.attempts, &held.job);
        let tenant = job.tenant();
        let kind = job.kind();
        match outcome {
            Ok(()) => {
                queue.done(id).await;
                held.lease.settle();
            }
            Err(e) => {
                tracing::warn!(job = id, attempts, error = %e, "job failed");
                let failures = attempts + 1;
                if failures >= MAX_ATTEMPTS && self.reschedule_pack_refresh(job, &e, now).await {
                    // The refresh failed for good, but the packs are still due: a job of the
                    // same coverage waits for its turn, so the fact is not lost with this one.
                    queue.done(id).await;
                    held.lease.settle();
                    tracing::error!(
                        %tenant,
                        kind,
                        job = id,
                        failures,
                        "pack refresh failed repeatedly: queued again, the packs are still due"
                    );
                } else if failures >= MAX_ATTEMPTS {
                    queue.failed(id, e.to_string()).await;
                    held.lease.settle();
                    tracing::error!(
                        %tenant,
                        kind,
                        job = id,
                        failures,
                        "job dead-lettered: it failed for good and nothing will retry it"
                    );
                    // The person waiting on interview work is told it was given up on.
                    if let Job::InterviewWork {
                        interview, person, ..
                    } = job
                        && let Ok(rt) = self.runtime.tenant(tenant).await
                    {
                        rt.record_interview_work_dead(*interview, *person, now)
                            .await;
                    }
                    // A file whose reading failed for good says so in the Vault (spec 0216).
                    if let Job::ExtractFile { item, .. } = job {
                        Box::pin(self.give_up_file(tenant, *item)).await;
                    }
                    // A pass whose batch failed for good says so, instead of staying running.
                    if let Job::RecheckConflicts { pass, .. } = job
                        && let Ok(rt) = self.runtime.tenant(tenant).await
                    {
                        rt.fail_recheck(*pass, now).await;
                    }
                } else {
                    // The job stays leased while it waits, so no drain takes it early.
                    self.runtime.job_retry().wait(failures).await;
                    queue.failed(id, e.to_string()).await;
                    held.lease.settle();
                }
            }
        }
    }

    /// For a `PackRefresh` that is about to be dead-lettered: queues its successor and says
    /// whether it did. A dead job would lose the fact that packs are due; a successor does not.
    ///
    /// When the model skipped packs (`PacksNotBuilt`) the successor is the next generation and
    /// backs off: due `now + max(delay, 30 s) * 2^generation`, at most an hour. After
    /// [`MAX_REFRESH_GENERATION`] it stops: no successor, an error log with the tenant and the
    /// number of packs left stale, and the job is dead-lettered where dead jobs are seen. The
    /// packs stay stale until a later save or tick touches them, as the inline path left them.
    /// Any other failure (store, queue) is infrastructure: the successor keeps the generation and
    /// is due one delay from `now`, however many times that happens, so the fact is not lost.
    /// Any other job, or a queue that refuses, gives `false` and the job is dead-lettered as usual
    /// (a refusing queue could not have kept the dead record either).
    async fn reschedule_pack_refresh(
        &self,
        job: &Job,
        error: &RuntimeError,
        now: DateTime<Utc>,
    ) -> bool {
        let Job::PackRefresh {
            tenant,
            after,
            generation,
            ..
        } = job
        else {
            return false;
        };
        let delay = chrono::Duration::from_std(self.runtime.pack_refresh_delay())
            .unwrap_or_else(|_| chrono::Duration::hours(1));
        let (generation, due) = match error {
            RuntimeError::PacksNotBuilt(left) => {
                if *generation >= MAX_REFRESH_GENERATION {
                    tracing::error!(
                        tenant = %tenant,
                        packs_left_stale = *left,
                        generation = *generation,
                        "pack refresh given up: the model keeps giving no summary; the packs stay stale until a later save or tick touches them"
                    );
                    return false;
                }
                let base = delay.max(chrono::Duration::seconds(30));
                let wait = base
                    .checked_mul(1 << (*generation).min(16))
                    .unwrap_or_else(|| chrono::Duration::hours(1))
                    .min(chrono::Duration::hours(1));
                (*generation + 1, now + wait)
            }
            _ => (*generation, now + delay),
        };
        // Not `enqueue_once`: a refresh waiting now may start later than this one's coverage.
        self.runtime
            .queue()
            .enqueue(Job::PackRefresh {
                tenant: *tenant,
                after: after.clone(),
                due,
                generation,
            })
            .await
            .is_ok()
    }

    /// Runs the job, again at once against the new head each time another writer moved it. The
    /// caller holds the tenant's lane, except for a pack refresh (spec 0180), which holds the
    /// tenant's refresh slot instead.
    async fn run_in_lane(&self, job: &Job, now: DateTime<Utc>) -> Result<(), RuntimeError> {
        // A pack refresh that loses the head returns only after the builder has planned again
        // the packs whose own inputs changed `MAX_COMMIT_ATTEMPTS` times, or committed again
        // `MAX_REPIN_ATTEMPTS` times: a writer keeps changing what the packs read. Running it
        // again at once would plan everything from nothing, again and again, inside one lease
        // (spec 0170). It fails instead, and the queue's back-off runs it later.
        let limit = if matches!(job, Job::PackRefresh { .. }) {
            0
        } else {
            self.runtime.job_retry().head_moved_retries
        };
        let mut lost = 0u32;
        loop {
            // Every model call of a job is in the background lane, so asks are not queued
            // behind it (spec 0108). The marker does not cross a spawn: wrap inside one.
            // One read scope for each attempt (spec 0155): a rerun after a lost head race starts
            // empty, so it reads the head the winner left.
            let attempt = async {
                if self.read_scopes && uses_read_scope(job) {
                    ko_store::job_reads::scope(self.handle(job.clone(), now)).await
                } else {
                    self.handle(job.clone(), now).await
                }
            };
            match ko_models::background(self.runtime.with_kept_scope(attempt)).await {
                Err(e) if e.is_head_moved() && lost < limit => {
                    lost += 1;
                    tracing::debug!(tenant = %job.tenant(), kind = job.kind(), lost, "head moved: running the job again");
                    // Give the writer that won the race the thread it needs.
                    tokio::task::yield_now().await;
                }
                Err(e) if e.is_head_moved() => {
                    tracing::warn!(
                        tenant = %job.tenant(),
                        kind = job.kind(),
                        lost,
                        "head moved again and again: counting it as a failure"
                    );
                    return Err(e);
                }
                other => return other,
            }
        }
    }

    /// Runs until the queue is empty (jobs may enqueue more). Returns jobs processed.
    ///
    /// Every lease of the pass is made at `now`, or, with a pass clock
    /// ([`Worker::with_pass_clock`]), at `now` plus the time the clock says has passed since the
    /// pass began (the clock is read once for each job, before it is leased).
    ///
    /// Pack refreshes run beside the lane jobs (spec 0180, ADR 0019). Each time round the loop,
    /// before it takes a lane job, the pass leases every refresh that is due for a tenant that
    /// has none running, starts it, and goes on: the refreshes are polled together with the
    /// lease calls and the lane jobs of the pass, so a refresh that waits for model calls does
    /// not hold up the next lane job, and the pass does not wait for a refresh to take the next
    /// lane job. It returns only when no lane job is ready and every refresh it started has
    /// ended, so "idle" still means that nothing of this pass is running. Dropping the future
    /// gives every leased job, refreshes included, back to the queue.
    pub async fn run_until_idle(&self, now: DateTime<Utc>) -> usize {
        let began = self.clock.as_ref().map(|clock| clock());
        let mut n = 0;
        let mut beside = Beside::default();
        loop {
            let at = match (&self.clock, began) {
                (Some(clock), Some(began)) => {
                    let passed = clock().saturating_sub(began);
                    now + chrono::Duration::from_std(passed).unwrap_or_default()
                }
                _ => now,
            };
            while let Some(run) = beside.with(self.lease_refresh(at)).await {
                beside.start(self.run_refresh(run, at));
                n += 1;
            }
            match beside.with(Box::pin(self.run_lane_once(at))).await {
                Lane::Ran => n += 1,
                Lane::Refresh(run) => {
                    beside.start(self.run_refresh(run, at));
                    n += 1;
                }
                Lane::Detached(rest) => {
                    beside.start(rest);
                    n += 1;
                }
                Lane::Idle if beside.is_empty() => return n,
                // Nothing for the lane now; what a refresh leaves behind (a retry, an event job)
                // is looked at when one ends, and the queue again every `LOOK_AGAIN` while a
                // long one runs (spec 0216).
                Lane::Idle => beside.one_ends_within(LOOK_AGAIN).await,
            }
        }
    }

    /// One background drain (spec 0075): runs queued work to idle, then reports what this
    /// process had to leave queued because it does not serve the tenant. Each such
    /// (tenant, kind) is logged once at warn with its count; no job content. Called on an
    /// interval by the server, and directly (no clock) by tests.
    pub async fn drain(&self, now: DateTime<Utc>) -> Drain {
        let ran = self.run_until_idle(now).await;
        let served = self.runtime.served_tenants().await;
        let mut counts: BTreeMap<(TenantId, &'static str), usize> = BTreeMap::new();
        for queued in self.runtime.queue().waiting_outside(&served).await {
            *counts
                .entry((queued.job.tenant(), queued.job.kind()))
                .or_default() += 1;
        }
        let left = counts
            .into_iter()
            .map(|((tenant, kind), count)| Unserved {
                tenant,
                kind,
                count,
            })
            .collect::<Vec<_>>();
        for u in &left {
            tracing::warn!(
                tenant = %u.tenant,
                kind = u.kind,
                count = u.count,
                "queued jobs for a tenant this process does not serve; they wait for a process that holds its graph"
            );
        }
        Drain { ran, left }
    }

    async fn handle(&self, job: Job, now: DateTime<Utc>) -> Result<(), RuntimeError> {
        let job_tenant = job.tenant();
        let rt = self.runtime.tenant(job_tenant).await?;
        let sys = rt.system_ctx();
        match job {
            Job::Ingest {
                tenant,
                sources,
                cause,
            } => run_ingest(&rt, &sys, tenant, &sources, cause, now).await?,
            Job::InterviewWork {
                tenant,
                interview,
                person,
            } => {
                rt.work_interview(tenant, interview, person, now).await?;
            }
            Job::Settle { commit, .. } => {
                let store = rt.graph.system_store(&sys)?;
                let commit = store.get_commit(&sys, &commit).await?;
                let before = head(&rt, &sys).await?;
                settle_commits(&rt, &sys, std::slice::from_ref(&commit), &[], now).await?;
                rt.index_since(&before).await;
                trigger_since(&rt, &sys, &before).await?;
                // An erasure has settled: its old text can now be removed from history.
                if rt.graph.is_erasure_commit(&sys, &commit).await? {
                    self.runtime
                        .queue()
                        .enqueue(Job::PurgeErased { tenant: job_tenant })
                        .await?;
                }
            }
            Job::PurgeErased { .. } => {
                rt.purge_erased(now).await?;
            }
            Job::PackRefresh { after, .. } => {
                let before = head(&rt, &sys).await?;
                run_pack_refresh(&rt, &sys, &after, now).await?;
                rt.index_since(&before).await;
                trigger_since(&rt, &sys, &before).await?;
            }
            Job::Detect { claims, .. } => {
                // Claims erased since the job was queued say nothing to compare (spec 0187).
                let erased = rt.graph.erased_claims(&sys, &claims).await?;
                let claims: Vec<_> = claims.into_iter().filter(|c| !erased.contains(c)).collect();
                if claims.is_empty() {
                    tracing::info!("detect skipped: every claim is erased");
                    return Ok(());
                }
                let before = head(&rt, &sys).await?;
                let detection = rt
                    .conflicts
                    .detect(&sys, &BranchName::main(), &claims, now)
                    .await?;
                let commits: Vec<Commit> = detection.commit.into_iter().collect();
                settle_commits(&rt, &sys, &commits, &claims, now).await?;
                rt.index_since(&before).await;
                trigger_since(&rt, &sys, &before).await?;
            }
            Job::RecheckConflicts { pass, .. } => recheck::run_batch(&rt, &sys, pass, now).await?,
            Job::Remember { turn, .. } => match rt.chat.remember(&sys, turn, now).await {
                Ok(_) => {}
                // The thread was deleted before the job ran: nothing to remember.
                Err(ChatError::UnknownTurn(_) | ChatError::UnknownThread(_)) => {
                    tracing::info!(%turn, "remember skipped: the turn is gone");
                }
                Err(e) => return Err(e.into()),
            },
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
                        .await?;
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
                            .await?;
                    }
                }
                for connector in &rt.connectors {
                    queue
                        .enqueue(Job::Sync {
                            tenant,
                            connector: connector.name().to_owned(),
                        })
                        .await?;
                }
                // A purge that never ran (it failed for good, or was never queued) is queued
                // again; a failure here must not stop the rest of the tick.
                if let Err(e) = rt.purge_tick(now).await {
                    tracing::warn!(%tenant, error = %e, "purge retry check failed");
                }
                // A conflict re-check pass whose job was lost with a process gets one again.
                if let Err(e) = rt.resume_orphaned_recheck().await {
                    tracing::warn!(%tenant, error = %e, "re-check resume check failed");
                }
                // Files whose reading stopped, part-uploads given up on, and media work left
                // behind by a process that died (spec 0216).
                if let Err(e) = Box::pin(rt.sweep_stuck_files(now)).await {
                    tracing::warn!(%tenant, error = %e, "stuck file check failed");
                }
                if let Ok(files) = rt.files() {
                    files.sweep_expired_uploads(&sys, now).await;
                    ko_files::sweep_media_leftovers(files.media_config());
                }
                refresh_popular(&rt, &sys, now).await?;
            }
            Job::Reindex { .. } => {
                rt.reindex().await?;
            }
            Job::Repair { .. } => {
                rt.repair().await?;
            }
            Job::ExtractFile { tenant, item } => {
                // Workers take this job beside the lane (`run_extract`); a caller that holds the
                // lane already reads it here.
                Box::pin(self.extract_file(tenant, item, now, false)).await?;
            }
            Job::IngestFile { tenant, item, from } => {
                let files = rt.files()?;
                match files.get(&sys, item).await {
                    Ok(item) if item.placement.is_ingested() => {
                        Box::pin(queue_file_ingest(self.runtime.queue(), tenant, &item, from))
                            .await?;
                    }
                    // Erased, or no longer the company's knowledge: nothing more to ingest.
                    Ok(_) | Err(FilesError::UnknownItem(_)) => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(())
    }
}

/// Queues `Ingest` of the file's sources from `from` on, [`FILE_INGEST_BATCH`] of them, and,
/// when more are left, a [`Job::IngestFile`] for the rest behind it (spec 0216).
async fn queue_file_ingest(
    queue: &Arc<dyn JobQueue>,
    tenant: TenantId,
    item: &ko_files::Item,
    from: usize,
) -> Result<(), RuntimeError> {
    let batch: Vec<ko_kernel::SourceId> = item
        .sources
        .iter()
        .skip(from)
        .take(FILE_INGEST_BATCH)
        .copied()
        .collect();
    if batch.is_empty() {
        return Ok(());
    }
    let cause = match item.placement {
        Placement::Interview(id) => Cause::Interview(id),
        _ => Cause::Human,
    };
    queue
        .enqueue(Job::Ingest {
            tenant,
            sources: batch,
            cause,
        })
        .await?;
    let next = from + FILE_INGEST_BATCH;
    if next < item.sources.len() {
        queue
            .enqueue(Job::IngestFile {
                tenant,
                item: item.id,
                from: next,
            })
            .await?;
    }
    Ok(())
}

/// Whether a job runs inside a read scope (`ko_store::job_reads`, spec 0155). Only the kinds
/// measured to repeat their reads (spike 0154) do: a save's `Ingest` group, `Remember` and
/// `Detect`. Inside a scope a job reads the head it saw first, so a kind that may wait for or
/// pick up another writer's commits mid-run (`InterviewWork`, `Sync`, `RunSkill`, `Tick`,
/// `FindGaps`), erasure (`Settle`, purge jobs: they must read what the store holds now) and the
/// whole-graph scans (`Reindex`, `Repair`) run without one. Add a kind here only with a
/// measurement and a look at what it reads while others write. `PackRefresh` (spec 0164) is not
/// here: it plans against the head and commits once with the head pinned (`refresh_many`), and
/// must see what writers committed since its job was queued, so a first-read head would be wrong.
pub fn uses_read_scope(job: &Job) -> bool {
    matches!(
        job,
        Job::Ingest { .. } | Job::Remember { .. } | Job::Detect { .. }
    )
}

/// The sources of the held `Ingest` jobs as one job: in queue order, each source once.
fn combine(held: &Group) -> Job {
    let mut tenant = None;
    let mut cause = Cause::Human;
    let mut sources: Vec<ko_kernel::SourceId> = Vec::new();
    for h in held.iter() {
        if let Job::Ingest {
            tenant: t,
            sources: s,
            cause: c,
        } = &h.job
        {
            tenant = Some(*t);
            cause = c.clone();
            for source in s {
                if !sources.contains(source) {
                    sources.push(*source);
                }
            }
        }
    }
    Job::Ingest {
        // Every held job names the tenant; the leader always does.
        tenant: tenant
            .unwrap_or_else(|| held.first().map_or_else(TenantId::new, |h| h.job.tenant())),
        sources,
        cause,
    }
}

/// One ingest: extraction, conflict checks, packs, the index and the graph events of the
/// commits it made. Idempotent. Shared by `Job::Ingest` and the completion of an interview,
/// which runs it inside its own job so that "done" means the knowledge is in, when they run on
/// the lane (`with_model_phase_in_flight` 0 or 1); beside it both use the staged ingest of spec
/// 0225 (`staged.rs`, `beside.rs`).
pub(crate) async fn run_ingest(
    rt: &TenantRuntime,
    sys: &TenantCtx,
    tenant: ko_kernel::TenantId,
    sources: &[ko_kernel::SourceId],
    cause: Cause,
    now: DateTime<Utc>,
) -> Result<(), RuntimeError> {
    let before = head(rt, sys).await?;
    if rt.defers_packs() {
        // Before the first write, so that whatever this attempt commits before it fails is
        // covered too (spec 0164): the refresh reads the log from `before`, not from where a
        // retry would start.
        rt.schedule_pack_refresh(&before, now).await?;
    }
    // Sources erased before the job ran, or while it ran, are not read: the graph refuses any
    // commit that derives from one (at the head it commits on), and the job then runs again
    // without it. A job whose sources are all erased has nothing to do and is done (spec 0187).
    let mut live: Vec<ko_kernel::SourceId> = sources.to_vec();
    let mut rounds = 0usize;
    let ingested = loop {
        let erased = rt.graph.erased_sources(sys, &live).await?;
        live.retain(|s| !erased.contains(s));
        if live.is_empty() {
            tracing::info!(%tenant, "ingest skipped: every source is erased");
            rt.index_since(&before).await;
            return Ok(());
        }
        match rt.pipeline.ingest(sys, &live, cause.clone(), now).await {
            Err(ko_interview::IngestError::Graph(e))
                if e.is_source_erased() && rounds < sources.len() =>
            {
                // Erased between the read and the commit: look again at which are.
                rounds += 1;
                let gone = rt.graph.erased_sources(sys, &live).await?;
                if gone.is_empty() {
                    break Err(ko_interview::IngestError::Graph(e));
                }
            }
            other => break other,
        }
    };
    // Commits made before a failure are indexed too; a retry resumes after them.
    rt.index_since(&before).await;
    let report = ingested?;
    tracing::info!(
        %tenant,
        entities = report.extracted.entities_created.len(),
        claims = report.extracted.claims.len(),
        questions = report.extracted.questions.len(),
        skipped = report.extracted.skipped.len(),
        conflicts = report.conflicts.len(),
        "ingest finished"
    );
    // Reasons only: they describe what the model proposed, never source text.
    for reason in &report.extracted.skipped {
        tracing::warn!(%tenant, %reason, "extraction item skipped");
    }
    record(
        &**rt.meter(),
        tenant,
        Metric::SourcesIngested,
        sources.len() as u64,
        now,
    )
    .await;
    if let Err(e) = rt.mark_ingested(sources, now).await {
        // Only repair relies on the marker; the ingest itself is done.
        tracing::warn!(%tenant, error = %e, "could not mark sources ingested");
    }
    trigger_since(rt, sys, &before).await
}

/// How many commits of `main` a refresh reads back from the head when it looks for the commit
/// the last refresh stopped at: a first look, then a longer one. Past the second the commit is
/// taken as lost (a gap) and every existing pack is checked instead.
const REFRESH_SCANS: [usize; 2] = [200, 5_000];

/// What the packs of a saved group may be behind by is a refresh away: rebuilds every pack the
/// commits of `main` after `after` made stale (spec 0164), once, in one commit (spec 0158), with
/// the same summaries the save's own job would have built for the same commits.
///
/// The commits are read from the log, oldest first, without the packs' own (they write only
/// Packs, which `stale_after` ignores). When `after` is not among the first parents of the head
/// within the scan, which a merge or a very long gap does, the commits that were read are
/// refreshed and so is every pack that exists: a pack that is current costs no model call.
///
/// A pack the model gave no summary for stays as it was and the job fails (`PacksNotBuilt`), so
/// the queue runs it again; the packs already built are current by then and cost nothing.
pub(crate) async fn run_pack_refresh(
    rt: &TenantRuntime,
    sys: &TenantCtx,
    after: &ko_kernel::CommitId,
    now: DateTime<Utc>,
) -> Result<(), RuntimeError> {
    let store = rt.graph.system_store(sys)?;
    let mut since: Option<Vec<Commit>> = None;
    let mut scanned: Vec<Commit> = Vec::new();
    for limit in REFRESH_SCANS {
        let log = store.log(sys, &Ref::main(), limit).await?;
        let whole = log.len() < limit;
        match log.iter().position(|c| &c.id == after) {
            Some(at) => {
                since = Some(log[..at].to_vec());
                break;
            }
            None => scanned = log,
        }
        if whole {
            break;
        }
    }
    // Stamped a moment before `now`: a claim another job saves at `now`, after this build,
    // then reads as newer than the pack (`built_at`), which the answer path relies on.
    let built_at = now - chrono::Duration::milliseconds(1);
    let own = |c: &Commit| matches!(&c.meta.cause, Cause::System { job } if job == PACKS_JOB);
    let refreshed = match since {
        Some(mut commits) => {
            commits.reverse();
            commits.retain(|c| !own(c));
            rt.packs
                .refresh_many_report(sys, &commits, built_at)
                .await?
        }
        None => {
            tracing::warn!(
                tenant = %rt.tenant.id,
                "pack refresh lost its starting commit: checking every pack"
            );
            let mut commits = scanned;
            commits.reverse();
            commits.retain(|c| !own(c));
            rt.packs.refresh_all_report(sys, &commits, built_at).await?
        }
    };
    tracing::info!(
        tenant = %rt.tenant.id,
        packs = refreshed.packs.len(),
        skipped = refreshed.skipped,
        "pack refresh finished"
    );
    if refreshed.skipped > 0 {
        return Err(RuntimeError::PacksNotBuilt(refreshed.skipped));
    }
    Ok(())
}

/// How many times a refresh the model could not finish is queued again, backing off each time
/// (spec 0164): generations 0 to this one run, then it is given up on.
pub const MAX_REFRESH_GENERATION: u32 = 5;

/// The `job` of the cause the pack builder commits under (`ko-packs`: `Cause::System`).
const PACKS_JOB: &str = "packs";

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

/// Beliefs, then packs, after `commits` (the tail of the ingest chain). Stale packs are
/// built in the order of how often their subject is asked about, most asked first.
async fn settle_commits(
    rt: &TenantRuntime,
    sys: &TenantCtx,
    commits: &[Commit],
    claims: &[ClaimId],
    now: DateTime<Utc>,
) -> Result<(), RuntimeError> {
    let main = BranchName::main();
    let mut to_score: BTreeSet<ClaimId> = claims.iter().copied().collect();
    for c in commits {
        to_score.extend(rt.beliefs.affected_by(sys, c).await?);
    }
    let mut all: Vec<Commit> = commits.to_vec();
    // Claims retracted by an erasure or correction: a conflict left without two living sides
    // is closed (as withdrawn, not resolved), its question dropped, and its remaining claims
    // are scored again like any claim a conflict commit touches.
    let withdrawn = rt.conflicts.close_withdrawn(sys, &main, now).await?;
    // The sweep (spec 0063) may have written commits of its own in the same pass: their
    // claims are scored and their packs refreshed like the withdrawal's.
    let mut settled: Vec<Commit> = withdrawn.sweep.commits.clone();
    if let Some(commit) = withdrawn.commit
        && !settled.iter().any(|c| c.id == commit.id)
    {
        settled.push(commit);
    }
    for commit in settled {
        to_score.extend(rt.beliefs.affected_by(sys, &commit).await?);
        all.push(commit);
    }
    if !to_score.is_empty() {
        let ids: Vec<ClaimId> = to_score.into_iter().collect();
        if let Some(commit) = rt.beliefs.recompute(sys, &main, &ids, now).await?.commit {
            all.push(commit);
        }
    }
    let rank = popularity_rank(rt, sys).await?;
    for commit in &all {
        let mut keys = rt.packs.stale_after(sys, commit).await?;
        // Stable: ties and unranked keys keep `stale_after`'s deterministic order.
        keys.sort_by_key(|k| pack_rank(&rank, &k.target));
        // A pack the model cannot summarise is skipped (and logged); the rest still build.
        for key in keys {
            rt.packs.build_or_skip(sys, &key, now).await?;
        }
    }
    Ok(())
}

/// Subject -> position in the most-asked-first list.
async fn popularity_rank(
    rt: &TenantRuntime,
    sys: &TenantCtx,
) -> Result<BTreeMap<NodeId, usize>, RuntimeError> {
    Ok(rt
        .chat
        .popular_subjects(sys, POPULAR_FOR_REFRESH)
        .await?
        .into_iter()
        .enumerate()
        .map(|(i, (subject, _))| (subject, i))
        .collect())
}

fn pack_rank(rank: &BTreeMap<NodeId, usize>, target: &PackTarget) -> usize {
    match target {
        PackTarget::Node(n) => rank.get(n).copied().unwrap_or(usize::MAX),
        _ => usize::MAX,
    }
}

/// Rebuilds the Node packs of the most asked-about subjects whose packs are over a day old.
async fn refresh_popular(
    rt: &TenantRuntime,
    sys: &TenantCtx,
    now: DateTime<Utc>,
) -> Result<(), RuntimeError> {
    let popular = rt.chat.popular_subjects(sys, POPULAR_ON_TICK).await?;
    if popular.is_empty() {
        return Ok(());
    }
    let cutoff = now - chrono::Duration::hours(PACK_MAX_AGE_HOURS);
    let view = rt.graph.view(sys, &Ref::main()).await?;
    for (subject, _) in popular {
        // The packs of this subject, read by target (spec 0150), not by listing every pack.
        let target = PackTarget::Node(subject);
        let packs = ko_packs::packs_of_target(&view, &target).await?;
        let stale: Vec<PackKey> = packs
            .iter()
            .filter(|p| p.value.target == target && p.value.built_at < cutoff)
            .map(|p| PackKey {
                scope: p.value.scope,
                target: p.value.target.clone(),
                profile: p.value.label_set.clone(),
            })
            .collect();
        for key in stale {
            rt.packs.build_or_skip(sys, &key, now).await?;
        }
    }
    Ok(())
}
