//! Answers are runs the server owns (spec 0229, ADR 0023 rule 5).
//!
//! A process-local registry of asks, keyed by tenant and person (and, inside that, by thread).
//! The browser's stream is a subscription: the frames so far, then new ones, then it closes
//! after the terminal frame. Closing it never stops the run; `POST .../stop` does, until the
//! turn begins to be stored. Only the asker can list, watch or stop their run: an answer in
//! progress has no labels yet, so nobody else may see it, also in a shared thread.
//!
//! A finished entry is kept [`FINISHED_KEPT_FOR`] (so a phone that comes back gets the end),
//! at most [`FINISHED_KEPT_PER_PERSON`] per person, then dropped. A restart loses everything
//! here, as it loses an ask in flight.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use chrono::{DateTime, Duration, Utc};
use futures::Stream;
use ko_answer::{Step, StepSink};
use ko_chat::{Stop, ThreadId, TurnId};
use ko_kernel::{PersonId, TenantCtx, TenantId};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::auth::Authed;
use crate::error::ApiError;
use crate::routes::{event, step_parts};
use crate::views::parse_id;
use crate::{ApiExtras, ApiState};

/// Working runs a person may have at once when `KO_MAX_RUNS_PER_PERSON` is unset.
pub const DEFAULT_MAX_RUNS_PER_PERSON: usize = 3;
/// The highest `KO_MAX_RUNS_PER_PERSON` accepted.
pub const MAX_RUNS_PER_PERSON_CAP: usize = 20;
/// How long a finished run is kept for its asker to come back to.
pub const FINISHED_KEPT_FOR: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// The most finished runs kept per person (the oldest go first).
pub const FINISHED_KEPT_PER_PERSON: usize = 50;

/// `KO_MAX_RUNS_PER_PERSON` (1 to 20, default 3). Anything else is an error naming the variable.
pub fn max_runs_from(get: &dyn Fn(&str) -> Option<String>) -> Result<usize, String> {
    match get("KO_MAX_RUNS_PER_PERSON").filter(|v| !v.trim().is_empty()) {
        None => Ok(DEFAULT_MAX_RUNS_PER_PERSON),
        Some(raw) => raw
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=MAX_RUNS_PER_PERSON_CAP).contains(n))
            .ok_or_else(|| {
                format!(
                    "KO_MAX_RUNS_PER_PERSON must be a whole number from 1 to {MAX_RUNS_PER_PERSON_CAP}"
                )
            }),
    }
}

/// The registry's clock: `Utc::now` unless a test gives its own.
pub type RunClock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Where a run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Working,
    Done,
    Error,
    Stopped,
}

impl RunState {
    pub fn as_str(self) -> &'static str {
        match self {
            RunState::Working => "working",
            RunState::Done => "done",
            RunState::Error => "error",
            RunState::Stopped => "stopped",
        }
    }
}

/// One run as `GET /v1/runs` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunInfo {
    pub thread: ThreadId,
    pub started_at: DateTime<Utc>,
    pub state: RunState,
    /// The stored turn, once the run is done.
    pub turn: Option<TurnId>,
    pub message: String,
}

impl RunInfo {
    fn json(&self) -> Value {
        json!({
            "thread": self.thread,
            "started_at": self.started_at,
            "state": self.state.as_str(),
            "turn": self.turn,
            "message": self.message,
        })
    }
}

/// One SSE frame, as the stream sends it: the event name and its JSON data.
#[derive(Debug, Clone)]
struct Frame {
    event: String,
    data: Value,
}

struct RunInner {
    frames: Vec<Frame>,
    state: RunState,
    turn: Option<TurnId>,
    finished_at: Option<DateTime<Utc>>,
}

/// An ask in flight (or just finished). The task that runs the ask holds it, and so does every
/// stream that follows it; the registry holds it until it expires or its person is erased.
pub(crate) struct Run {
    seq: u64,
    thread: ThreadId,
    started_at: DateTime<Utc>,
    message: String,
    stop: Stop,
    /// Wakes the streams that follow the run; what they send is read from `inner.frames`, so a
    /// stream that falls behind loses nothing.
    tx: broadcast::Sender<usize>,
    inner: Mutex<RunInner>,
    clock: RunClock,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a stop request found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StopAnswer {
    /// The stop counts: nothing will be stored.
    Stopping,
    /// The turn began to be stored; the run ends normally.
    Finishing,
}

impl Run {
    fn info(&self) -> RunInfo {
        let inner = lock(&self.inner);
        RunInfo {
            thread: self.thread,
            started_at: self.started_at,
            state: inner.state,
            turn: inner.turn,
            message: self.message.clone(),
        }
    }

    fn state(&self) -> RunState {
        lock(&self.inner).state
    }

    fn finished_at(&self) -> Option<DateTime<Utc>> {
        lock(&self.inner).finished_at
    }

    pub(crate) fn stop_signal(&self) -> &Stop {
        &self.stop
    }

    /// Adds a frame. Nothing is added once the run has ended.
    pub(crate) fn push(&self, event: &str, data: Value) {
        let mut inner = lock(&self.inner);
        if inner.state != RunState::Working {
            return;
        }
        inner.frames.push(Frame {
            event: event.to_owned(),
            data,
        });
        let _ = self.tx.send(inner.frames.len());
    }

    /// Ends the run: its streams send what is left and close.
    pub(crate) fn finish(&self, state: RunState, turn: Option<TurnId>) {
        let now = (self.clock)();
        let mut inner = lock(&self.inner);
        if inner.state != RunState::Working {
            return;
        }
        inner.state = state;
        inner.turn = turn;
        inner.finished_at = Some(now);
        let _ = self.tx.send(inner.frames.len());
    }

    /// The stop request of `POST .../stop`. `None`: the run is not working.
    pub(crate) fn request_stop(&self) -> Option<StopAnswer> {
        if self.state() != RunState::Working {
            return None;
        }
        Some(if self.stop.try_stop() {
            StopAnswer::Stopping
        } else {
            StopAnswer::Finishing
        })
    }

    /// The run's frames so far, then the new ones, ending after the terminal one.
    pub(crate) fn follow(run: Arc<Run>) -> impl Stream<Item = Result<Event, Infallible>> {
        // Subscribed before the first read of the frames: a frame added in between wakes it.
        let rx = run.tx.subscribe();
        let start = Follow {
            run,
            rx,
            next: 0,
            pending: VecDeque::new(),
            ended: false,
        };
        futures::stream::unfold(start, |mut f| async move {
            loop {
                if let Some(frame) = f.pending.pop_front() {
                    return Some((Ok(event(&frame.event, &frame.data)), f));
                }
                if f.ended {
                    return None;
                }
                {
                    let inner = lock(&f.run.inner);
                    f.pending.extend(inner.frames.iter().skip(f.next).cloned());
                    f.next = inner.frames.len();
                    if inner.state != RunState::Working {
                        f.ended = true;
                    }
                }
                if f.pending.is_empty() && !f.ended {
                    match f.rx.recv().await {
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        // The run holds the sender, and this stream holds the run.
                        Err(broadcast::error::RecvError::Closed) => f.ended = true,
                    }
                }
            }
        })
    }
}

struct Follow {
    run: Arc<Run>,
    rx: broadcast::Receiver<usize>,
    next: usize,
    pending: VecDeque<Frame>,
    ended: bool,
}

/// Why a run could not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartRefused {
    /// The person has a working run in this thread.
    AlreadyAsking,
    /// The person has the most working runs allowed.
    TooMany(usize),
}

impl From<StartRefused> for ApiError {
    fn from(r: StartRefused) -> Self {
        match r {
            StartRefused::AlreadyAsking => ApiError::conflict(
                "already_asking",
                "you are already asking in this thread; wait for the answer or stop it",
            ),
            StartRefused::TooMany(n) => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_running",
                format!(
                    "you already have {n} answers running, the most at once; wait for one to \
finish or stop one"
                ),
            ),
        }
    }
}

type Key = (TenantId, PersonId);

/// The run registry (process-local; one per router, in [`ApiExtras`]).
#[derive(Clone)]
pub struct Runs {
    runs: Arc<Mutex<BTreeMap<Key, Vec<Arc<Run>>>>>,
    max_working: usize,
    clock: RunClock,
    seq: Arc<AtomicU64>,
}

impl Default for Runs {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_RUNS_PER_PERSON)
    }
}

impl std::fmt::Debug for Runs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runs")
            .field("max_working", &self.max_working)
            .finish()
    }
}

impl Runs {
    /// A registry allowing `max_working` working runs per person (at least 1).
    pub fn new(max_working: usize) -> Self {
        Self {
            runs: Arc::default(),
            max_working: max_working.max(1),
            clock: Arc::new(Utc::now),
            seq: Arc::default(),
        }
    }

    /// The same registry reading `clock` for start, finish and expiry times (tests).
    pub fn with_clock(mut self, clock: RunClock) -> Self {
        self.clock = clock;
        self
    }

    pub fn max_working(&self) -> usize {
        self.max_working
    }

    /// Drops finished runs past their time, and the oldest beyond the per-person count.
    fn prune(map: &mut BTreeMap<Key, Vec<Arc<Run>>>, now: DateTime<Utc>) {
        let kept_for = Duration::from_std(FINISHED_KEPT_FOR).unwrap_or(Duration::MAX);
        for runs in map.values_mut() {
            runs.retain(|r| match r.finished_at() {
                None => true,
                Some(at) => now.signed_duration_since(at) < kept_for,
            });
            let finished = runs.iter().filter(|r| r.finished_at().is_some()).count();
            if finished > FINISHED_KEPT_PER_PERSON {
                // Oldest first in the list: drop the first finished ones.
                let mut drop = finished - FINISHED_KEPT_PER_PERSON;
                runs.retain(|r| {
                    if drop > 0 && r.finished_at().is_some() {
                        drop -= 1;
                        false
                    } else {
                        true
                    }
                });
            }
        }
        map.retain(|_, runs| !runs.is_empty());
    }

    /// Registers a working run, or says why not.
    pub(crate) fn start(
        &self,
        tenant: TenantId,
        person: PersonId,
        thread: ThreadId,
        message: &str,
    ) -> Result<Arc<Run>, StartRefused> {
        let now = (self.clock)();
        let mut map = lock(&self.runs);
        Self::prune(&mut map, now);
        let mine = map.entry((tenant, person)).or_default();
        let working: Vec<&Arc<Run>> = mine
            .iter()
            .filter(|r| r.state() == RunState::Working)
            .collect();
        if working.iter().any(|r| r.thread == thread) {
            return Err(StartRefused::AlreadyAsking);
        }
        if working.len() >= self.max_working {
            return Err(StartRefused::TooMany(self.max_working));
        }
        let (tx, _) = broadcast::channel(64);
        let run = Arc::new(Run {
            seq: self.seq.fetch_add(1, Ordering::SeqCst),
            thread,
            started_at: now,
            message: message.to_owned(),
            stop: Stop::new(),
            tx,
            inner: Mutex::new(RunInner {
                frames: Vec::new(),
                state: RunState::Working,
                turn: None,
                finished_at: None,
            }),
            clock: self.clock.clone(),
        });
        mine.push(run.clone());
        Ok(run)
    }

    /// The person's runs: working first, then finished, newest first in each.
    fn sorted(&self, tenant: TenantId, person: PersonId) -> Vec<Arc<Run>> {
        let now = (self.clock)();
        let mut map = lock(&self.runs);
        Self::prune(&mut map, now);
        let mut runs: Vec<Arc<Run>> = map.get(&(tenant, person)).cloned().unwrap_or_default();
        drop(map);
        runs.sort_by_key(|r| {
            (
                r.state() != RunState::Working,
                std::cmp::Reverse((r.started_at, r.seq)),
            )
        });
        runs
    }

    /// The person's own runs, as `GET /v1/runs` lists them. Never anyone else's.
    pub fn runs_of(&self, tenant: TenantId, person: PersonId) -> Vec<RunInfo> {
        self.sorted(tenant, person)
            .iter()
            .map(|r| r.info())
            .collect()
    }

    /// The person's newest run in the thread, working or finished and kept.
    pub(crate) fn newest_in(
        &self,
        tenant: TenantId,
        person: PersonId,
        thread: ThreadId,
    ) -> Option<Arc<Run>> {
        self.sorted(tenant, person)
            .into_iter()
            .filter(|r| r.thread == thread)
            .max_by_key(|r| (r.started_at, r.seq))
    }

    /// The person's working run in the thread.
    pub(crate) fn working_in(
        &self,
        tenant: TenantId,
        person: PersonId,
        thread: ThreadId,
    ) -> Option<Arc<Run>> {
        self.sorted(tenant, person)
            .into_iter()
            .find(|r| r.thread == thread && r.state() == RunState::Working)
    }

    /// The threads where the person has a working run.
    pub fn running_threads(&self, tenant: TenantId, person: PersonId) -> BTreeSet<ThreadId> {
        self.sorted(tenant, person)
            .iter()
            .filter(|r| r.state() == RunState::Working)
            .map(|r| r.thread)
            .collect()
    }

    /// Erasure of a person (spec 0229 rule 8): stops their working runs and drops every entry.
    /// A run whose turn already began to be stored cannot be stopped; it ends on its own.
    pub fn erase_person(&self, tenant: TenantId, person: PersonId) {
        let removed = lock(&self.runs).remove(&(tenant, person));
        for run in removed.unwrap_or_default() {
            run.stop.stop();
        }
    }
}

/// Sends each step of an answer to the run, quoted for the asker as `ChannelSink` quotes it.
pub(crate) struct RunSink {
    run: Arc<Run>,
    reader: Option<(ko_files::Files, TenantCtx)>,
}

impl RunSink {
    pub(crate) fn new(run: Arc<Run>, auth: &Authed) -> Self {
        Self {
            run,
            reader: auth.rt.files().ok().map(|f| (f.clone(), auth.ctx())),
        }
    }
}

#[async_trait]
impl StepSink for RunSink {
    async fn emit(&self, step: Step) {
        let (name, mut data) = step_parts(&step);
        if let (Step::Answer(_), Some((files, ctx))) = (&step, &self.reader) {
            crate::quotes::quote_answer(files, ctx, &mut data).await;
        }
        self.run.push(name, data);
    }
}

// ---------------------------------------------------------------- handlers

type ApiResult<T> = Result<T, ApiError>;

/// `GET /v1/runs`: the caller's own runs.
pub async fn list(
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
) -> ApiResult<Json<Value>> {
    let runs: Vec<Value> = extras
        .runs
        .runs_of(auth.identity.tenant, auth.identity.person)
        .iter()
        .map(RunInfo::json)
        .collect();
    Ok(Json(json!({ "runs": runs })))
}

/// `GET /v1/threads/{id}/run`: follows the caller's own newest run in the thread.
pub async fn watch(
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let thread: ThreadId = parse_id(&id)?;
    let run = extras
        .runs
        .newest_in(auth.identity.tenant, auth.identity.person, thread)
        .ok_or_else(ApiError::not_found)?;
    Ok(Sse::new(Run::follow(run)).keep_alive(KeepAlive::default()))
}

/// `POST /v1/threads/{id}/stop`: stops the caller's own working run in the thread.
pub async fn stop(
    axum::Extension(extras): axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let thread: ThreadId = parse_id(&id)?;
    let run = extras
        .runs
        .working_in(auth.identity.tenant, auth.identity.person, thread)
        .ok_or_else(ApiError::not_found)?;
    match run.request_stop() {
        Some(StopAnswer::Stopping) => {
            Ok((StatusCode::ACCEPTED, Json(json!({ "state": "stopping" }))))
        }
        Some(StopAnswer::Finishing) => Err(ApiError::conflict(
            "finishing",
            "the answer is already being saved and will finish",
        )),
        None => Err(ApiError::not_found()),
    }
}

/// `POST /v1/people/{id}/erase`, then the erased person's runs are stopped and dropped (spec 0229
/// rule 8). Only after the erasure succeeded: a refused request stops nobody's answer.
pub async fn erase_person(
    state: State<ApiState>,
    extras: axum::Extension<Arc<ApiExtras>>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let tenant = auth.identity.tenant;
    let runs = extras.runs.clone();
    let person: Option<PersonId> = id.parse().ok();
    let out = crate::members::erase_person(state, extras, auth, Path(id)).await?;
    if let Some(person) = person {
        runs.erase_person(tenant, person);
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn clock_at(at: Arc<Mutex<DateTime<Utc>>>) -> RunClock {
        Arc::new(move || *lock(&at))
    }

    #[test]
    fn max_runs_reads_one_to_twenty() {
        let get = |v: Option<&'static str>| move |_: &str| v.map(str::to_owned);
        assert_eq!(max_runs_from(&get(None)).unwrap(), 3);
        assert_eq!(max_runs_from(&get(Some(" "))).unwrap(), 3);
        assert_eq!(max_runs_from(&get(Some("1"))).unwrap(), 1);
        assert_eq!(max_runs_from(&get(Some(" 20 "))).unwrap(), 20);
        for bad in ["0", "21", "-1", "three"] {
            let e = max_runs_from(&get(Some(bad))).unwrap_err();
            assert!(e.contains("KO_MAX_RUNS_PER_PERSON"), "{e}");
        }
    }

    #[test]
    fn at_most_fifty_finished_runs_are_kept_per_person() {
        let at = Arc::new(Mutex::new(Utc::now()));
        let runs = Runs::new(3).with_clock(clock_at(at.clone()));
        let (tenant, ann, ben) = (TenantId::new(), PersonId::new(), PersonId::new());
        let mut first = None;
        for i in 0..(FINISHED_KEPT_PER_PERSON + 5) {
            *lock(&at) += Duration::seconds(1);
            let thread = ThreadId::new();
            let run = runs.start(tenant, ann, thread, &format!("q{i}")).unwrap();
            run.finish(RunState::Done, None);
            first.get_or_insert(thread);
        }
        runs.start(tenant, ben, ThreadId::new(), "ben").unwrap();
        let mine = runs.runs_of(tenant, ann);
        assert_eq!(mine.len(), FINISHED_KEPT_PER_PERSON);
        // The oldest went first; the newest is listed first.
        assert_eq!(
            mine[0].message,
            format!("q{}", FINISHED_KEPT_PER_PERSON + 4)
        );
        assert!(mine.iter().all(|r| Some(r.thread) != first));
        // Working runs are never dropped for the count, and Ben's are his own.
        assert_eq!(runs.runs_of(tenant, ben).len(), 1);
        assert_eq!(runs.runs_of(tenant, ben)[0].state, RunState::Working);
    }

    #[test]
    fn a_finished_run_takes_no_more_frames() {
        let runs = Runs::default();
        let run = runs
            .start(TenantId::new(), PersonId::new(), ThreadId::new(), "q")
            .unwrap();
        run.push("ack", json!({ "text": "hi" }));
        run.finish(RunState::Error, None);
        run.push("answer", json!({}));
        run.finish(RunState::Done, None);
        let inner = lock(&run.inner);
        assert_eq!(inner.frames.len(), 1);
        assert_eq!(inner.state, RunState::Error);
    }
}
