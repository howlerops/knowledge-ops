//! Reusable serving and dev bootstrap, shared by `ko-server` and other host binaries
//! (for example the Omnigraph-backed server in `backends/omnigraph`).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ko_graph::{GraphError, ROLE_ADMIN};
use ko_kernel::{Person, PersonId, Region, TenantId};
use ko_models::{AnthropicChat, ModelSet, OpenAiCompatChat};
use ko_store::{Ref, StoreError};
use ko_worker::{Job, NewTenant, Runtime, RuntimeError, TenantRuntime};

use crate::auth::{DevTokens, Identity};
use crate::error::ApiError;
use crate::idle::{
    Activity, BackgroundDuty, Clock, Duty, ErasureDuty, Gate, IdleMonitor, IdlePolicy, JobsDuty,
    ServeOutcome, Shutdown, SlackRetryDuty, StopReason, SystemClock, WorkStatus, instrument,
    run_idle_loop, serve_until, shutdown_grace_from, wait_for_signal,
};
use crate::{ApiExtras, ApiState, router_with, router_with_ui_and};

/// The directory of the built web UI from `KO_UI_DIR`, when set and not blank.
pub fn ui_dir_from_env() -> Option<std::path::PathBuf> {
    env_var("KO_UI_DIR").map(std::path::PathBuf::from)
}

/// Serves `router(state)` on `addr` until SIGTERM, SIGINT or (when configured) idle exit; logs the
/// bound address only. When
/// `KO_UI_DIR` is set the built web UI is served from that directory on the same origin
/// (see [`serve_with_ui`]).
pub async fn serve(state: ApiState, addr: SocketAddr) -> std::io::Result<()> {
    serve_with_ui(state, addr, ui_dir_from_env()).await
}

/// [`serve`] with the UI directory given. A directory that is missing or has no `index.html`
/// is an error before anything is bound.
pub async fn serve_with_ui(
    state: ApiState,
    addr: SocketAddr,
    ui_dir: Option<std::path::PathBuf>,
) -> std::io::Result<()> {
    serve_with(state, ApiExtras::default(), addr, ui_dir).await
}

/// What a stop and an idle exit need, read once at start (see [`ServeSettings::from_env`]).
#[derive(Clone)]
pub struct ServeSettings {
    /// `KO_SHUTDOWN_GRACE_SECONDS` (default 25).
    pub grace: Duration,
    /// `KO_EXIT_WHEN_IDLE_SECONDS` and `KO_WAKE_INTERVAL_SECONDS`.
    pub idle: IdlePolicy,
    /// `KO_TICK_SECS` (default 900; 0 turns it off): how often a `Job::Tick` is queued for each
    /// tenant this process serves. `None`: off.
    pub tick: Option<Duration>,
    pub clock: Arc<dyn Clock>,
}

impl ServeSettings {
    /// Reads the four variables above from the process environment.
    pub fn from_env() -> std::io::Result<Self> {
        Self::from_lookup(&env_var)
    }

    pub fn from_lookup(get: &dyn Fn(&str) -> Option<String>) -> std::io::Result<Self> {
        Ok(Self {
            grace: shutdown_grace_from(get).map_err(std::io::Error::other)?,
            idle: IdlePolicy::from_env(get).map_err(std::io::Error::other)?,
            tick: tick_interval_from(get).map_err(std::io::Error::other)?,
            clock: Arc::new(SystemClock),
        })
    }
}

/// [`serve_with_ui`] with quotas and Slack (see [`ApiExtras`]), and the UI directory read from
/// `KO_UI_DIR` when `ui_dir` is `None` is the caller's choice: pass [`ui_dir_from_env`].
///
/// Stops on SIGTERM or SIGINT: no new connections, requests in flight and the running job finish
/// within `KO_SHUTDOWN_GRACE_SECONDS`, then it returns `Ok`. With `KO_EXIT_WHEN_IDLE_SECONDS` set
/// it also stops by itself when nothing needs it (see [`crate::idle`] and `docs/DEPLOY-FLY.md`).
pub async fn serve_with(
    state: ApiState,
    extras: ApiExtras,
    addr: SocketAddr,
    ui_dir: Option<std::path::PathBuf>,
) -> std::io::Result<()> {
    let settings = ServeSettings::from_env()?;
    bootstrap_first_admin(&state).await?;
    crate::workspace::spawn_from_env(&state, extras.dev.requests.clone());
    crate::startup::mark("first admin checked");
    // A port bound early (see `crate::early`) stops with the same switch the signals pull.
    let shutdown = crate::early::shutdown_for(addr).unwrap_or_default();
    let signals = {
        let shutdown = shutdown.clone();
        tokio::spawn(async move { shutdown.trigger(wait_for_signal().await) })
    };
    let result = serve_with_settings(state, extras, addr, ui_dir, settings, shutdown).await;
    signals.abort();
    result.map(|_| ())
}

/// `KO_BOOTSTRAP_ADMIN_EMAIL` (spec 0208): when set, the workspace `KO_DEV_TENANT` (default `dev`)
/// gets that address as an admin member if it has no active admin member. Read from the
/// environment only; the address is never logged. An address that is not one stops the start.
async fn bootstrap_first_admin(state: &ApiState) -> std::io::Result<()> {
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let Some(email) = set("KO_BOOTSTRAP_ADMIN_EMAIL") else {
        return Ok(());
    };
    let slug = set("KO_DEV_TENANT").unwrap_or_else(|| "dev".to_owned());
    match crate::members::bootstrap_admin(state, slug.trim(), &email).await {
        Ok(outcome) => {
            tracing::info!(?outcome, "KO_BOOTSTRAP_ADMIN_EMAIL checked");
            Ok(())
        }
        Err(e) => Err(std::io::Error::other(format!(
            "KO_BOOTSTRAP_ADMIN_EMAIL: {}",
            e.message
        ))),
    }
}

/// How often a server process checks for erasures whose purge did not run (and queues it again).
pub const PURGE_CHECK_INTERVAL: Duration = Duration::from_secs(1800);

/// [`serve_with`] with the settings and the stop switch given, so a host or a test can stop it
/// without a signal. Returns how it stopped.
pub async fn serve_with_settings(
    state: ApiState,
    extras: ApiExtras,
    addr: SocketAddr,
    ui_dir: Option<std::path::PathBuf>,
    settings: ServeSettings,
    shutdown: Shutdown,
) -> std::io::Result<ServeOutcome> {
    let runtime = state.runtime.clone();
    let inline = state.worker_inline;
    let slack = extras.slack.clone();
    let app = match &ui_dir {
        Some(dir) => router_with_ui_and(state, dir, extras).map_err(std::io::Error::other)?,
        None => router_with(state, extras),
    };

    // What the idle monitor asks before it lets the process exit.
    let activity = Activity::new(settings.clock.clone());
    let purge_gate = Gate::new("purge_check_first_pass");
    let slack_duty = slack
        .as_ref()
        .map(|_| SlackRetryDuty::new(SLACK_RETRY_INTERVAL));
    let scheduler = settings
        .tick
        .map(|interval| TickScheduler::new(runtime.clone(), interval, settings.clock.clone()));
    let mut duties: Vec<Arc<dyn Duty>> = vec![
        Arc::new(JobsDuty::new(runtime.queue().clone())),
        ErasureDuty::new(runtime.clone(), activity.clone()),
        purge_gate.clone(),
        Arc::new(BackgroundDuty),
    ];
    if let Some(duty) = &slack_duty {
        duties.push(duty.clone());
    }
    if let Some(scheduler) = &scheduler {
        let horizon = settings
            .idle
            .wake_interval
            .unwrap_or(DEFAULT_SCHEDULE_HORIZON);
        duties.push(TickDuty::new(
            runtime.clone(),
            scheduler.clone(),
            activity.clone(),
            horizon,
        ));
    }
    let monitor = Arc::new(IdleMonitor::new(
        settings.idle,
        settings.clock.clone(),
        activity.clone(),
        duties,
    ));
    let app = instrument(app, activity, monitor.clone());

    // The timers stop after the requests and jobs have finished, not with the signal.
    let tasks_stop = Shutdown::new();
    let mut tasks = Vec::new();
    // Queued work is drained on an interval, so it does not wait for the next request (spec 0075).
    if inline {
        tasks.push(spawn_stoppable_drain(
            runtime.clone(),
            drain_interval(),
            tasks_stop.clone(),
        ));
    }
    // Scheduled work (connector syncs, scheduled skills, popular packs) runs from `Job::Tick`.
    // It stops queueing as soon as the stop begins, not after the jobs have finished.
    if let Some(scheduler) = scheduler {
        tasks.push(spawn_ticks(scheduler, shutdown.clone()));
        tracing::info!(
            tick_seconds = settings.tick.map(|d| d.as_secs()),
            "scheduled tick is on"
        );
    } else {
        tracing::info!("scheduled tick is off (KO_TICK_SECS=0)");
    }
    // Erasures whose purge did not run are queued again, at every start and on a timer.
    tasks.push(spawn_purge_checks(
        runtime.clone(),
        purge_gate,
        PURGE_CHECK_INTERVAL,
        tasks_stop.clone(),
    ));
    // Replies Slack refused to delete after an erasure are tried again on a timer (spec 0077),
    // and once at every start: some may have fallen due while the Machine slept.
    if let (Some(surface), Some(duty)) = (slack.clone(), slack_duty) {
        tasks.push(spawn_slack_duty(
            surface,
            duty,
            SLACK_RETRY_INTERVAL,
            tasks_stop.clone(),
        ));
    }
    if settings.idle.exit_after.is_some() {
        let every = settings
            .idle
            .exit_after
            .map_or(Duration::from_secs(5), |d| {
                (d / 4).clamp(Duration::from_secs(1), Duration::from_secs(10))
            });
        tasks.push(tokio::spawn(run_idle_loop(
            monitor.clone(),
            shutdown.clone(),
            every,
        )));
        tracing::info!(
            exit_after_seconds = settings.idle.exit_after.map(|d| d.as_secs()),
            wake_interval_seconds = settings.idle.wake_interval.map(|d| d.as_secs()),
            "idle exit is on"
        );
    }

    // The peer address is what the sign-in rate limit keys on.
    let outcome = match crate::early::take(addr) {
        // The port is already bound and serving the UI files: hand the full router over.
        Some(early) => {
            tracing::info!(addr = %early.addr(), ui = ui_dir.is_some(), "listening");
            crate::startup::mark("listening");
            crate::startup::write_report();
            early.serve(app, shutdown.clone(), settings.grace).await
        }
        None => {
            let listener = tokio::net::TcpListener::bind(addr).await?;
            let bound = listener.local_addr()?;
            tracing::info!(addr = %bound, ui = ui_dir.is_some(), "listening");
            crate::startup::mark("listening");
            crate::startup::write_report();
            serve_until(listener, app, shutdown.clone(), settings.grace).await
        }
    };
    let stopped_at = shutdown.state().map(|(_, at)| at);
    let remaining =
        |grace: Duration| stopped_at.map_or(grace, |at| grace.saturating_sub(at.elapsed()));
    match &outcome {
        Ok(o) if o.grace_exceeded => tracing::warn!(
            reason = o.reason.as_str(),
            grace_seconds = settings.grace.as_secs(),
            "shutdown: requests were still in flight when the grace period ended"
        ),
        Ok(o) => tracing::info!(reason = o.reason.as_str(), "shutting down"),
        Err(_) => {}
    }
    // Requests are done. Let queued and running jobs finish inside what is left of the grace
    // period: a job cut off here stays queued only on a durable queue (see `docs/DEPLOY-FLY.md`).
    if inline {
        finish_jobs(&runtime, remaining(settings.grace)).await;
    }
    if let Some(surface) = slack {
        let _ = tokio::time::timeout(remaining(settings.grace), surface.drain()).await;
    }
    tasks_stop.trigger(StopReason::Requested);
    for mut task in tasks {
        if tokio::time::timeout(Duration::from_secs(2), &mut task)
            .await
            .is_err()
        {
            task.abort();
        }
    }
    // Background work the runtime started (text index catch-ups, spec 0146) ends before the
    // process does. A catch-up cut off here is redone by the next search.
    let _ = tokio::time::timeout(
        remaining(settings.grace).max(Duration::from_secs(2)),
        runtime.shutdown(),
    )
    .await;
    outcome
}

// ------------------------------------------------------------------------------------ tick

/// How often a tick is queued for each served tenant (`KO_TICK_SECS`) unless configured.
///
/// What `Job::Tick` (ko-worker `worker.rs`) does per tenant, and what each duty assumes:
///
/// - queues `RunSkill` for every scheduled skill `SkillEngine::due` reports (cron, minute
///   resolution; a skill never run before fires for a cron time in the last hour);
/// - queues one `Sync` per connector, every time: there is no per-connector interval, so the
///   tick interval IS the sync cadence;
/// - the purge retry check (`purge_tick`: an erasure pending over an hour is queued again);
/// - rebuilds Node packs of the 20 most asked subjects when over 24 hours old.
///
/// Fifteen minutes keeps a scheduled skill within a quarter hour of its cron time, is well
/// inside the hour the purge retry waits and the 24 hours of the pack refresh, and makes a
/// connector pull four times an hour, which is the usual polling rate for a tracker or a wiki.
/// A tick with nothing due reads the graph a few times and makes no model call: the model
/// is used only by the jobs a tick queues (a skill run, and the ingest of new connector
/// sources), and a pack rebuild is a no-op when nothing changed.
pub const DEFAULT_TICK: Duration = Duration::from_secs(900);

/// How far ahead the tick duty looks for a due scheduled skill when no wake interval is set.
pub const DEFAULT_SCHEDULE_HORIZON: Duration = Duration::from_secs(7 * 86_400);

/// `KO_TICK_SECS`: seconds between the ticks queued for each served tenant, 30 to 86400
/// (default 900). `0` turns scheduled work off (`None`).
pub fn tick_interval_from(
    get: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<Duration>, String> {
    let raw = get("KO_TICK_SECS")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    match raw {
        None => Ok(Some(DEFAULT_TICK)),
        Some(v) => match v.parse::<u64>() {
            Ok(0) => Ok(None),
            Ok(n) if (30..=86_400).contains(&n) => Ok(Some(Duration::from_secs(n))),
            _ => Err(
                "KO_TICK_SECS must be 0 (off) or a whole number of seconds from 30 to 86400"
                    .to_owned(),
            ),
        },
    }
}

#[derive(Default)]
struct TickState {
    /// When this process last queued a tick for the tenant.
    last: BTreeMap<TenantId, DateTime<Utc>>,
    /// A pass has looked at every served tenant without a failure.
    first_pass_done: bool,
}

/// Queues `Job::Tick` for every tenant this process serves, at most one unfinished (queued or
/// leased) per tenant and at most one per interval, from an injectable clock.
///
/// Pile-up: a tick is queued only when the queue lists no unfinished tick for the tenant
/// (`JobQueue::unfinished`, which both the memory queue and the Postgres queue implement), so a
/// slow tick, a stopped worker, or a restart over a durable queue never stacks them. A queue
/// that cannot list would see none and rely on the interval alone.
///
/// Several processes: the tenants come from `Runtime::served_tenants`, those whose graph this
/// process holds, so a tick is never queued for a tenant another process serves, and each
/// process leases only its own tenants' ticks (`next_for`). If two processes did serve the same
/// tenant, both could pass the check at once and queue two ticks; a tick is idempotent, so the
/// cost is one extra pass over the tenant, not a pile.
///
/// On a store every process shares (`KO_STORE=postgres`, spec 0121) every process serves every
/// tenant, so this case is the normal one: each queues a tick per interval unless it sees one
/// unfinished in the shared queue. Two processes that look at the same moment both queue one;
/// the second tick can queue a scheduled skill that the first already queued and has not yet
/// run. The cost is a duplicate run of a skill, bounded by one per interval and process; closing
/// it needs a claim in the queue (`ko-worker` or `ko-control-pg`), not here.
pub struct TickScheduler {
    runtime: Runtime,
    interval: Duration,
    clock: Arc<dyn Clock>,
    state: Mutex<TickState>,
}

impl TickScheduler {
    pub fn new(runtime: Runtime, interval: Duration, clock: Arc<dyn Clock>) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            interval,
            clock,
            state: Mutex::new(TickState::default()),
        })
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    fn state(&self) -> std::sync::MutexGuard<'_, TickState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The first moment this process would queue the tenant's next tick (`now` if it never has).
    pub fn next_tick_at(&self, tenant: TenantId, now: DateTime<Utc>) -> DateTime<Utc> {
        let step = chrono::Duration::from_std(self.interval).unwrap_or(chrono::Duration::MAX);
        self.state()
            .last
            .get(&tenant)
            .and_then(|last| last.checked_add_signed(step))
            .map_or(now, |at| at.max(now))
    }

    /// Whether a pass has looked at every served tenant without a failure.
    pub fn first_pass_done(&self) -> bool {
        self.state().first_pass_done
    }

    /// One pass: queues a tick for each served, active tenant that has none unfinished and
    /// whose interval has passed. Returns how many it queued. A tenant that cannot be read or
    /// a queue that refuses is logged and tried again at the next pass.
    pub async fn pass(&self) -> usize {
        let now = self.clock.now();
        let step = chrono::Duration::from_std(self.interval).unwrap_or(chrono::Duration::MAX);
        let queue = self.runtime.queue().clone();
        let unfinished = queue.unfinished().await;
        let mut queued = 0;
        let mut complete = true;
        for id in self.runtime.served_tenants().await {
            match self.runtime.registry().get(id).await {
                Ok(Some(t)) if t.status == ko_control::TenantStatus::Active => {}
                // Suspended and the like: a tick would fail on the active gate.
                Ok(_) => continue,
                Err(_) => {
                    complete = false;
                    continue;
                }
            }
            if unfinished
                .iter()
                .any(|q| matches!(q.job, Job::Tick { tenant } if tenant == id))
            {
                continue;
            }
            let waiting = self
                .state()
                .last
                .get(&id)
                .is_some_and(|last| last.checked_add_signed(step).is_some_and(|at| at > now));
            if waiting {
                continue;
            }
            match queue.enqueue(Job::Tick { tenant: id }).await {
                Ok(_) => {
                    self.state().last.insert(id, now);
                    queued += 1;
                }
                Err(e) => {
                    tracing::warn!(tenant = %id, error = %e, "cannot queue the scheduled tick");
                    complete = false;
                }
            }
        }
        self.state().first_pass_done = complete;
        queued
    }
}

/// How often the scheduler looks at the tenants (a tenant created while the server is up gets
/// its first tick within this time).
const TICK_LOOK: Duration = Duration::from_secs(60);

/// Runs [`TickScheduler::pass`] at once and then on a timer, until `stop`.
pub fn spawn_ticks(scheduler: Arc<TickScheduler>, stop: Shutdown) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(scheduler.interval().min(TICK_LOOK));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = timer.tick() => { scheduler.pass().await; }
                _ = stop.triggered() => return,
            }
        }
    })
}

/// How long [`TickDuty`] reuses its answer when nothing has happened in between.
const TICK_TTL: Duration = Duration::from_secs(60);

/// The scheduled work the tick would do, as the idle monitor sees it.
///
/// - Until the scheduler's first pass has finished: busy.
/// - Per served tenant, the earliest of: a connector sync at the tenant's next tick (the tick
///   syncs every connector, so a tenant with connectors always has one coming), and the first
///   scheduled skill due within the look-ahead, no earlier than the next tick (the tick is what
///   queues it). The timer alone is not a duty: with no connector and no due skill the process
///   may exit and the scheduled wake starts the tick again.
/// - Anything that cannot be read: busy.
///
/// So with connectors, a process whose tick interval is shorter than `KO_WAKE_INTERVAL_SECONDS`
/// never goes idle (a sync is always due before the wake); set `KO_TICK_SECS` to at least the
/// wake interval to let it sleep between wakes. The look-ahead is the wake interval, or seven
/// days when none is set. The skill's time is found with `SkillEngine::due`, the only question
/// the worker answers, by sampling and halving to a minute (see `first_due_skill`): one read for
/// a tenant with no scheduled skill, a few dozen for one that has, and the answer is reused for
/// a minute unless a request has arrived.
pub struct TickDuty {
    runtime: Runtime,
    scheduler: Arc<TickScheduler>,
    activity: Activity,
    horizon: Duration,
    cache: Mutex<Option<(DateTime<Utc>, u64, WorkStatus)>>,
}

impl TickDuty {
    pub fn new(
        runtime: Runtime,
        scheduler: Arc<TickScheduler>,
        activity: Activity,
        horizon: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            scheduler,
            activity,
            horizon,
            cache: Mutex::new(None),
        })
    }

    async fn read(&self, now: DateTime<Utc>) -> WorkStatus {
        let end = chrono::Duration::from_std(self.horizon)
            .ok()
            .and_then(|h| now.checked_add_signed(h))
            .unwrap_or(DateTime::<Utc>::MAX_UTC);
        let mut earliest: Option<(DateTime<Utc>, &'static str)> = None;
        let mut note = |at: DateTime<Utc>, what: &'static str| {
            if earliest.is_none_or(|(e, _)| at < e) {
                earliest = Some((at, what));
            }
        };
        for id in self.runtime.served_tenants().await {
            match self.runtime.registry().get(id).await {
                Ok(Some(t)) if t.status == ko_control::TenantStatus::Active => {}
                Ok(_) => continue,
                Err(_) => return WorkStatus::Busy("tick_unreadable"),
            }
            let Ok(tenant) = self.runtime.tenant(id).await else {
                return WorkStatus::Busy("tick_unreadable");
            };
            let next_tick = self.scheduler.next_tick_at(id, now);
            if !tenant.connectors.is_empty() {
                note(next_tick, "connector_sync_due");
            }
            match first_due_skill(&tenant, now, end).await {
                Ok(Some(at)) => note(at.max(next_tick), "scheduled_skill_due"),
                Ok(None) => {}
                Err(()) => return WorkStatus::Busy("tick_unreadable"),
            }
        }
        match earliest {
            Some((at, what)) if at <= now => WorkStatus::Busy(what),
            Some((at, what)) => WorkStatus::DueAt { at, what },
            None => WorkStatus::Idle,
        }
    }
}

/// The first moment in `[now, end]` at which a scheduled skill is due, to the minute; `now` if
/// one is due already; `None` if none is by `end` (or the tenant has no enabled scheduled skill,
/// which is looked up first so the common case costs one read).
///
/// The worker only answers "what is due at `t`" (`SkillEngine::due`). For a skill that has run
/// that is monotone in `t`; for one that never ran it is true only for a cron time in the
/// hour before `t`. So the look-ahead is sampled every 55 minutes (a window never fits between
/// two samples) and the first true sample is narrowed by halving to a minute. A skill whose
/// audience is empty is never due and so never reported.
async fn first_due_skill(
    tenant: &TenantRuntime,
    now: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, ()> {
    let sys = tenant.system_ctx();
    let unreadable = |e: &dyn std::fmt::Display| {
        tracing::warn!(error = %e, "cannot read the scheduled skills");
    };
    let view = tenant
        .graph
        .view(&sys, &Ref::main())
        .await
        .map_err(|e| unreadable(&e))?;
    let skills = tenant
        .skills
        .list(&view)
        .await
        .map_err(|e| unreadable(&e))?;
    let scheduled = skills.iter().any(|s| {
        let def = &s.get().value;
        def.enabled
            && def
                .triggers
                .iter()
                .any(|t| matches!(t, ko_kernel::Trigger::Schedule { .. }))
    });
    if !scheduled {
        return Ok(None);
    }
    if due_skills_at(tenant, &sys, now).await? {
        return Ok(Some(now));
    }
    let step = chrono::Duration::minutes(55);
    let mut lo = now;
    while lo < end {
        let hi = (lo + step).min(end);
        if due_skills_at(tenant, &sys, hi).await? {
            let (mut lo, mut hi) = (lo, hi);
            while hi - lo > chrono::Duration::seconds(60) {
                let mid = lo + (hi - lo) / 2;
                if due_skills_at(tenant, &sys, mid).await? {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            return Ok(Some(hi));
        }
        lo = hi;
    }
    Ok(None)
}

async fn due_skills_at(
    tenant: &TenantRuntime,
    sys: &ko_kernel::TenantCtx,
    at: DateTime<Utc>,
) -> Result<bool, ()> {
    tenant
        .skills
        .due(sys, at)
        .await
        .map(|d| !d.is_empty())
        .map_err(|e| {
            tracing::warn!(error = %e, "cannot read the scheduled skills");
        })
}

#[async_trait::async_trait]
impl Duty for TickDuty {
    async fn status(&self, now: DateTime<Utc>) -> WorkStatus {
        if !self.scheduler.first_pass_done() {
            return WorkStatus::Busy("tick_first_pass");
        }
        let epoch = self.activity.epoch();
        if let Some((at, seen, status)) = *self.cache.lock().unwrap_or_else(|e| e.into_inner())
            && seen == epoch
            && now >= at
            && now < at + chrono::Duration::from_std(TICK_TTL).unwrap_or_default()
        {
            return status;
        }
        let status = self.read(now).await;
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, epoch, status));
        status
    }
}

/// Runs queued jobs until nothing waiting is left for a tenant this process serves, or `limit`
/// ends. Jobs of other tenants wait for their own process and are not waited for.
async fn finish_jobs(runtime: &Runtime, limit: Duration) {
    let worker = crate::routes::server_worker(runtime.clone());
    let finished = tokio::time::timeout(limit, async {
        loop {
            worker.run_until_idle(Utc::now()).await;
            let served = runtime.served_tenants().await;
            // A job held back until its time (a pack refresh, spec 0164) is not waited for: a
            // durable queue offers it after the restart, when it is due.
            let now = Utc::now();
            let waiting = runtime
                .queue()
                .unfinished()
                .await
                .into_iter()
                .filter(|q| served.contains(&q.job.tenant()) && !q.job.is_held_at(now))
                .count();
            if waiting == 0 {
                return;
            }
            // Another drain holds a job's lane: wait for it to finish.
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    if finished.is_err() {
        tracing::warn!(
            "shutdown: jobs were still running when the grace period ended; a durable queue \
             offers them again when their lease ends, a memory queue loses them"
        );
    }
}

fn drain_interval() -> Duration {
    match job_poll_from(&env_var) {
        Ok(i) => i,
        Err(message) => {
            tracing::warn!("{message}; using {} seconds", DEFAULT_JOB_POLL.as_secs());
            DEFAULT_JOB_POLL
        }
    }
}

/// The background drain, once at start and then every `interval`, until `stop`. A drain that is
/// running when the stop comes finishes first.
fn spawn_stoppable_drain(
    runtime: Runtime,
    interval: Duration,
    stop: Shutdown,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let worker = crate::routes::server_worker(runtime);
        let mut timer = tokio::time::interval(interval);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // The first tick is immediate: work queued before a start (a durable queue) does
            // not wait one interval.
            tokio::select! {
                _ = timer.tick() => { worker.drain(Utc::now()).await; }
                _ = stop.triggered() => return,
            }
        }
    })
}

/// One look at every tenant this process holds: an erasure pending past the retry age with no
/// purge job waiting is queued again. Returns false when any tenant could not be read.
async fn purge_pass(runtime: &Runtime, now: DateTime<Utc>) -> bool {
    let mut complete = true;
    for id in runtime.served_tenants().await {
        match runtime.registry().get(id).await {
            Ok(Some(t)) if t.status == ko_control::TenantStatus::Active => {}
            Ok(_) => continue,
            Err(_) => {
                complete = false;
                continue;
            }
        }
        match runtime.tenant(id).await {
            Ok(tenant) => {
                if let Err(e) = tenant.purge_tick(now).await {
                    tracing::warn!(tenant = %id, error = %e, "purge retry check failed");
                    complete = false;
                }
            }
            Err(e) => {
                tracing::warn!(tenant = %id, error = %e, "purge retry check could not open the tenant");
                complete = false;
            }
        }
    }
    complete
}

fn spawn_purge_checks(
    runtime: Runtime,
    gate: Arc<Gate>,
    interval: Duration,
    stop: Shutdown,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(interval);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = timer.tick() => {
                    let complete = purge_pass(&runtime, Utc::now()).await;
                    gate.set_open(complete);
                }
                _ = stop.triggered() => return,
            }
        }
    })
}

fn spawn_slack_duty(
    surface: ko_slack::SlackSurface,
    duty: Arc<SlackRetryDuty>,
    interval: Duration,
    stop: Shutdown,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(interval);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = timer.tick() => {
                    let now = Utc::now();
                    let mut pending = false;
                    for (tenant, replies) in surface.retry_pending_deletions(now).await {
                        pending |= replies.pending > 0;
                        if replies.deleted + replies.pending + replies.failed > 0 {
                            tracing::info!(
                                tenant = %tenant,
                                deleted = replies.deleted,
                                pending = replies.pending,
                                failed = replies.failed,
                                "slack reply deletions retried"
                            );
                        }
                    }
                    duty.record_pass(now, pending);
                }
                _ = stop.triggered() => return,
            }
        }
    })
}

/// How often refused Slack reply deletions are retried.
pub const SLACK_RETRY_INTERVAL: Duration = Duration::from_secs(300);

/// How often a server process polls the job queue (`KO_JOB_POLL_SECS`), unless configured.
pub const DEFAULT_JOB_POLL: Duration = Duration::from_secs(5);

/// How long a leased job stays invisible to other processes (`KO_JOB_LEASE_SECS`) unless
/// configured: 30 seconds (spec 0111; it was 300). The process that runs a job renews the lease
/// every third of it (10 s) while the job is running, so the lease no longer has to outlast
/// the longest job: it is the time after which the job of a process that died is offered again.
pub const DEFAULT_JOB_LEASE: Duration = Duration::from_secs(30);

/// `KO_INGEST_COALESCE`: how many sources of a tenant's waiting saves one ingest may take
/// together (spec 0111), 1 to 100; 1 turns coalescing off. Default
/// [`ko_worker::MAX_COALESCED_SOURCES`] (20). Sources are only grouped with others of the same
/// visibility (same scopes and labels), whatever the value.
pub fn ingest_coalesce_from(get: &dyn Fn(&str) -> Option<String>) -> Result<usize, String> {
    match get("KO_INGEST_COALESCE")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        None => Ok(ko_worker::MAX_COALESCED_SOURCES),
        Some(v) => match v.parse::<usize>() {
            Ok(n) if (1..=100).contains(&n) => Ok(n),
            _ => {
                Err("KO_INGEST_COALESCE must be a whole number from 1 to 100 (1 = off)".to_owned())
            }
        },
    }
}

/// How long after a save the packs it made stale are rebuilt, unless configured (spec 0164,
/// ADR 0018): 30 seconds. The refresh is due this long after the first save it covers, which
/// leaves the rest of ADR 0018's 60-second bound for the run and the poll that starts it.
pub const DEFAULT_PACK_REFRESH_DELAY: Duration = Duration::from_secs(30);

/// `KO_PACK_REFRESH_DELAY_SECS`: seconds between a save and the rebuild of the packs it made
/// stale, 0 to 3600 (default 30). 0 rebuilds them inside the save's own job, as before the
/// delay existed. The library default is 0; the server's is 30.
pub fn pack_refresh_delay_from(get: &dyn Fn(&str) -> Option<String>) -> Result<Duration, String> {
    seconds_setting(
        get,
        "KO_PACK_REFRESH_DELAY_SECS",
        DEFAULT_PACK_REFRESH_DELAY,
        0..=3600,
    )
}

fn seconds_setting(
    get: &dyn Fn(&str) -> Option<String>,
    name: &str,
    default: Duration,
    range: std::ops::RangeInclusive<u64>,
) -> Result<Duration, String> {
    match get(name)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        None => Ok(default),
        Some(v) => match v.parse::<u64>() {
            Ok(n) if range.contains(&n) => Ok(Duration::from_secs(n)),
            _ => Err(format!(
                "{name} must be a whole number of seconds from {} to {}",
                range.start(),
                range.end()
            )),
        },
    }
}

/// `KO_JOB_POLL_SECS`: seconds between background drains of the job queue, 1 to 3600 (default 5).
pub fn job_poll_from(get: &dyn Fn(&str) -> Option<String>) -> Result<Duration, String> {
    seconds_setting(get, "KO_JOB_POLL_SECS", DEFAULT_JOB_POLL, 1..=3600)
}

/// `KO_JOB_LEASE_SECS`: how long a leased job stays invisible to other processes, 30 to 86400
/// (default 30). The runner renews it every third of this while the job runs, so it need not
/// exceed the longest job; it is how long a dead process's job waits to be offered again.
/// For `PgQueue::with_lease`; `ko_api::assemble` should pass it (see the report of spec 0075).
pub fn job_lease_from(get: &dyn Fn(&str) -> Option<String>) -> Result<Duration, String> {
    seconds_setting(get, "KO_JOB_LEASE_SECS", DEFAULT_JOB_LEASE, 30..=86_400)
}

/// Drains the job queue once for every tick received, until the sender is dropped. The
/// interval lives in the caller (a timer in production, an explicit send in tests).
pub async fn drain_on(runtime: Runtime, mut ticks: tokio::sync::mpsc::Receiver<()>) {
    let worker = crate::routes::server_worker(runtime);
    while ticks.recv().await.is_some() {
        worker.drain(Utc::now()).await;
    }
}

/// Starts the background drain: one tick per `interval` (a tick that arrives while a drain is
/// running is dropped, not queued). Abort the handle to stop it.
pub fn spawn_drain(runtime: Runtime, interval: Duration) -> tokio::task::JoinHandle<()> {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(interval);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        timer.tick().await; // the first tick is immediate; a start-up drain is the caller's
        loop {
            timer.tick().await;
            if tx.is_closed() {
                break;
            }
            let _ = tx.try_send(());
        }
    });
    tokio::spawn(drain_on(runtime, rx))
}

/// Stand-in credential for providers whose real key is injected outside the process.
const PLACEHOLDER_KEY: &str = "placeholder-credential-injected-by-the-network";

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// The models for the server binaries, chosen by the process environment (see
/// [`models_from`]). Keys are never logged.
pub fn models_from_env() -> Result<ModelSet, ApiError> {
    models_from(&env_var)
}

/// Provider selection with injected variable lookups.
///
/// - `KO_PROVIDER=anthropic` (default): `ANTHROPIC_API_KEY` (required), `KO_MODEL`
///   (default `claude-fable-5-2`).
/// - `KO_PROVIDER=openai`: an OpenAI-compatible endpoint at `KO_OPENAI_BASE_URL` (default
///   `https://api.openai.com`), `KO_MODEL` (required), `OPENAI_API_KEY` (optional: some
///   environments inject the credential at the network layer, so a placeholder is used when
///   it is absent).
///
/// Embeddings stay on the local hash embedder.
pub fn models_from(get: &dyn Fn(&str) -> Option<String>) -> Result<ModelSet, ApiError> {
    let get = |name: &str| get(name).filter(|v| !v.trim().is_empty());
    let provider = get("KO_PROVIDER").unwrap_or_else(|| "anthropic".to_owned());
    match provider.trim().to_ascii_lowercase().as_str() {
        "anthropic" => {
            let key = get("ANTHROPIC_API_KEY").ok_or_else(|| {
                bad("ANTHROPIC_API_KEY is not set: the server needs a model; \
                     set it and start again")
            })?;
            let model = get("KO_MODEL").unwrap_or_else(|| "claude-fable-5-2".to_owned());
            Ok(ModelSet::offline(Arc::new(AnthropicChat::new(key, model))))
        }
        "openai" => {
            let model = get("KO_MODEL")
                .ok_or_else(|| bad("KO_MODEL is not set: KO_PROVIDER=openai needs a model name"))?;
            let base =
                get("KO_OPENAI_BASE_URL").unwrap_or_else(|| "https://api.openai.com".to_owned());
            let key = get("OPENAI_API_KEY").unwrap_or_else(|| PLACEHOLDER_KEY.to_owned());
            // `KO_MODEL_THINKING=off|on`: for OpenAI-compatible servers that take a
            // `thinking` switch (Z.ai). Unset sends nothing.
            let thinking = match get("KO_MODEL_THINKING").as_deref().map(str::trim) {
                None | Some("") => None,
                Some("off") => Some(false),
                Some("on") => Some(true),
                Some(_) => return Err(bad("KO_MODEL_THINKING must be `on` or `off`")),
            };
            Ok(ModelSet::offline(Arc::new(
                OpenAiCompatChat::new(base, Some(key), model).thinking(thinking),
            )))
        }
        _ => Err(bad("KO_PROVIDER must be `anthropic` or `openai`")),
    }
}

/// The dev tenant, its admin and the admin's bearer token. `Debug` hides the token.
#[derive(Clone)]
pub struct DevBootstrap {
    pub tenant_slug: String,
    pub admin_email: String,
    pub token: String,
}

impl std::fmt::Debug for DevBootstrap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevBootstrap")
            .field("tenant_slug", &self.tenant_slug)
            .field("admin_email", &self.admin_email)
            .field("token", &"..")
            .finish()
    }
}

fn bad(message: &str) -> ApiError {
    ApiError::bad_request(message.to_owned())
}

/// Ensures the dev tenant and admin exist and returns the authenticator for the token.
///
/// Idempotent: if the tenant slug already exists (a restart), it is reused, not
/// re-provisioned, and the admin person is found by email (added with the admin role if the
/// tenant has no such person). A tenant that exists but is not `Active` is an error.
pub async fn dev_bootstrap(
    runtime: &Runtime,
    cfg: &DevBootstrap,
    now: DateTime<Utc>,
) -> Result<DevTokens, ApiError> {
    let name = std::env::var("KO_DEV_TENANT_NAME").ok();
    dev_bootstrap_with(runtime, cfg, now, false, name.as_deref()).await
}

/// [`dev_bootstrap`] for a host whose graphs live in this process's memory (`ko-server`).
///
/// With a shared registry (`KO_DATABASE_URL`) the tenant outlives the process, its graph does
/// not: after a restart, or on a second server process, the registry names a tenant whose graph
/// this process does not have. Here that graph is created again, empty, with the admin in it
/// (the same person id every time, see [`admin_id`]), so a cookie session or a download ticket
/// made by one process names the same admin on another. Nothing is copied between processes:
/// each still holds its own graph (spec 0070). A host with persistent graphs must use
/// [`dev_bootstrap`], where a missing graph is an error: `ko-server` with `KO_STORE=postgres`
/// (spec 0121) does, because there the graph outlives the process with the tenant.
pub async fn dev_bootstrap_in_memory(
    runtime: &Runtime,
    cfg: &DevBootstrap,
    now: DateTime<Utc>,
) -> Result<DevTokens, ApiError> {
    let name = std::env::var("KO_DEV_TENANT_NAME").ok();
    dev_bootstrap_with(runtime, cfg, now, true, name.as_deref()).await
}

async fn dev_bootstrap_with(
    runtime: &Runtime,
    cfg: &DevBootstrap,
    now: DateTime<Utc>,
    rebuild_graph: bool,
    configured_name: Option<&str>,
) -> Result<DevTokens, ApiError> {
    let (local, domain) = cfg
        .admin_email
        .rsplit_once('@')
        .filter(|(l, d)| !l.is_empty() && !d.is_empty())
        .ok_or_else(|| bad("admin email is not an email address"))?;

    let identity = match runtime
        .registry()
        .by_slug(&cfg.tenant_slug)
        .await
        .map_err(RuntimeError::from)?
    {
        None => {
            let admin = new_admin(&cfg.tenant_slug, local, &cfg.admin_email);
            let admin_id = admin.id;
            let tenant = runtime
                .provision(
                    NewTenant {
                        slug: cfg.tenant_slug.clone(),
                        name: tenant_display_name(&cfg.tenant_slug, configured_name),
                        region: Region::new("dev"),
                        domains: vec![domain.to_owned()],
                        regulated: false,
                        admin,
                    },
                    now,
                )
                .await?;
            Identity {
                tenant: tenant.id,
                person: admin_id,
            }
        }
        Some(tenant) => {
            crate::startup::mark("tenant: found in the registry");
            rename_to_configured(runtime, &tenant, configured_name).await;
            crate::startup::mark("tenant: name checked");
            let rt = runtime.tenant(tenant.id).await?;
            crate::startup::mark("tenant: runtime built");
            let ctx = rt.system_ctx();
            let view = match rt.graph.view(&ctx, &Ref::main()).await {
                Ok(view) => view,
                Err(GraphError::Store(StoreError::GraphNotFound)) if rebuild_graph => {
                    tracing::warn!(
                        tenant = %cfg.tenant_slug,
                        "the tenant is registered but this process has no graph for it: \
                         creating an empty one"
                    );
                    let admin = new_admin(&cfg.tenant_slug, local, &cfg.admin_email);
                    rt.graph.bootstrap(&ctx, admin).await?;
                    rt.graph.view(&ctx, &Ref::main()).await?
                }
                Err(e) => return Err(e.into()),
            };
            crate::startup::mark("tenant: graph view open");
            let found = view
                .records::<Person>()
                .await?
                .into_iter()
                .find(|r| {
                    r.value
                        .email
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case(&cfg.admin_email))
                })
                .map(|r| r.value.id);
            crate::startup::mark("tenant: people read");
            let person = match found {
                Some(id) => id,
                None => {
                    let admin = new_admin(&cfg.tenant_slug, local, &cfg.admin_email);
                    let id = admin.id;
                    rt.graph.add_person(&ctx, admin, &[ROLE_ADMIN], &[]).await?;
                    id
                }
            };
            Identity {
                tenant: tenant.id,
                person,
            }
        }
    };

    // Spec 0196: the dev admin cannot be locked out. The erase route refuses this identity; a
    // marker written some other way is lifted at start, so a restart always brings it back.
    let rt = runtime.tenant(identity.tenant).await?;
    crate::startup::mark("tenant: runtime built again");
    rt.graph
        .restore_person(&rt.ctx(ko_kernel::Actor::System), identity.person, now)
        .await?;
    let tokens = DevTokens::new();
    tokens.insert_break_glass(&cfg.token, identity);
    Ok(tokens)
}

/// Renames an existing dev tenant to the configured name (`KO_DEV_TENANT_NAME`), so changing
/// the setting takes effect on a tenant created under another name. Logs one line when it
/// renames. Not set or blank: no change. The same name: no change and no log. A name the
/// registry refuses or a registry that cannot rename is logged and the server still starts
/// with the old name.
async fn rename_to_configured(
    runtime: &Runtime,
    tenant: &ko_control::Tenant,
    configured: Option<&str>,
) {
    let Some(name) = configured.map(str::trim).filter(|n| !n.is_empty()) else {
        return;
    };
    if tenant.name == name {
        return;
    }
    match runtime.registry().set_name(tenant.id, name).await {
        Ok(_) => tracing::info!(
            tenant = %tenant.slug,
            "renamed the dev tenant to KO_DEV_TENANT_NAME"
        ),
        Err(e) => tracing::warn!(
            tenant = %tenant.slug,
            error = %e,
            "cannot rename the dev tenant to KO_DEV_TENANT_NAME; keeping its name"
        ),
    }
}

/// The tenant's display name: `KO_DEV_TENANT_NAME` when set and not blank, else the slug with
/// its first letter capitalised.
fn tenant_display_name(slug: &str, configured: Option<&str>) -> String {
    match configured.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_owned(),
        None => display_name_of(slug),
    }
}

/// The display name for a dev admin: the local part of the email, first letter capitalised.
fn display_name_of(local: &str) -> String {
    let mut chars = local.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The id of a tenant's dev admin: fixed by the tenant slug and the email, so the processes of
/// one deployment that each create the admin in their own graph agree on who they are.
fn admin_id(slug: &str, email: &str) -> PersonId {
    const NAMESPACE: uuid::Uuid = uuid::Uuid::from_bytes([
        0x6b, 0x6f, 0x2d, 0x64, 0x65, 0x76, 0x2d, 0x61, 0x64, 0x6d, 0x69, 0x6e, 0x2d, 0x30, 0x37,
        0x30,
    ]);
    let name = format!("{slug}\0{}", email.to_ascii_lowercase());
    PersonId::from_uuid(uuid::Uuid::new_v5(&NAMESPACE, name.as_bytes()))
}

fn new_admin(slug: &str, local: &str, email: &str) -> Person {
    Person {
        id: admin_id(slug, email),
        display_name: display_name_of(local),
        email: Some(email.to_owned()),
        manager: None,
        locale: None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeSet;

    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use http_body_util::BodyExt;
    use ko_control::{MemoryMeter, MemoryRegistry, TenantRegistry};
    use ko_models::{MockChat, ModelSet};
    use ko_policy::PolicySet;
    use ko_skills::ActionRegistry;
    use ko_store::MemoryStore;
    use ko_worker::{FixedModels, MemoryQueue, NoConnectors, RuntimeParts};
    use tower::ServiceExt;

    use super::*;
    use crate::router;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn provider_selection() {
        // Default: anthropic, key required, model defaults.
        let err = models_from(&lookup(&[])).unwrap_err();
        assert!(err.message.contains("ANTHROPIC_API_KEY"));
        let set = models_from(&lookup(&[("ANTHROPIC_API_KEY", "k")])).unwrap();
        let info = set.chat.info();
        assert_eq!(
            (info.name.as_str(), info.model.as_str()),
            ("anthropic", "claude-fable-5-2")
        );
        let set = models_from(&lookup(&[
            ("KO_PROVIDER", "Anthropic"),
            ("ANTHROPIC_API_KEY", "k"),
            ("KO_MODEL", "other"),
        ]))
        .unwrap();
        assert_eq!(set.chat.info().model, "other");

        // OpenAI: model required, key optional.
        let err = models_from(&lookup(&[("KO_PROVIDER", "openai")])).unwrap_err();
        assert!(err.message.contains("KO_MODEL"));
        let set =
            models_from(&lookup(&[("KO_PROVIDER", "openai"), ("KO_MODEL", "gpt-x")])).unwrap();
        let info = set.chat.info();
        assert_eq!(
            (info.name.as_str(), info.model.as_str()),
            ("openai-compat", "gpt-x")
        );
        let set = models_from(&lookup(&[
            ("KO_PROVIDER", "openai"),
            ("KO_MODEL", "gpt-x"),
            ("OPENAI_API_KEY", "sk-secret"),
            ("KO_OPENAI_BASE_URL", "http://localhost:1"),
        ]))
        .unwrap();
        assert_eq!(set.chat.info().model, "gpt-x");
        assert!(!format!("{set:?} {:?}", set.chat.info()).contains("sk-secret"));

        // Unknown provider and blank values.
        assert!(models_from(&lookup(&[("KO_PROVIDER", "nope")])).is_err());
        let blank = models_from(&lookup(&[("KO_PROVIDER", "openai"), ("KO_MODEL", "  ")]));
        assert!(blank.is_err());
    }

    /// A runtime over the given shared store and registry: dropping it and building another
    /// over the same two is a restart.
    fn runtime(store: &Arc<MemoryStore>, registry: &Arc<MemoryRegistry>) -> Runtime {
        Runtime::new(RuntimeParts {
            store: store.clone(),
            registry: registry.clone(),
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(FixedModels(ModelSet::offline(Arc::new(MockChat::new())))),
            queue: Arc::new(MemoryQueue::new()),
            policies: PolicySet::default_policies(),
            connectors: Arc::new(NoConnectors),
            actions: ActionRegistry::new(),
            allowed_actions: BTreeSet::new(),
            vault: None,
            index: None,
        })
    }

    async fn me(
        runtime: Runtime,
        tokens: DevTokens,
        token: &str,
    ) -> (StatusCode, serde_json::Value) {
        let app = router(ApiState {
            runtime,
            auth: Arc::new(tokens),
            worker_inline: true,
        });
        let response = app
            .oneshot(
                Request::get("/v1/me")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[test]
    fn tenant_name_is_configured_or_the_capitalised_slug() {
        assert_eq!(super::tenant_display_name("northwind", None), "Northwind");
        assert_eq!(
            super::tenant_display_name("northwind", Some("  ")),
            "Northwind"
        );
        assert_eq!(
            super::tenant_display_name("northwind", Some("Northwind Traders")),
            "Northwind Traders"
        );
    }

    #[tokio::test]
    async fn start_up_renames_an_existing_dev_tenant_to_the_configured_name() {
        let store = Arc::new(MemoryStore::new());
        let registry = Arc::new(MemoryRegistry::new());
        let cfg = DevBootstrap {
            tenant_slug: "dev".into(),
            admin_email: "admin@dev.example".into(),
            token: "tok-1".into(),
        };
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let name_of = |rt: Runtime, tokens: DevTokens| async move {
            me(rt, tokens, "tok-1").await.1["tenant"].clone()
        };

        // Created with no name configured: the slug, capitalised.
        let rt = runtime(&store, &registry);
        let t = super::dev_bootstrap_with(&rt, &cfg, now, false, None)
            .await
            .unwrap();
        assert_eq!(name_of(rt, t).await["name"], "Dev");

        // A restart with nothing or a blank name set changes nothing.
        for unset in [None, Some("  ")] {
            let rt = runtime(&store, &registry);
            let t = super::dev_bootstrap_with(&rt, &cfg, now, false, unset)
                .await
                .unwrap();
            assert_eq!(name_of(rt, t).await["name"], "Dev");
        }

        // A restart with a name set renames the tenant, keeping its slug and id.
        let id = registry.by_slug("dev").await.unwrap().unwrap().id;
        let rt = runtime(&store, &registry);
        let t = super::dev_bootstrap_with(&rt, &cfg, now, false, Some(" Acme Inc. "))
            .await
            .unwrap();
        let tenant = name_of(rt, t).await;
        assert_eq!(tenant["name"], "Acme Inc.");
        assert_eq!(tenant["slug"], "dev");
        assert_eq!(registry.by_slug("dev").await.unwrap().unwrap().id, id);
        assert_eq!(registry.list().await.unwrap().len(), 1);

        // A name the registry refuses is logged, and the server still starts.
        let rt = runtime(&store, &registry);
        let t = super::dev_bootstrap_with(&rt, &cfg, now, false, Some(&"x".repeat(200)))
            .await
            .unwrap();
        assert_eq!(name_of(rt, t).await["name"], "Acme Inc.");
    }

    #[test]
    fn dev_admin_name_is_capitalised_local_part() {
        assert_eq!(super::display_name_of("lea"), "Lea");
        assert_eq!(super::display_name_of("Ada"), "Ada");
        assert_eq!(super::display_name_of(""), "");
    }

    #[tokio::test]
    async fn dev_bootstrap_is_idempotent() {
        let store = Arc::new(MemoryStore::new());
        let registry = Arc::new(MemoryRegistry::new());
        let cfg = DevBootstrap {
            tenant_slug: "dev".into(),
            admin_email: "Admin@dev.example".into(),
            token: "tok-1".into(),
        };
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();

        let rt1 = runtime(&store, &registry);
        let t1 = dev_bootstrap(&rt1, &cfg, now).await.unwrap();
        let (status, first) = me(rt1, t1, "tok-1").await;
        assert_eq!(status, StatusCode::OK);

        // Same registry and store, new runtime: a restart. The second call reuses both.
        let rt2 = runtime(&store, &registry);
        let t2 = dev_bootstrap(&rt2, &cfg, now).await.unwrap();
        let (status, second) = me(rt2.clone(), t2, "tok-1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["person"], second["person"]);
        assert_eq!(second["roles"], first["roles"]);
        assert_eq!(registry.list().await.unwrap().len(), 1);

        // A third call on the same runtime, and a wrong token still fails.
        let t3 = dev_bootstrap(&rt2, &cfg, now).await.unwrap();
        let (status, third) = me(rt2.clone(), t3.clone(), "tok-1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["person"], third["person"]);
        assert_eq!(me(rt2, t3, "other").await.0, StatusCode::UNAUTHORIZED);
    }

    /// Spec 0070: a second process (or a restart) over a shared registry has no graph for the
    /// tenant. The in-memory server makes one, with the same admin; a host with persistent
    /// graphs refuses.
    #[tokio::test]
    async fn a_registered_tenant_without_a_graph_is_rebuilt_only_for_memory_graphs() {
        let registry = Arc::new(MemoryRegistry::new());
        let cfg = DevBootstrap {
            tenant_slug: "dev".into(),
            admin_email: "admin@dev.example".into(),
            token: "tok-1".into(),
        };
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();

        let first_store = Arc::new(MemoryStore::new());
        let rt1 = runtime(&first_store, &registry);
        let t1 = dev_bootstrap_in_memory(&rt1, &cfg, now).await.unwrap();
        let (_, first) = me(rt1, t1, "tok-1").await;

        // A second process: same registry, its own empty store.
        let strict = runtime(&Arc::new(MemoryStore::new()), &registry);
        assert!(dev_bootstrap(&strict, &cfg, now).await.is_err());
        let second_store = Arc::new(MemoryStore::new());
        let rt2 = runtime(&second_store, &registry);
        let t2 = dev_bootstrap_in_memory(&rt2, &cfg, now).await.unwrap();
        let (status, second) = me(rt2.clone(), t2, "tok-1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["person"], second["person"], "the same admin id");
        assert_eq!(second["roles"], serde_json::json!(["admin"]));
        assert_eq!(registry.list().await.unwrap().len(), 1);
        // And a restart of that process finds its graph and reuses it.
        let rt3 = runtime(&second_store, &registry);
        let t3 = dev_bootstrap(&rt3, &cfg, now).await.unwrap();
        assert_eq!(me(rt3, t3, "tok-1").await.1["person"], first["person"]);
    }

    #[test]
    fn the_dev_admin_id_depends_on_the_tenant_and_the_email_only() {
        let id = super::admin_id("dev", "admin@dev.example");
        assert_eq!(id, super::admin_id("dev", "Admin@Dev.Example"));
        assert_ne!(id, super::admin_id("other", "admin@dev.example"));
        assert_ne!(id, super::admin_id("dev", "ada@dev.example"));
    }
}
