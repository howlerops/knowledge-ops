//! Spec 0103: shutdown on SIGTERM and exit when idle.
//!
//! The clock is a value the test moves by hand and nothing here sleeps. The stop is triggered
//! through `Shutdown::trigger(StopReason::Terminate)`, which is what the SIGTERM listener calls,
//! so no real signal is sent to the test process.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::Request;
use axum::routing::get;
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
use ko_api::{
    Activity, Clock, DETACHED_ALLOWANCE, Duty, Gate, IdleMonitor, IdlePolicy, JobsDuty,
    PendingPurge, ServeSettings, Shutdown, SlackRetryDuty, StopReason, TickDuty, TickScheduler,
    Verdict, WorkStatus, instrument, purge_status, serve_until, shutdown_grace_from,
};
use ko_kernel::TenantId;
use ko_worker::{Job, JobQueue, MemoryQueue};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

// ----------------------------------------------------------------------------------- helpers

struct FakeClock(Mutex<DateTime<Utc>>);

impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(
            DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        )))
    }
    fn advance(&self, secs: i64) {
        let mut t = self.0.lock().unwrap();
        *t += chrono::Duration::seconds(secs);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

/// A duty whose answer the test sets.
struct Fixed(Mutex<WorkStatus>);

impl Fixed {
    fn new(status: WorkStatus) -> Arc<Self> {
        Arc::new(Self(Mutex::new(status)))
    }
    fn set(&self, status: WorkStatus) {
        *self.0.lock().unwrap() = status;
    }
}

#[async_trait::async_trait]
impl Duty for Fixed {
    async fn status(&self, _now: DateTime<Utc>) -> WorkStatus {
        *self.0.lock().unwrap()
    }
}

const IDLE_AFTER: u64 = 60;
const WAKE: u64 = 3600;

struct Rig {
    clock: Arc<FakeClock>,
    activity: Activity,
    monitor: Arc<IdleMonitor>,
}

fn rig_with(policy: IdlePolicy, duties: Vec<Arc<dyn Duty>>) -> Rig {
    let clock = FakeClock::new();
    let activity = Activity::new(clock.clone());
    let monitor = Arc::new(IdleMonitor::new(
        policy,
        clock.clone(),
        activity.clone(),
        duties,
    ));
    Rig {
        clock,
        activity,
        monitor,
    }
}

fn policy() -> IdlePolicy {
    IdlePolicy {
        exit_after: Some(Duration::from_secs(IDLE_AFTER)),
        wake_interval: Some(Duration::from_secs(WAKE)),
    }
}

fn rig(duties: Vec<Arc<dyn Duty>>) -> Rig {
    rig_with(policy(), duties)
}

fn stays(verdict: &Verdict, reason: &str) -> bool {
    matches!(verdict, Verdict::Stay(r) if r.contains(&reason))
}

// ------------------------------------------------------------------------------- idle exit

#[tokio::test]
async fn exits_when_nothing_has_happened_for_the_idle_period() {
    let r = rig(vec![]);
    // Just started: that counts as activity, so a woken Machine stays up for the whole period.
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(IDLE_AFTER as i64 - 1);
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(1);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
}

#[tokio::test]
async fn unset_means_never() {
    let r = rig_with(IdlePolicy::NEVER, vec![]);
    r.clock.advance(10_000_000);
    assert!(stays(&r.monitor.check().await, "idle_exit_disabled"));
}

#[tokio::test]
async fn a_request_in_flight_keeps_it_up_however_long_it_takes() {
    let r = rig(vec![]);
    let guard = r.activity.begin();
    r.clock.advance(100 * IDLE_AFTER as i64);
    assert!(stays(&r.monitor.check().await, "request_in_flight"));
    // It ends: the quiet period starts then, not before.
    drop(guard);
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(IDLE_AFTER as i64 - 1);
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(1);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
}

#[tokio::test]
async fn a_request_shorter_than_the_time_between_looks_still_restarts_the_clock() {
    let r = rig(vec![]);
    r.clock.advance(IDLE_AFTER as i64 - 1);
    // Starts and ends between two looks.
    drop(r.activity.begin());
    r.clock.advance(1);
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(IDLE_AFTER as i64);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
}

#[tokio::test]
async fn a_queued_or_leased_job_keeps_it_up() {
    let queue = Arc::new(MemoryQueue::new());
    let r = rig(vec![Arc::new(JobsDuty::new(queue.clone()))]);
    r.clock.advance(10 * IDLE_AFTER as i64);
    assert_eq!(r.monitor.check().await, Verdict::Exit, "an empty queue");

    let id = queue
        .enqueue(Job::FindGaps {
            tenant: TenantId::new(),
        })
        .await
        .unwrap();
    assert!(
        stays(&r.monitor.check().await, "jobs_queued_or_leased"),
        "queued"
    );

    let leased = queue.next().await.unwrap();
    assert_eq!(leased.id, id);
    assert_eq!(queue.pending().await, 0, "leased jobs are not pending");
    r.clock.advance(10 * IDLE_AFTER as i64);
    assert!(
        stays(&r.monitor.check().await, "jobs_queued_or_leased"),
        "leased"
    );

    queue.done(id).await;
    // The quiet period starts when the job ended.
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(IDLE_AFTER as i64);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
}

#[tokio::test]
async fn a_duty_due_before_the_next_wake_keeps_it_up_and_a_later_one_does_not() {
    let duty = Fixed::new(WorkStatus::Idle);
    let r = rig(vec![duty.clone()]);
    let now = r.clock.now();
    r.clock.advance(IDLE_AFTER as i64);

    // Due in ten minutes, the next wake is within the hour: stay up and do it.
    duty.set(WorkStatus::DueAt {
        at: now + chrono::Duration::seconds(IDLE_AFTER as i64 + 600),
        what: "erasure_purge_retry_due",
    });
    assert!(stays(&r.monitor.check().await, "erasure_purge_retry_due"));

    // Due in two hours: a wake comes first, so it may exit.
    duty.set(WorkStatus::DueAt {
        at: r.clock.now() + chrono::Duration::seconds(2 * WAKE as i64),
        what: "erasure_purge_retry_due",
    });
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(IDLE_AFTER as i64);
    assert_eq!(r.monitor.check().await, Verdict::Exit);

    // Exactly one wake interval away is not "sooner".
    duty.set(WorkStatus::DueAt {
        at: r.clock.now() + chrono::Duration::seconds(WAKE as i64),
        what: "erasure_purge_retry_due",
    });
    assert_eq!(r.monitor.check().await, Verdict::Exit);
}

#[tokio::test]
async fn without_a_promised_wake_any_known_future_duty_keeps_it_up() {
    let duty = Fixed::new(WorkStatus::Idle);
    let r = rig_with(
        IdlePolicy {
            exit_after: Some(Duration::from_secs(IDLE_AFTER)),
            wake_interval: None,
        },
        vec![duty.clone()],
    );
    r.clock.advance(IDLE_AFTER as i64);
    duty.set(WorkStatus::DueAt {
        at: r.clock.now() + chrono::Duration::days(300),
        what: "erasure_purge_deadline",
    });
    assert!(stays(&r.monitor.check().await, "erasure_purge_deadline"));
    duty.set(WorkStatus::Idle);
    // The quiet period starts when the last blocked look was.
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(IDLE_AFTER as i64);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
}

#[tokio::test]
async fn a_busy_duty_and_a_pass_that_has_not_finished_keep_it_up() {
    let gate = Gate::new("purge_check_first_pass");
    let slack = SlackRetryDuty::new(Duration::from_secs(300));
    let r = rig(vec![gate.clone(), slack.clone()]);
    r.clock.advance(IDLE_AFTER as i64);
    // Neither start-up pass has run: work may have fallen due while the Machine slept.
    let v = r.monitor.check().await;
    assert!(stays(&v, "purge_check_first_pass"));
    assert!(stays(&v, "slack_retry_first_pass"));

    gate.set_open(true);
    slack.record_pass(r.clock.now(), true);
    // A Slack deletion still pending is retried in 300 s, inside the wake interval.
    let v = r.monitor.check().await;
    assert!(stays(&v, "slack_deletion_retry_due"), "{v:?}");

    slack.record_pass(r.clock.now(), false);
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(IDLE_AFTER as i64);
    assert_eq!(r.monitor.check().await, Verdict::Exit);

    // A later pass that failed closes the gate again.
    gate.set_open(false);
    assert!(stays(&r.monitor.check().await, "purge_check_first_pass"));
}

// -------------------------------------------------------------------------- the purge duty

fn pending(now: DateTime<Utc>, age_minutes: i64, days: i64, purgeable: bool) -> PendingPurge {
    let erased_at = now - chrono::Duration::minutes(age_minutes);
    PendingPurge {
        erased_at,
        deadline: erased_at + chrono::Duration::days(days),
        purgeable,
        overdue: false,
    }
}

#[test]
fn a_purge_that_can_run_is_never_left_to_a_sleeping_machine() {
    let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    // Nothing pending.
    assert_eq!(purge_status(&[], now), WorkStatus::Idle);

    // Erased ten minutes ago: its retry falls due at the hour, its deadline in thirty days.
    let young = pending(now, 10, 30, true);
    let WorkStatus::DueAt { at, what } = purge_status(&[young], now) else {
        panic!("expected a time");
    };
    assert_eq!(what, "erasure_purge_retry_due");
    assert_eq!(at, young.erased_at + chrono::Duration::hours(1));

    // Older than the retry age and still pending: the check would queue it now.
    assert_eq!(
        purge_status(&[pending(now, 90, 30, true)], now),
        WorkStatus::Busy("erasure_purge_retry_due")
    );

    // Past its deadline.
    let mut late = pending(now, 90, 1, true);
    late.overdue = true;
    assert_eq!(
        purge_status(&[late], now),
        WorkStatus::Busy("erasure_purge_overdue")
    );

    // The earliest of several decides, and a busy one beats a timed one.
    let old = pending(now, 59, 30, true);
    let new = pending(now, 1, 30, true);
    let WorkStatus::DueAt { at, .. } = purge_status(&[new, old], now) else {
        panic!("expected a time");
    };
    assert_eq!(at, old.erased_at + chrono::Duration::hours(1));
    assert!(matches!(
        purge_status(&[new, pending(now, 120, 30, true)], now),
        WorkStatus::Busy(_)
    ));

    // A store that cannot purge is not helped by staying awake.
    assert_eq!(
        purge_status(&[pending(now, 120, 30, false)], now),
        WorkStatus::Idle
    );
}

#[tokio::test]
async fn a_pending_purge_keeps_the_machine_up_until_it_is_done() {
    let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    // The deadline is one day away, the wake interval one hour: the retry (at the hour) is the
    // first thing due, and it is inside the wake interval, so the process stays up.
    let status = purge_status(&[pending(now, 5, 1, true)], now);
    let duty = Fixed::new(status);
    let r = rig(vec![duty.clone()]);
    r.clock.advance(IDLE_AFTER as i64);
    assert!(stays(&r.monitor.check().await, "erasure_purge_retry_due"));
    // Purged: nothing pending.
    duty.set(WorkStatus::Idle);
    // The quiet period starts when the last blocked look was.
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(IDLE_AFTER as i64);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
}

// ------------------------------------------------------------------------------- settings

#[test]
fn the_settings_are_read_and_checked() {
    let get = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    assert_eq!(IdlePolicy::from_env(&get(&[])).unwrap(), IdlePolicy::NEVER);
    let p = IdlePolicy::from_env(&get(&[
        ("KO_EXIT_WHEN_IDLE_SECONDS", "300"),
        ("KO_WAKE_INTERVAL_SECONDS", "3600"),
    ]))
    .unwrap();
    assert_eq!(p.exit_after, Some(Duration::from_secs(300)));
    assert_eq!(p.wake_interval, Some(Duration::from_secs(3600)));
    let blank = IdlePolicy::from_env(&get(&[("KO_EXIT_WHEN_IDLE_SECONDS", "  ")])).unwrap();
    assert_eq!(blank, IdlePolicy::NEVER);
    for bad in ["0", "-1", "soon", "99999999"] {
        let bad: &'static str = Box::leak(bad.to_owned().into_boxed_str());
        let leaked: &'static [(&'static str, &'static str)] =
            Box::leak(vec![("KO_EXIT_WHEN_IDLE_SECONDS", bad)].into_boxed_slice());
        let err = IdlePolicy::from_env(&get(leaked)).unwrap_err();
        assert!(err.to_string().contains("KO_EXIT_WHEN_IDLE_SECONDS"));
    }
    assert_eq!(
        shutdown_grace_from(&get(&[])).unwrap(),
        Duration::from_secs(25)
    );
    assert_eq!(
        shutdown_grace_from(&get(&[("KO_SHUTDOWN_GRACE_SECONDS", "40")])).unwrap(),
        Duration::from_secs(40)
    );
    assert!(shutdown_grace_from(&get(&[("KO_SHUTDOWN_GRACE_SECONDS", "x")])).is_err());
    let s = ServeSettings::from_lookup(&get(&[("KO_SHUTDOWN_GRACE_SECONDS", "3")])).unwrap();
    assert_eq!(s.grace, Duration::from_secs(3));
}

// ------------------------------------------------------------- the router layer and /healthz

type Chunks = tokio::sync::mpsc::Receiver<Result<String, std::io::Error>>;

fn streaming_app(
    activity: Activity,
    monitor: Arc<IdleMonitor>,
    rx: Arc<Mutex<Option<Chunks>>>,
) -> Router {
    let stream = move || {
        let rx = rx.clone();
        async move {
            let rx = rx.lock().unwrap().take().unwrap();
            Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx))
        }
    };
    let app = Router::new()
        .route("/events", get(stream.clone()))
        .route("/v1/ask", get(stream))
        .route("/small", get(|| async { "ok" }));
    instrument(app, activity, monitor)
}

fn request(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).unwrap()
}

#[tokio::test]
async fn a_stream_counts_as_in_flight_until_its_body_ends() {
    let r = rig(vec![]);
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let app = streaming_app(
        r.activity.clone(),
        r.monitor.clone(),
        Arc::new(Mutex::new(Some(rx))),
    );
    let response = app.oneshot(request("/events")).await.unwrap();
    // The handler has answered, the stream has not ended.
    assert_eq!(r.activity.in_flight(), 1);
    r.clock.advance(100 * IDLE_AFTER as i64);
    assert!(stays(&r.monitor.check().await, "request_in_flight"));

    tx.send(Ok("data: one\n\n".to_owned())).await.unwrap();
    let mut body = response.into_body();
    let frame = body.frame().await.unwrap().unwrap();
    assert_eq!(frame.into_data().unwrap(), "data: one\n\n");
    assert_eq!(r.activity.in_flight(), 1, "still open");

    drop(tx);
    assert!(body.frame().await.is_none(), "the stream ended");
    assert_eq!(r.activity.in_flight(), 0);
    // It ended on its own: nothing is left running behind it.
    assert!(r.activity.held_until().is_none());
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(IDLE_AFTER as i64);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
}

#[tokio::test]
async fn a_stream_the_client_left_keeps_it_up_for_the_detached_allowance() {
    let r = rig(vec![]);
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let app = streaming_app(
        r.activity.clone(),
        r.monitor.clone(),
        Arc::new(Mutex::new(Some(rx))),
    );
    let response = app.oneshot(request("/v1/ask")).await.unwrap();
    assert_eq!(r.activity.in_flight(), 1);
    // The client disconnects; the engine task behind the stream may still be running.
    drop(response);
    assert_eq!(r.activity.in_flight(), 0);
    assert!(r.activity.held_until().is_some());
    r.clock.advance(IDLE_AFTER as i64 * 2);
    assert!(stays(
        &r.monitor.check().await,
        "detached_work_may_be_running"
    ));
    // 120 s in; the hold ends at 300 s. At 310 s the quiet period has just begun.
    r.clock
        .advance(DETACHED_ALLOWANCE.as_secs() as i64 - 2 * IDLE_AFTER as i64 + 10);
    assert!(stays(&r.monitor.check().await, "quiet_period_not_over"));
    r.clock.advance(IDLE_AFTER as i64);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
    drop(tx);
}

#[tokio::test]
async fn a_stream_cut_short_on_another_route_holds_nothing_extra() {
    let r = rig(vec![]);
    let (_tx, rx) = tokio::sync::mpsc::channel(4);
    let app = streaming_app(
        r.activity.clone(),
        r.monitor.clone(),
        Arc::new(Mutex::new(Some(rx))),
    );
    let response = app.oneshot(request("/events")).await.unwrap();
    drop(response);
    assert_eq!(r.activity.in_flight(), 0);
    assert!(r.activity.held_until().is_none());
}

#[tokio::test]
async fn healthz_shows_only_a_timestamp_and_is_not_activity() {
    let due_in = 7200;
    let duty = Fixed::new(WorkStatus::Idle);
    let r = rig(vec![duty.clone()]);
    let (_tx, rx) = tokio::sync::mpsc::channel(1);
    let app = streaming_app(
        r.activity.clone(),
        r.monitor.clone(),
        Arc::new(Mutex::new(Some(rx))),
    );

    let body = |response: axum::response::Response| async move {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };
    let json = body(app.clone().oneshot(request("/healthz")).await.unwrap()).await;
    assert_eq!(json["status"], "ok");
    assert_eq!(json["next_due_at"], serde_json::Value::Null);
    // The build (spec 0215): set by the image build, "unknown" in a local build.
    assert!(
        json["commit"].is_string() && json["built_at"].is_string(),
        "{json}"
    );
    if option_env!("KO_BUILD_COMMIT").is_none() {
        assert_eq!(json["commit"], "unknown");
        assert_eq!(json["built_at"], "unknown");
    }
    let mut keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["built_at", "commit", "next_due_at", "status"]);

    // Work falls due: the earliest time is shown, and nothing else.
    let at = r.clock.now() + chrono::Duration::seconds(due_in);
    duty.set(WorkStatus::DueAt {
        at,
        what: "erasure_purge_retry_due",
    });
    r.clock.advance(31); // past the 30 second reuse
    let json = body(app.clone().oneshot(request("/healthz")).await.unwrap()).await;
    assert_eq!(
        json["next_due_at"],
        at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    );
    assert_eq!(json.as_object().unwrap().len(), 4, "no other field");

    // Polling /healthz neither counts as in flight nor restarts the quiet period.
    assert_eq!(r.activity.in_flight(), 0);
    let before = r.activity.last_activity();
    duty.set(WorkStatus::Idle);
    r.clock.advance(IDLE_AFTER as i64);
    for _ in 0..5 {
        app.clone().oneshot(request("/healthz")).await.unwrap();
    }
    assert_eq!(r.activity.last_activity(), before);
    assert_eq!(r.monitor.check().await, Verdict::Exit);

    // A normal request is activity.
    app.oneshot(request("/small")).await.unwrap();
    assert!(r.activity.last_activity() > before);
}

// --------------------------------------------------------------------------- the stop path

async fn bind() -> (tokio::net::TcpListener, u16) {
    // This machine lets tests use 39900 to 39999 only.
    for port in 39900..=39999u16 {
        if let Ok(l) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            return (l, port);
        }
    }
    panic!("no free port from 39900 to 39999");
}

async fn http_get(port: u16, path: &str) -> String {
    let mut conn = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    conn.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    conn.read_to_string(&mut out).await.unwrap();
    out
}

struct Slow {
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

fn slow_app(slow: Arc<Slow>) -> Router {
    Router::new()
        .route(
            "/slow",
            get(|State(s): State<Arc<Slow>>| async move {
                s.started.notify_one();
                s.release.notified().await;
                "finished"
            }),
        )
        .with_state(slow)
}

#[tokio::test]
async fn sigterm_lets_a_request_in_flight_finish_and_then_returns() {
    let slow = Arc::new(Slow {
        started: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let (listener, port) = bind().await;
    let shutdown = Shutdown::new();
    let server = tokio::spawn(serve_until(
        listener,
        slow_app(slow.clone()),
        shutdown.clone(),
        Duration::from_secs(600),
    ));
    let client = tokio::spawn(async move { http_get(port, "/slow").await });
    slow.started.notified().await;

    // What the SIGTERM listener does.
    shutdown.trigger(StopReason::Terminate);

    // The listener closes: a new connection is refused (it may be accepted by the kernel for an
    // instant first, so look until it is).
    loop {
        match tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
            Err(_) => break,
            Ok(_) => tokio::task::yield_now().await,
        }
    }
    // The server has stopped accepting but has not returned: the request is still running.
    assert!(!server.is_finished(), "the stop waits for the request");

    slow.release.notify_one();
    let response = client.await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with("finished"), "{response}");

    let outcome = server.await.unwrap().unwrap();
    assert_eq!(outcome.reason, StopReason::Terminate);
    assert!(!outcome.grace_exceeded);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_outlasts_the_grace_period_is_cut_off_and_the_stop_still_returns() {
    let slow = Arc::new(Slow {
        started: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let (listener, port) = bind().await;
    let shutdown = Shutdown::new();
    let server = tokio::spawn(serve_until(
        listener,
        slow_app(slow.clone()),
        shutdown.clone(),
        Duration::from_millis(20),
    ));
    let client = tokio::spawn(async move {
        let mut conn = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        conn.write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut out = String::new();
        let _ = conn.read_to_string(&mut out).await;
        out
    });
    slow.started.notified().await;
    shutdown.trigger(StopReason::Interrupt);
    let outcome = server.await.unwrap().unwrap();
    assert!(outcome.grace_exceeded);
    assert_eq!(outcome.reason, StopReason::Interrupt);
    client.abort();
}

#[tokio::test]
async fn the_first_reason_wins_and_a_waiter_sees_it() {
    let shutdown = Shutdown::new();
    assert!(!shutdown.is_triggered());
    let waiter = {
        let s = shutdown.clone();
        tokio::spawn(async move { s.triggered().await })
    };
    shutdown.trigger(StopReason::Idle);
    shutdown.trigger(StopReason::Terminate);
    assert_eq!(waiter.await.unwrap(), StopReason::Idle);
    // Late arrivals see it too.
    assert_eq!(shutdown.triggered().await, StopReason::Idle);
}

#[tokio::test(start_paused = true)]
async fn the_idle_loop_triggers_the_same_stop_as_a_signal() {
    let r = rig(vec![]);
    r.clock.advance(IDLE_AFTER as i64);
    let shutdown = Shutdown::new();
    // The loop looks (its pause runs on paused time), sees the clock past the period, triggers.
    ko_api::run_idle_loop(
        r.monitor.clone(),
        shutdown.clone(),
        Duration::from_millis(1),
    )
    .await;
    assert_eq!(shutdown.triggered().await, StopReason::Idle);
}

#[tokio::test]
async fn the_gate_and_the_jobs_duty_are_idle_when_there_is_nothing_to_do() {
    let gate = Gate::new("purge_check_first_pass");
    gate.set_open(true);
    let queue: Arc<dyn JobQueue> = Arc::new(MemoryQueue::new());
    let now = Utc::now();
    assert_eq!(gate.status(now).await, WorkStatus::Idle);
    assert_eq!(JobsDuty::new(queue).status(now).await, WorkStatus::Idle);
}

// ------------------------------------------------------------------- scheduled work (0104)

/// A scheduled skill that is due at 20:00, twelve hours after the fake clock's start (08:00),
/// for a tenant with one member. Returns the world.
async fn world_with_an_evening_skill() -> common::World {
    use common::{World, WorldOptions};
    let w = World::with_options(WorldOptions {
        manual_worker: true,
        ..WorldOptions::default()
    });
    let acme = w.tenant("acme").await;
    w.member(&acme, "Ann", None, &["member"]).await;
    let (_, lena) = w.member(&acme, "Lena", None, &["lead"]).await;
    let rt = w.rt.tenant(acme.tenant).await.unwrap();
    let view = rt
        .graph
        .view(&rt.system_ctx(), &ko_store::Ref::main())
        .await
        .unwrap();
    let role = view
        .records::<ko_kernel::Role>()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.get().value.name == "member")
        .unwrap()
        .get()
        .value
        .id;
    let r = w
        .put(
            &format!("/v1/skills/{}", ko_kernel::SkillId::new()),
            &lena,
            serde_json::json!({
                "name": "Evening digest",
                "instructions": "Summarise the open disagreements.",
                "tools": ["list_conflicts"],
                "triggers": [{ "schedule": { "cron": "0 20 * * *" } }],
                "delivery": ["app"],
                "audience_roles": [role],
            }),
        )
        .await;
    assert_eq!(r.status, axum::http::StatusCode::OK, "{}", r.text());
    w
}

async fn tick_rig(w: &common::World, wake: Option<u64>) -> Rig {
    let clock = FakeClock::new();
    let activity = Activity::new(clock.clone());
    let scheduler = TickScheduler::new(w.rt.clone(), Duration::from_secs(900), clock.clone());
    let duty = TickDuty::new(
        w.rt.clone(),
        scheduler.clone(),
        activity.clone(),
        wake.map_or(ko_api::DEFAULT_SCHEDULE_HORIZON, Duration::from_secs),
    );
    let monitor = Arc::new(IdleMonitor::new(
        IdlePolicy {
            exit_after: Some(Duration::from_secs(IDLE_AFTER)),
            wake_interval: wake.map(Duration::from_secs),
        },
        clock.clone(),
        activity.clone(),
        vec![duty as Arc<dyn Duty>],
    ));
    // The scheduler's first look has happened, as it does at start.
    scheduler.pass().await;
    Rig {
        clock,
        activity,
        monitor,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_due_scheduled_skill_blocks_exit_when_no_wake_would_come_in_time() {
    let w = world_with_an_evening_skill().await;

    // The next wake is in an hour; the skill is due in twelve: the wake is in time, the process
    // exits after the quiet period, and nothing is due before then.
    let r = tick_rig(&w, Some(WAKE)).await;
    r.clock.advance(IDLE_AFTER as i64 + 1);
    assert_eq!(r.monitor.next_due().await, None);
    assert_eq!(r.monitor.check().await, Verdict::Exit);

    // The next wake is a day away: nothing would start the process by 20:00, so it stays, for
    // as long as it is quiet, and /healthz-style next_due says when.
    let r = tick_rig(&w, Some(24 * WAKE)).await;
    r.clock.advance(IDLE_AFTER as i64 + 1);
    assert!(stays(&r.monitor.check().await, "scheduled_skill_due"));
    r.clock.advance(5 * WAKE as i64);
    assert!(stays(&r.monitor.check().await, "scheduled_skill_due"));
    let due = r.monitor.next_due().await.unwrap();
    let evening = DateTime::from_timestamp(1_800_000_000 + 12 * 3600, 0).unwrap();
    assert!(due >= evening && due <= evening + chrono::Duration::seconds(60));

    // No wake promised: any known future work keeps it up.
    let r = tick_rig(&w, None).await;
    r.clock.advance(IDLE_AFTER as i64 + 1);
    assert!(stays(&r.monitor.check().await, "scheduled_skill_due"));

    // The scheduled tick's own timer is never a reason: a tenant with nothing scheduled exits.
    let empty = common::World::with_options(common::WorldOptions {
        manual_worker: true,
        ..common::WorldOptions::default()
    });
    empty.tenant("birch").await;
    let r = tick_rig(&empty, Some(24 * WAKE)).await;
    r.clock.advance(IDLE_AFTER as i64 + 1);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
    let _ = &r.activity;
}
