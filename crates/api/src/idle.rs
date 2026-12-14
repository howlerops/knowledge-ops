//! Shutdown and idle exit (spec 0103).
//!
//! A server that scales to zero must decide for itself when it is safe to stop, and must stop
//! without losing what a request or a job was doing. This module holds the parts of that
//! which do not depend on how the server starts:
//!
//! - [`Shutdown`] and [`serve_until`]: stop accepting, let requests in flight finish within a
//!   grace period, then return. SIGTERM, SIGINT and the idle verdict all trigger the same one.
//! - [`Activity`]: requests in flight (a stream counts until its body ends or is dropped) and
//!   the last moment anything happened. [`instrument`] is the router layer that feeds it, and
//!   answers `GET /healthz` with the earliest time work is due.
//! - [`IdleMonitor`]: the verdict. It exits only when nothing has been in flight for the
//!   configured time and every [`Duty`] is idle or not due before the next scheduled wake.
//!   Anything it cannot tell makes it stay up.
//!
//! Every time comes from a [`Clock`], so the tests move it by hand and never sleep.
//!
//! What this cannot see, and what it does about it, is listed in `docs/DEPLOY-FLY.md`
//! ("What idle exit cannot see").

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, BodyDataStream, Bytes, HttpBody as _};
use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, SecondsFormat, Utc};
use futures::Stream;
use ko_worker::{JobQueue, PurgeState, Runtime};

/// How long a stream that its client left early, and a Slack event, are assumed to keep a
/// detached task running. See [`instrument`].
pub const DETACHED_ALLOWANCE: Duration = Duration::from_secs(300);

/// How long [`IdleMonitor::next_due`] reuses its answer, so an unauthenticated `/healthz`
/// cannot make the server read every tenant's graph on each call.
const SNAPSHOT_TTL: Duration = Duration::from_secs(30);

/// How long [`ErasureDuty`] reuses its answer when nothing has happened in between.
const ERASURE_TTL: Duration = Duration::from_secs(60);

/// A pending erasure whose purge job did not finish is queued again by the purge check once it
/// is this old (`ko-worker`'s own constant, which is private).
const PURGE_RETRY_AFTER: Duration = Duration::from_secs(3600);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `now + d`, saturating at the far future.
fn plus(now: DateTime<Utc>, d: Duration) -> DateTime<Utc> {
    chrono::Duration::from_std(d)
        .ok()
        .and_then(|d| now.checked_add_signed(d))
        .unwrap_or(DateTime::<Utc>::MAX_UTC)
}

// ------------------------------------------------------------------------------------ clock

/// The time source. Tests move one by hand.
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

/// The wall clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

// --------------------------------------------------------------------------------- settings

/// A setting that is not a whole number of seconds in its range. Names the variable.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{name} must be a whole number of seconds from {min} to {max}")]
pub struct SettingError {
    pub name: &'static str,
    pub min: u64,
    pub max: u64,
}

fn optional_seconds(
    get: &dyn Fn(&str) -> Option<String>,
    name: &'static str,
    min: u64,
    max: u64,
) -> Result<Option<Duration>, SettingError> {
    let Some(raw) = get(name)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    else {
        return Ok(None);
    };
    match raw.parse::<u64>() {
        Ok(n) if (min..=max).contains(&n) => Ok(Some(Duration::from_secs(n))),
        _ => Err(SettingError { name, min, max }),
    }
}

/// `KO_SHUTDOWN_GRACE_SECONDS` (0 to 600, default 25): how long a stop waits for requests in
/// flight and running jobs before it gives up and exits anyway.
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(25);

pub fn shutdown_grace_from(get: &dyn Fn(&str) -> Option<String>) -> Result<Duration, SettingError> {
    Ok(optional_seconds(get, "KO_SHUTDOWN_GRACE_SECONDS", 0, 600)?
        .unwrap_or(DEFAULT_SHUTDOWN_GRACE))
}

/// When the process may exit by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdlePolicy {
    /// `KO_EXIT_WHEN_IDLE_SECONDS` (1 to 86400): how long everything must have been quiet.
    /// `None` (unset): never exit by itself.
    pub exit_after: Option<Duration>,
    /// `KO_WAKE_INTERVAL_SECONDS` (1 to 604800): how often something outside (a cron calling
    /// `/healthz`) starts the Machine whatever happens. A duty due sooner than this keeps the
    /// process up; one due later waits for that wake. `None` (unset): no scheduled wake is
    /// promised, so any known future duty keeps the process up.
    pub wake_interval: Option<Duration>,
}

impl IdlePolicy {
    /// Never exits by itself.
    pub const NEVER: IdlePolicy = IdlePolicy {
        exit_after: None,
        wake_interval: None,
    };

    pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Result<Self, SettingError> {
        Ok(Self {
            exit_after: optional_seconds(get, "KO_EXIT_WHEN_IDLE_SECONDS", 1, 86_400)?,
            wake_interval: optional_seconds(get, "KO_WAKE_INTERVAL_SECONDS", 1, 604_800)?,
        })
    }

    /// Whether a duty due at `at` keeps the process up at `now`.
    fn blocks(&self, now: DateTime<Utc>, at: DateTime<Utc>) -> bool {
        match self.wake_interval {
            None => true,
            Some(wake) => at < plus(now, wake),
        }
    }
}

// ----------------------------------------------------------------------------- shutdown

/// Why the process is stopping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// SIGINT (ctrl-c).
    Interrupt,
    /// SIGTERM (what Fly, Kubernetes and `docker stop` send).
    Terminate,
    /// The idle monitor decided nothing needs the process.
    Idle,
    /// Asked by the host program (tests).
    Requested,
}

impl StopReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            StopReason::Interrupt => "interrupt",
            StopReason::Terminate => "terminate",
            StopReason::Idle => "idle",
            StopReason::Requested => "requested",
        }
    }
}

/// A one-way switch: once triggered it stays triggered, and anyone waiting is woken.
#[derive(Clone)]
pub struct Shutdown {
    tx: Arc<tokio::sync::watch::Sender<Option<(StopReason, std::time::Instant)>>>,
}

impl Default for Shutdown {
    fn default() -> Self {
        Self::new()
    }
}

impl Shutdown {
    pub fn new() -> Self {
        let (tx, _rx) = tokio::sync::watch::channel(None);
        Self { tx: Arc::new(tx) }
    }

    /// Triggers the stop. The first reason wins; later calls change nothing.
    pub fn trigger(&self, reason: StopReason) {
        self.tx.send_if_modified(|state| {
            if state.is_some() {
                return false;
            }
            *state = Some((reason, std::time::Instant::now()));
            true
        });
    }

    pub fn is_triggered(&self) -> bool {
        self.tx.borrow().is_some()
    }

    /// The reason and the moment, if triggered.
    pub fn state(&self) -> Option<(StopReason, std::time::Instant)> {
        *self.tx.borrow()
    }

    /// Resolves when the stop is triggered (at once if it already was).
    pub async fn triggered(&self) -> StopReason {
        let mut rx = self.tx.subscribe();
        loop {
            if let Some((reason, _)) = *rx.borrow_and_update() {
                return reason;
            }
            if rx.changed().await.is_err() {
                // The sender lives as long as any clone of this value; unreachable in practice.
                return StopReason::Requested;
            }
        }
    }
}

/// Waits for SIGTERM or SIGINT and returns which. Where SIGTERM cannot be registered the
/// process still stops on ctrl-c.
pub async fn wait_for_signal() -> StopReason {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => tokio::select! {
                _ = term.recv() => StopReason::Terminate,
                _ = tokio::signal::ctrl_c() => StopReason::Interrupt,
            },
            Err(e) => {
                tracing::warn!(error = %e, "cannot listen for SIGTERM; only ctrl-c stops the server");
                let _ = tokio::signal::ctrl_c().await;
                StopReason::Interrupt
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        StopReason::Interrupt
    }
}

/// How [`serve_until`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServeOutcome {
    pub reason: StopReason,
    /// True when requests were still in flight when the grace period ended, and were cut off.
    pub grace_exceeded: bool,
}

/// Serves `app` on `listener` until `shutdown` is triggered, then stops accepting and waits for
/// the requests in flight to finish, for at most `grace`. Returns normally in both cases (the
/// outcome says which); an error is the server's own.
pub async fn serve_until(
    listener: tokio::net::TcpListener,
    app: Router,
    shutdown: Shutdown,
    grace: Duration,
) -> std::io::Result<ServeOutcome> {
    use std::future::IntoFuture;
    let stopping = shutdown.clone();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        stopping.triggered().await;
    })
    .into_future();
    let mut server = std::pin::pin!(server);
    let deadline = async {
        shutdown.triggered().await;
        tokio::time::sleep(grace).await;
    };
    tokio::select! {
        done = &mut server => {
            done?;
            let reason = shutdown.state().map(|(r, _)| r).unwrap_or(StopReason::Requested);
            Ok(ServeOutcome { reason, grace_exceeded: false })
        }
        _ = deadline => {
            let reason = shutdown.state().map(|(r, _)| r).unwrap_or(StopReason::Requested);
            Ok(ServeOutcome { reason, grace_exceeded: true })
        }
    }
}

// ------------------------------------------------------------------------------ activity

/// What the process is doing for its callers: requests in flight and when anything last
/// happened. Clones share state.
#[derive(Clone)]
pub struct Activity {
    inner: Arc<ActivityInner>,
}

struct ActivityInner {
    clock: Arc<dyn Clock>,
    in_flight: AtomicUsize,
    /// Counts every request started: a cache that must notice "something happened since" compares it.
    epoch: AtomicU64,
    state: Mutex<ActivityState>,
}

struct ActivityState {
    last: DateTime<Utc>,
    hold_until: Option<DateTime<Utc>>,
}

impl Activity {
    /// The process just started: that counts as activity, so a Machine woken by a request or by
    /// the scheduled wake stays up for the whole idle period.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        let now = clock.now();
        Self {
            inner: Arc::new(ActivityInner {
                clock,
                in_flight: AtomicUsize::new(0),
                epoch: AtomicU64::new(0),
                state: Mutex::new(ActivityState {
                    last: now,
                    hold_until: None,
                }),
            }),
        }
    }

    fn touch(&self) {
        let now = self.inner.clock.now();
        let mut st = lock(&self.inner.state);
        if now > st.last {
            st.last = now;
        }
    }

    /// A request (or stream) starts. It is in flight until the guard is dropped.
    pub fn begin(&self) -> RequestGuard {
        self.inner.in_flight.fetch_add(1, Ordering::SeqCst);
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        self.touch();
        RequestGuard {
            activity: self.clone(),
        }
    }

    pub fn in_flight(&self) -> usize {
        self.inner.in_flight.load(Ordering::SeqCst)
    }

    pub fn epoch(&self) -> u64 {
        self.inner.epoch.load(Ordering::SeqCst)
    }

    /// The last moment a request started or ended, or the process started.
    pub fn last_activity(&self) -> DateTime<Utc> {
        lock(&self.inner.state).last
    }

    /// Something may keep running without a request that can be seen: stay up until `d` from now.
    pub fn hold_for(&self, d: Duration) {
        let now = self.inner.clock.now();
        let until = plus(now, d);
        let mut st = lock(&self.inner.state);
        if st.hold_until.is_none_or(|h| h < until) {
            st.hold_until = Some(until);
        }
        // The hold's end counts as the last activity: the quiet period starts when it is over.
        st.last = st.last.max(now).max(until);
    }

    /// The moment a [`hold_for`](Self::hold_for) ends, while one is running.
    pub fn held_until(&self) -> Option<DateTime<Utc>> {
        let now = self.inner.clock.now();
        lock(&self.inner.state).hold_until.filter(|h| *h > now)
    }
}

/// A request in flight. Dropping it ends the request.
pub struct RequestGuard {
    activity: Activity,
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        self.activity.inner.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.activity.touch();
    }
}

static BACKGROUND: AtomicUsize = AtomicUsize::new(0);

/// Work started by the host program that must finish before the process may exit (for
/// example the search index refill after a start). Keep the guard until the work is done.
pub fn background_work() -> BackgroundGuard {
    BACKGROUND.fetch_add(1, Ordering::SeqCst);
    BackgroundGuard(())
}

/// See [`background_work`].
pub struct BackgroundGuard(());

impl Drop for BackgroundGuard {
    fn drop(&mut self) {
        BACKGROUND.fetch_sub(1, Ordering::SeqCst);
    }
}

// -------------------------------------------------------------------------------- duties

/// What a background duty needs from the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkStatus {
    /// Nothing to do.
    Idle,
    /// Work is queued, running or cannot be ruled out: stay up. The reason is a fixed word.
    Busy(&'static str),
    /// Nothing now, but work falls due at `at`.
    DueAt {
        at: DateTime<Utc>,
        what: &'static str,
    },
}

/// A thing the process does when nobody asks. The idle monitor asks every duty before it exits.
#[async_trait]
pub trait Duty: Send + Sync {
    async fn status(&self, now: DateTime<Utc>) -> WorkStatus;
}

/// The job queue: anything queued or leased keeps the process up. Jobs of a tenant this process
/// does not serve count too: it cannot run them, but it cannot tell that from a lookup that
/// failed, and exiting on a mistaken guess would lose a job on a queue that is in memory. A
/// job that waits for a tenant nobody serves therefore keeps the Machine awake; the drain logs
/// it at warn.
pub struct JobsDuty {
    queue: Arc<dyn JobQueue>,
}

impl JobsDuty {
    pub fn new(queue: Arc<dyn JobQueue>) -> Self {
        Self { queue }
    }
}

#[async_trait]
impl Duty for JobsDuty {
    async fn status(&self, _now: DateTime<Utc>) -> WorkStatus {
        // `unfinished` lists queued and leased jobs; a queue that cannot list says none, so
        // the count of waiting jobs is asked as well.
        if self.queue.pending().await > 0 || !self.queue.unfinished().await.is_empty() {
            WorkStatus::Busy("jobs_queued_or_leased")
        } else {
            WorkStatus::Idle
        }
    }
}

/// Busy until the host says the pass it started with has finished: the purge check and the
/// Slack retry run once at every start, because work may have fallen due while the Machine
/// slept.
pub struct Gate {
    reason: &'static str,
    open: AtomicBool,
}

impl Gate {
    pub fn new(reason: &'static str) -> Arc<Self> {
        Arc::new(Self {
            reason,
            open: AtomicBool::new(false),
        })
    }

    /// `true` once the pass finished without error; `false` again when a later pass failed.
    pub fn set_open(&self, open: bool) {
        self.open.store(open, Ordering::SeqCst);
    }
}

#[async_trait]
impl Duty for Gate {
    async fn status(&self, _now: DateTime<Utc>) -> WorkStatus {
        if self.open.load(Ordering::SeqCst) {
            WorkStatus::Idle
        } else {
            WorkStatus::Busy(self.reason)
        }
    }
}

/// Work counted by [`background_work`], and videos being read (spec 0214): a video job runs
/// for minutes, holding a job directory and a lease the queue may not show as busy throughout,
/// so the process stays up until every one has finished.
pub struct BackgroundDuty;

#[async_trait]
impl Duty for BackgroundDuty {
    async fn status(&self, _now: DateTime<Utc>) -> WorkStatus {
        if BACKGROUND.load(Ordering::SeqCst) > 0 {
            WorkStatus::Busy("background_work_running")
        } else if ko_files::media_jobs_running() > 0 {
            WorkStatus::Busy("video_job_running")
        } else {
            WorkStatus::Idle
        }
    }
}

/// Slack replies whose deletion Slack refused are tried again every `interval` while the
/// process is up. After a pass that left some pending, the next try is due `interval` later; the
/// replies fail for good after five tries, so this is bounded.
pub struct SlackRetryDuty {
    interval: Duration,
    state: Mutex<SlackRetryState>,
}

#[derive(Default)]
struct SlackRetryState {
    passed_once: bool,
    last_pass: Option<DateTime<Utc>>,
    pending: bool,
}

impl SlackRetryDuty {
    pub fn new(interval: Duration) -> Arc<Self> {
        Arc::new(Self {
            interval,
            state: Mutex::new(SlackRetryState::default()),
        })
    }

    /// A pass finished at `at`; `pending` is whether any reply is still waiting for a retry.
    pub fn record_pass(&self, at: DateTime<Utc>, pending: bool) {
        let mut st = lock(&self.state);
        st.passed_once = true;
        st.last_pass = Some(at);
        st.pending = pending;
    }
}

#[async_trait]
impl Duty for SlackRetryDuty {
    async fn status(&self, now: DateTime<Utc>) -> WorkStatus {
        let st = lock(&self.state);
        if !st.passed_once {
            return WorkStatus::Busy("slack_retry_first_pass");
        }
        if !st.pending {
            return WorkStatus::Idle;
        }
        let at = plus(st.last_pass.unwrap_or(now), self.interval);
        if at <= now {
            WorkStatus::Busy("slack_deletion_retry_due")
        } else {
            WorkStatus::DueAt {
                at,
                what: "slack_deletion_retry_due",
            }
        }
    }
}

/// One erasure whose purge has not run, as the purge duty sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingPurge {
    pub erased_at: DateTime<Utc>,
    /// The time by which the purge must have run (`KO_ERASURE_PURGE_DAYS` after the erasure).
    pub deadline: DateTime<Utc>,
    /// False while the store cannot purge, or refuses to on this storage: no process can help.
    pub purgeable: bool,
    pub overdue: bool,
}

/// The purge duty's answer for the pending erasures of all tenants. Pure, so it is tested alone.
///
/// A purgeable erasure keeps the process up, or has a time at which it does:
/// - overdue, or older than the retry age (the purge check would queue it again): busy;
/// - otherwise due at the retry age, and again at its deadline.
///
/// An erasure nobody can purge is left to the admin view (`overdue` there) and does not keep a
/// Machine awake: staying up would not change it.
pub fn purge_status(pending: &[PendingPurge], now: DateTime<Utc>) -> WorkStatus {
    let mut earliest: Option<(DateTime<Utc>, &'static str)> = None;
    for p in pending.iter().filter(|p| p.purgeable) {
        if p.overdue || now > p.deadline {
            return WorkStatus::Busy("erasure_purge_overdue");
        }
        let retry = plus(p.erased_at, PURGE_RETRY_AFTER);
        if retry <= now {
            return WorkStatus::Busy("erasure_purge_retry_due");
        }
        for (at, what) in [
            (retry, "erasure_purge_retry_due"),
            (p.deadline, "erasure_purge_deadline"),
        ] {
            if earliest.is_none_or(|(e, _)| at < e) {
                earliest = Some((at, what));
            }
        }
    }
    match earliest {
        Some((at, what)) => WorkStatus::DueAt { at, what },
        None => WorkStatus::Idle,
    }
}

/// Erasures whose purge has not run, for every tenant this process holds. Reads each tenant's
/// graph, so the answer is reused for a minute unless a request has arrived since.
pub struct ErasureDuty {
    runtime: Runtime,
    activity: Activity,
    cache: Mutex<Option<(DateTime<Utc>, u64, WorkStatus)>>,
}

impl ErasureDuty {
    pub fn new(runtime: Runtime, activity: Activity) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            activity,
            cache: Mutex::new(None),
        })
    }

    async fn read(&self, now: DateTime<Utc>) -> WorkStatus {
        let mut pending = Vec::new();
        for id in self.runtime.served_tenants().await {
            // A tenant that is not active is not purged by anyone: its jobs fail on the gate.
            match self.runtime.registry().get(id).await {
                Ok(Some(t)) if t.status == ko_control::TenantStatus::Active => {}
                Ok(_) => continue,
                Err(_) => return WorkStatus::Busy("erasures_unreadable"),
            }
            let Ok(tenant) = self.runtime.tenant(id).await else {
                return WorkStatus::Busy("erasures_unreadable");
            };
            let Ok(entries) = tenant.erasure_entries(now).await else {
                return WorkStatus::Busy("erasures_unreadable");
            };
            for e in entries.iter().filter(|e| e.purge.state != PurgeState::Done) {
                pending.push(PendingPurge {
                    erased_at: e.purge.erased_at,
                    deadline: e.purge.due_at,
                    purgeable: e.purge.reason.is_none() && e.purge.blocked.is_none(),
                    overdue: e.purge.state == PurgeState::Overdue,
                });
            }
        }
        purge_status(&pending, now)
    }
}

#[async_trait]
impl Duty for ErasureDuty {
    async fn status(&self, now: DateTime<Utc>) -> WorkStatus {
        let epoch = self.activity.epoch();
        if let Some((at, seen, status)) = *lock(&self.cache)
            && seen == epoch
            && now >= at
            && now < plus(at, ERASURE_TTL)
        {
            return status;
        }
        let status = self.read(now).await;
        *lock(&self.cache) = Some((now, epoch, status));
        status
    }
}

// ---------------------------------------------------------------------------------- monitor

/// What the monitor decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Everything has been quiet long enough: stop.
    Exit,
    /// Stay up, for these fixed reasons (never tenant detail).
    Stay(Vec<&'static str>),
}

/// Decides when the process may exit. See the module documentation.
pub struct IdleMonitor {
    policy: IdlePolicy,
    clock: Arc<dyn Clock>,
    activity: Activity,
    duties: Vec<Arc<dyn Duty>>,
    state: Mutex<MonitorState>,
}

#[derive(Default)]
struct MonitorState {
    /// The last look at which something kept the process up.
    blocked_at: Option<DateTime<Utc>>,
    snapshot: Option<(DateTime<Utc>, Option<DateTime<Utc>>)>,
}

impl IdleMonitor {
    pub fn new(
        policy: IdlePolicy,
        clock: Arc<dyn Clock>,
        activity: Activity,
        duties: Vec<Arc<dyn Duty>>,
    ) -> Self {
        Self {
            policy,
            clock,
            activity,
            duties,
            state: Mutex::new(MonitorState::default()),
        }
    }

    pub fn policy(&self) -> IdlePolicy {
        self.policy
    }

    /// Asks every duty. Returns the reasons to stay up and the earliest time work is due
    /// (`now` when something is running).
    async fn evaluate(&self, now: DateTime<Utc>) -> (Vec<&'static str>, Option<DateTime<Utc>>) {
        let mut reasons = Vec::new();
        let mut next_due: Option<DateTime<Utc>> = None;
        let mut note = |at: DateTime<Utc>| {
            if next_due.is_none_or(|d| at < d) {
                next_due = Some(at);
            }
        };
        if self.activity.in_flight() > 0 {
            reasons.push("request_in_flight");
            note(now);
        }
        if self.activity.held_until().is_some() {
            reasons.push("detached_work_may_be_running");
            note(now);
        }
        for duty in &self.duties {
            match duty.status(now).await {
                WorkStatus::Idle => {}
                WorkStatus::Busy(reason) => {
                    reasons.push(reason);
                    note(now);
                }
                WorkStatus::DueAt { at, what } => {
                    note(at);
                    if self.policy.blocks(now, at) {
                        reasons.push(what);
                    }
                }
            }
        }
        (reasons, next_due)
    }

    /// One look. Call it on a timer; it never waits. Without `exit_after` it never says exit.
    pub async fn check(&self) -> Verdict {
        let now = self.clock.now();
        let (mut reasons, next_due) = self.evaluate(now).await;
        let verdict = {
            let mut st = lock(&self.state);
            st.snapshot = Some((now, next_due));
            let Some(exit_after) = self.policy.exit_after else {
                return Verdict::Stay(vec!["idle_exit_disabled"]);
            };
            if !reasons.is_empty() {
                st.blocked_at = Some(now);
                Verdict::Stay(std::mem::take(&mut reasons))
            } else {
                // Quiet is counted from the later of the last request and the last look at which
                // something kept the process up: a request shorter than the time between looks
                // still restarts the clock, and a process that has been quiet since it started
                // is quiet from its start.
                let since = st.blocked_at.map_or(self.activity.last_activity(), |b| {
                    b.max(self.activity.last_activity())
                });
                if now >= plus(since, exit_after) {
                    Verdict::Exit
                } else {
                    Verdict::Stay(vec!["quiet_period_not_over"])
                }
            }
        };
        if let Verdict::Stay(reasons) = &verdict {
            tracing::debug!(reasons = ?reasons, "idle exit: staying up");
        }
        verdict
    }

    /// The earliest time work is due, `now` when something is running, `None` when nothing is.
    /// Reused for 30 seconds. This is what `/healthz` shows.
    pub async fn next_due(&self) -> Option<DateTime<Utc>> {
        let now = self.clock.now();
        if let Some((at, due)) = lock(&self.state).snapshot
            && now >= at
            && now < plus(at, SNAPSHOT_TTL)
        {
            return due;
        }
        let (_, due) = self.evaluate(now).await;
        lock(&self.state).snapshot = Some((now, due));
        due
    }
}

/// Looks every `every` and triggers `shutdown` with [`StopReason::Idle`] when the monitor says
/// exit. Returns when the stop is triggered, by anyone.
pub async fn run_idle_loop(monitor: Arc<IdleMonitor>, shutdown: Shutdown, every: Duration) {
    loop {
        tokio::select! {
            _ = shutdown.triggered() => return,
            _ = tokio::time::sleep(every) => {}
        }
        if monitor.check().await == Verdict::Exit {
            if let Some(after) = monitor.policy().exit_after {
                tracing::info!(
                    idle_seconds = after.as_secs(),
                    "idle: no request, job or due duty; exiting so the Machine can stop"
                );
            }
            shutdown.trigger(StopReason::Idle);
            return;
        }
    }
}

// --------------------------------------------------------------------------- router layer

/// Where a request's work can outlive its response, which the request guard cannot see.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Detach {
    No,
    /// A stream whose engine task runs on if the client leaves: held for a while when it did.
    Stream,
    /// Slack acknowledges at once and handles the event on a task: always held for a while.
    Slack,
}

fn classify(path: &str) -> Detach {
    if path.starts_with("/slack/") {
        Detach::Slack
    } else if path == "/v1/ask" || (path.starts_with("/v1/threads/") && path.ends_with("/ask")) {
        Detach::Stream
    } else {
        Detach::No
    }
}

/// A response body that keeps the request in flight until it ends or is dropped.
struct Tracked {
    inner: std::pin::Pin<Box<BodyDataStream>>,
    guard: Option<RequestGuard>,
    activity: Activity,
    /// Holds the process up for this long when the body is dropped before it ended.
    hold_if_cut: Option<Duration>,
    ended: bool,
}

impl Stream for Tracked {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let polled = self.inner.as_mut().poll_next(cx);
        if let std::task::Poll::Ready(None) = polled {
            self.ended = true;
            self.guard = None;
        }
        polled
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        if !self.ended
            && let Some(d) = self.hold_if_cut
        {
            self.activity.hold_for(d);
        }
    }
}

#[derive(Clone)]
struct Layer {
    activity: Activity,
    due: Arc<IdleMonitor>,
}

// --------------------------------------------------------------------------- build (spec 0215)

/// The commit this binary was built from, set at compile time by the image build
/// (`--build-arg KO_BUILD_COMMIT=...` in `deploy/fly/Dockerfile.server`). `/healthz` shows it so a
/// deploy can tell which build answers.
const BUILD_COMMIT: Option<&str> = option_env!("KO_BUILD_COMMIT");
/// When the image was built (UTC, RFC 3339), set the same way as [`BUILD_COMMIT`].
const BUILD_TIME: Option<&str> = option_env!("KO_BUILD_TIME");

/// A lowercase hex commit id of 7 to 64 characters (SHA-1 or SHA-256), else `unknown`.
fn commit_or_unknown(value: Option<&'static str>) -> &'static str {
    match value {
        Some(c)
            if (7..=64).contains(&c.len())
                && c.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
        {
            c
        }
        _ => "unknown",
    }
}

/// A UTC RFC 3339 time of at most 40 characters, else `unknown`.
fn time_or_unknown(value: Option<&'static str>) -> &'static str {
    match value {
        Some(t) if t.len() <= 40 && t.ends_with('Z') && DateTime::parse_from_rfc3339(t).is_ok() => {
            t
        }
        _ => "unknown",
    }
}

/// The commit `/healthz` reports: the build's, or `unknown` (a local build).
pub(crate) fn build_commit() -> &'static str {
    commit_or_unknown(BUILD_COMMIT)
}

/// The build time `/healthz` reports, or `unknown`.
pub(crate) fn build_time() -> &'static str {
    time_or_unknown(BUILD_TIME)
}

async fn track(State(layer): State<Layer>, req: Request, next: Next) -> Response {
    // The probe is not activity: health checks and the scheduled wake must not keep the
    // process up, and must not be what keeps it from exiting.
    if req.method() == Method::GET && req.uri().path() == "/healthz" {
        let due = layer
            .due
            .next_due()
            .await
            .map(|d| d.to_rfc3339_opts(SecondsFormat::Secs, true));
        return axum::Json(serde_json::json!({
            "status": "ok",
            "next_due_at": due,
            "commit": build_commit(),
            "built_at": build_time(),
        }))
        .into_response();
    }
    let detach = classify(req.uri().path());
    let guard = layer.activity.begin();
    let response = next.run(req).await;
    if detach == Detach::Slack {
        layer.activity.hold_for(DETACHED_ALLOWANCE);
    }
    let (parts, body) = response.into_parts();
    // A body of known size is already complete: the response is only waiting to be written, and
    // the graceful stop waits for that. Only a stream needs the guard to follow it.
    if body.size_hint().exact().is_some() {
        drop(guard);
        return Response::from_parts(parts, body);
    }
    let tracked = Tracked {
        inner: Box::pin(body.into_data_stream()),
        guard: Some(guard),
        activity: layer.activity.clone(),
        hold_if_cut: (detach == Detach::Stream).then_some(DETACHED_ALLOWANCE),
        ended: false,
    };
    Response::from_parts(parts, Body::from_stream(tracked))
}

/// Wraps `app` so that every request except `/healthz` counts as in flight until its response
/// body is finished (a stream, until it ends or the client leaves), and `GET /healthz` answers
/// `{"status":"ok","next_due_at":<time or null>,"commit":<id or "unknown">,"built_at":<time or
/// "unknown">}`: a timestamp and the build, no tenant detail.
///
/// Two kinds of work outlive their response: the engine task behind `/v1/ask` and
/// `/v1/threads/{id}/ask` keeps running when the client leaves early, and Slack handlers run on
/// a task after the event is acknowledged. The server cannot see those tasks, so it holds the
/// process up for [`DETACHED_ALLOWANCE`] after such a stream is cut and after every Slack
/// request.
pub fn instrument(app: Router, activity: Activity, monitor: Arc<IdleMonitor>) -> Router {
    app.layer(middleware::from_fn_with_state(
        Layer {
            activity,
            due: monitor,
        },
        track,
    ))
}

#[cfg(test)]
mod build_tests {
    use super::{commit_or_unknown, time_or_unknown};

    #[test]
    fn a_build_commit_is_a_hex_id_or_unknown() {
        let sha256 = "196e48469f1c2b1b0d2f1d8e7c6b5a4f3e2d1c0b9a8f7e6d5c4b3a2f1e0d9c8b";
        assert_eq!(commit_or_unknown(Some(sha256)), sha256);
        assert_eq!(commit_or_unknown(Some("196e484")), "196e484");
        for bad in ["", "unknown", "196e48", "196E484", "196e484 x", "<script>"] {
            assert_eq!(commit_or_unknown(Some(bad)), "unknown", "{bad:?}");
        }
        assert_eq!(commit_or_unknown(None), "unknown");
        let long: &'static str = Box::leak("a".repeat(65).into_boxed_str());
        assert_eq!(commit_or_unknown(Some(long)), "unknown");
    }

    #[test]
    fn a_build_time_is_a_utc_time_or_unknown() {
        assert_eq!(
            time_or_unknown(Some("2026-12-14T10:00:00Z")),
            "2026-12-14T10:00:00Z"
        );
        for bad in [
            "",
            "unknown",
            "2026-12-14",
            "2026-12-14T10:00:00+01:00",
            "yesterday",
        ] {
            assert_eq!(time_or_unknown(Some(bad)), "unknown", "{bad:?}");
        }
        assert_eq!(time_or_unknown(None), "unknown");
    }
}
