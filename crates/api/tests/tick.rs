//! Spec 0104: the scheduled tick.
//!
//! Nothing here sleeps and nothing reads the wall clock: the scheduler and the idle monitor
//! read a clock the test moves by hand, and the worker is given the same `now`.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use common::*;
use ko_api::{
    Activity, ApiState, Clock, Duty, IdleMonitor, IdlePolicy, ServeSettings, Shutdown, StopReason,
    TickDuty, TickScheduler, Verdict, serve_with_settings, tick_interval_from,
};
use ko_connectors::Page;
use ko_kernel::{Person, PersonId, Region, TenantId};
use ko_models::{MockChat, ModelSet, Purpose};
use ko_policy::PolicySet;
use ko_store::MemoryStore;
use ko_worker::{FixedModels, Job, NewTenant, NoConnectors, Runtime, RuntimeParts, Worker};
use serde_json::{Value, json};

// ----------------------------------------------------------------------------------- helpers

struct FakeClock(Mutex<DateTime<Utc>>);

impl FakeClock {
    /// 2027-01-15 08:00:00 UTC.
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(
            DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        )))
    }
    fn advance(&self, secs: i64) {
        *self.0.lock().unwrap() += chrono::Duration::seconds(secs);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

const INTERVAL: u64 = 900;

fn manual() -> World {
    World::with_options(WorldOptions {
        manual_worker: true,
        ..WorldOptions::default()
    })
}

async fn ticks_of(rt: &Runtime) -> Vec<TenantId> {
    let mut v: Vec<TenantId> = rt
        .queue()
        .unfinished()
        .await
        .into_iter()
        .filter_map(|q| match q.job {
            Job::Tick { tenant } => Some(tenant),
            _ => None,
        })
        .collect();
    v.sort();
    v
}

fn scheduler(rt: &Runtime, clock: &Arc<FakeClock>) -> Arc<TickScheduler> {
    TickScheduler::new(rt.clone(), Duration::from_secs(INTERVAL), clock.clone())
}

/// A second server process: the same registry, meter and queue, a graph store of its own.
fn other_process(w: &World) -> Runtime {
    Runtime::new(RuntimeParts {
        store: Arc::new(MemoryStore::new()),
        registry: w.rt.registry().clone(),
        meter: w.rt.meter().clone(),
        models: Arc::new(FixedModels(ModelSet::offline(Arc::new(MockChat::new())))),
        queue: w.rt.queue().clone(),
        policies: PolicySet::default_policies(),
        connectors: Arc::new(NoConnectors),
        actions: ko_skills::ActionRegistry::new(),
        allowed_actions: Default::default(),
        vault: None,
        index: None,
    })
}

async fn provision_on(rt: &Runtime, slug: &str) -> TenantId {
    rt.provision(
        NewTenant {
            slug: slug.to_owned(),
            name: slug.to_owned(),
            region: Region::new("us-east"),
            domains: vec![format!("{slug}.example")],
            regulated: false,
            admin: Person {
                id: PersonId::new(),
                display_name: "Bea".to_owned(),
                email: None,
                manager: None,
                locale: None,
            },
        },
        ts(),
    )
    .await
    .unwrap()
    .id
}

/// Runs everything queued, as the server's drain would, at `now`.
async fn run_all(w: &World, now: DateTime<Utc>) -> usize {
    Worker::new(w.rt.clone()).run_until_idle(now).await
}

async fn member_role(w: &World, f: &Fixture) -> Value {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let view = rt
        .graph
        .view(&rt.system_ctx(), &ko_store::Ref::main())
        .await
        .unwrap();
    let id = view
        .records::<ko_kernel::Role>()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.get().value.name == "member")
        .unwrap()
        .get()
        .value
        .id;
    json!(id)
}

/// Saves a scheduled skill for the `member` role and returns its id.
async fn schedule_skill(w: &World, f: &Fixture, lead: &str, name: &str, cron: &str) -> String {
    let role = member_role(w, f).await;
    let id = ko_kernel::SkillId::new().to_string();
    let r = w
        .put(
            &format!("/v1/skills/{id}"),
            lead,
            json!({
                "name": name,
                "instructions": "Summarise the open disagreements.",
                "tools": ["list_conflicts"],
                "triggers": [{ "schedule": { "cron": cron } }],
                "delivery": ["app"],
                "audience_roles": [role],
            }),
        )
        .await;
    assert_eq!(r.status, axum::http::StatusCode::OK, "{}", r.text());
    id
}

fn skill_calls(w: &World) -> usize {
    w.chat
        .requests()
        .iter()
        .filter(|r| r.purpose == Purpose::Skill)
        .count()
}

/// A cron that fires every minute (due as soon as a tick looks), and one that fires at 20:00
/// (twelve hours after the clock's start: not due at 08:00).
const EVERY_MINUTE: &str = "* * * * *";
const EVENING: &str = "0 20 * * *";

// ------------------------------------------------------------------------------ the scheduler

#[tokio::test]
async fn a_tick_is_queued_per_served_tenant_on_the_interval() {
    let w = manual();
    let acme = w.tenant("acme").await;
    let birch = w.tenant("birch").await;
    let clock = FakeClock::new();
    let s = scheduler(&w.rt, &clock);

    assert!(!s.first_pass_done());
    assert_eq!(s.pass().await, 2, "one for each tenant, at the first look");
    assert!(s.first_pass_done());
    let mut expected = vec![acme.tenant, birch.tenant];
    expected.sort();
    assert_eq!(ticks_of(&w.rt).await, expected);

    // The ticks run; the interval has not passed, so nothing new is queued.
    assert!(run_all(&w, clock.now()).await >= 2);
    assert!(ticks_of(&w.rt).await.is_empty());
    clock.advance(INTERVAL as i64 - 1);
    assert_eq!(s.pass().await, 0);
    assert!(ticks_of(&w.rt).await.is_empty());

    // The interval is over: one more each.
    clock.advance(1);
    assert_eq!(s.pass().await, 2);
    assert_eq!(ticks_of(&w.rt).await, expected);
}

#[tokio::test]
async fn a_tick_is_not_queued_twice_while_one_is_pending() {
    let w = manual();
    let acme = w.tenant("acme").await;
    let clock = FakeClock::new();
    let s = scheduler(&w.rt, &clock);
    assert_eq!(s.pass().await, 1);

    // Nobody runs it (a slow or stopped worker): the clock moves a day, many looks happen.
    for _ in 0..96 {
        clock.advance(INTERVAL as i64);
        assert_eq!(s.pass().await, 0);
    }
    assert_eq!(ticks_of(&w.rt).await, vec![acme.tenant]);

    // A leased tick (running) counts too.
    let leased = w.rt.queue().next().await.unwrap();
    assert!(matches!(leased.job, Job::Tick { .. }));
    clock.advance(INTERVAL as i64);
    assert_eq!(s.pass().await, 0);
    assert_eq!(ticks_of(&w.rt).await, vec![acme.tenant]);

    // Done: the next look queues one again, once.
    w.rt.queue().done(leased.id).await;
    assert_eq!(s.pass().await, 1);
    assert_eq!(s.pass().await, 0);

    // A fresh scheduler (a restart over a durable queue) sees the tick that is still there.
    let restarted = scheduler(&w.rt, &clock);
    assert_eq!(restarted.pass().await, 0);
    assert_eq!(ticks_of(&w.rt).await, vec![acme.tenant]);
}

#[tokio::test]
async fn no_tick_is_queued_for_a_tenant_this_process_does_not_serve() {
    let w = manual();
    let on_a = w.tenant("acme").await.tenant;
    let b = other_process(&w);
    let on_b = provision_on(&b, "birch").await;
    assert_eq!(w.rt.served_tenants().await, vec![on_a]);
    assert_eq!(b.served_tenants().await, vec![on_b]);

    let clock = FakeClock::new();
    assert_eq!(scheduler(&w.rt, &clock).pass().await, 1);
    assert_eq!(ticks_of(&w.rt).await, vec![on_a], "only A's tenant");

    // B queues its own, and not A's; A never queued one for B's tenant.
    assert_eq!(scheduler(&b, &clock).pass().await, 1);
    let mut both = vec![on_a, on_b];
    both.sort();
    assert_eq!(ticks_of(&w.rt).await, both);
    // Looking again from either side adds nothing.
    assert_eq!(scheduler(&w.rt, &clock).pass().await, 0);
    assert_eq!(scheduler(&b, &clock).pass().await, 0);
}

#[tokio::test]
async fn a_refusing_queue_is_tried_again_and_keeps_the_first_pass_open() {
    let w = manual();
    let acme = w.tenant("acme").await;
    let clock = FakeClock::new();
    let s = scheduler(&w.rt, &clock);

    // The queue is down: nothing is queued, and the pass says it is not complete.
    w.queue_down.store(true, Ordering::SeqCst);
    assert_eq!(s.pass().await, 0);
    assert!(!s.first_pass_done());
    w.queue_down.store(false, Ordering::SeqCst);
    assert_eq!(s.pass().await, 1);
    assert!(s.first_pass_done());
    assert_eq!(ticks_of(&w.rt).await, vec![acme.tenant]);
}

#[tokio::test]
async fn the_interval_is_a_setting_and_zero_turns_the_tick_off() {
    let get = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    assert_eq!(
        tick_interval_from(&get(&[])).unwrap(),
        Some(Duration::from_secs(900))
    );
    assert_eq!(
        tick_interval_from(&get(&[("KO_TICK_SECS", "0")])).unwrap(),
        None
    );
    assert_eq!(
        tick_interval_from(&get(&[("KO_TICK_SECS", " 3600 ")])).unwrap(),
        Some(Duration::from_secs(3600))
    );
    assert_eq!(
        tick_interval_from(&get(&[("KO_TICK_SECS", "")])).unwrap(),
        Some(Duration::from_secs(900))
    );
    for bad in ["5", "abc", "-1", "90000", "1.5"] {
        let pairs: &'static [(&str, &str)] = Box::leak(Box::new([("KO_TICK_SECS", bad)]));
        let e = tick_interval_from(&get(pairs)).unwrap_err();
        assert!(e.contains("KO_TICK_SECS"), "{e}");
    }
    let settings = ServeSettings::from_lookup(&get(&[("KO_TICK_SECS", "0")])).unwrap();
    assert_eq!(settings.tick, None);
    let settings = ServeSettings::from_lookup(&get(&[])).unwrap();
    assert_eq!(settings.tick, Some(Duration::from_secs(900)));
}

/// Starts `serve_with_settings` on a free loopback port with the given tick and waits (by
/// yielding, never sleeping) until `ready` holds or gives up.
async fn serve_and_wait(
    w: &World,
    tick: Option<Duration>,
    ready: impl AsyncFn(&Runtime) -> bool,
) -> bool {
    let shutdown = Shutdown::new();
    let settings = ServeSettings {
        grace: Duration::from_secs(1),
        idle: IdlePolicy::NEVER,
        tick,
        clock: FakeClock::new(),
    };
    let state = ApiState {
        runtime: w.rt.clone(),
        auth: Arc::new(w.tokens.clone()),
        worker_inline: false,
    };
    let server = tokio::spawn(serve_with_settings(
        state,
        ko_api::ApiExtras::default(),
        "127.0.0.1:0".parse().unwrap(),
        None,
        settings,
        shutdown.clone(),
    ));
    // Yielding, not sleeping; a timeout only bounds a test that would otherwise hang.
    let wait = async {
        for _ in 0..20_000 {
            if ready(&w.rt).await {
                return true;
            }
            tokio::task::yield_now().await;
        }
        false
    };
    let ok = tokio::time::timeout(Duration::from_secs(20), wait)
        .await
        .unwrap_or(false);
    shutdown.trigger(StopReason::Requested);
    server.await.unwrap().unwrap();
    ok
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_queues_the_first_tick_at_start_and_not_when_it_is_off() {
    let w = manual();
    let acme = w.tenant("acme").await;
    let on = serve_and_wait(&w, Some(Duration::from_secs(INTERVAL)), async |rt| {
        !ticks_of(rt).await.is_empty()
    })
    .await;
    assert!(on, "a tick was queued without anyone asking");
    assert_eq!(ticks_of(&w.rt).await, vec![acme.tenant]);

    let w = manual();
    w.tenant("acme").await;
    let queued = serve_and_wait(&w, None, async |rt| !ticks_of(rt).await.is_empty()).await;
    assert!(!queued, "KO_TICK_SECS=0 queues nothing");
    assert!(w.rt.queue().unfinished().await.is_empty());
}

// --------------------------------------------------------------------- the work a tick does

#[tokio::test]
async fn a_due_scheduled_skill_runs_after_a_tick_and_one_not_due_costs_no_model_call() {
    let w = manual();
    let acme = w.tenant("acme").await;
    let (ann_id, ann) = w.member(&acme, "Ann", None, &["member"]).await;
    let (_, lena) = w.member(&acme, "Lena", None, &["lead"]).await;
    schedule_skill(&w, &acme, &lena, "Evening", EVENING).await;
    let clock = FakeClock::new();
    let s = scheduler(&w.rt, &clock);

    // Not due: the tick runs, reads, queues nothing, and the model is never called.
    s.pass().await;
    let ran = run_all(&w, clock.now()).await;
    assert_eq!(ran, 1, "only the tick itself");
    assert_eq!(w.chat.requests().len(), 0, "no model call at all");
    assert!(w.rt.queue().unfinished().await.is_empty());
    let inbox = w.get("/v1/inbox", &ann).await;
    assert!(inbox.json()["inbox"].as_array().unwrap().is_empty());

    // A skill that is due is run by the real worker after the next tick.
    schedule_skill(&w, &acme, &lena, "Every minute", EVERY_MINUTE).await;
    clock.advance(INTERVAL as i64);
    assert_eq!(s.pass().await, 1);
    run_all(&w, clock.now()).await;
    assert_eq!(skill_calls(&w), 1, "the due skill, once, for Ann");
    let inbox = w.get("/v1/inbox", &ann).await;
    let items = inbox.json()["inbox"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1, "{}", inbox.text());
    assert!(!inbox.text().contains(&ann_id.to_string()));
    assert!(w.rt.queue().dead().await.is_empty());
}

#[tokio::test]
async fn a_connector_is_synced_by_a_tick_and_an_empty_sync_costs_no_model_call() {
    let tracker = PagedConnector::new(
        "tracker",
        vec![Page {
            items: Vec::new(),
            next_cursor: None,
            done: true,
        }],
    );
    let w = World::with_options(WorldOptions {
        manual_worker: true,
        connectors: vec![tracker],
        ..WorldOptions::default()
    });
    let acme = w.tenant("acme").await;
    let clock = FakeClock::new();
    assert!(w.rt.last_sync(acme.tenant, "tracker").is_none());
    scheduler(&w.rt, &clock).pass().await;
    run_all(&w, clock.now()).await;
    let last = w.rt.last_sync(acme.tenant, "tracker").unwrap();
    assert!(last.done && !last.failed);
    assert_eq!(last.new_sources, 0);
    assert_eq!(w.chat.requests().len(), 0, "nothing new: no model call");
    assert!(w.rt.queue().unfinished().await.is_empty());
}

// ------------------------------------------------------------------------------ the duty

struct Rig {
    clock: Arc<FakeClock>,
    scheduler: Arc<TickScheduler>,
    monitor: Arc<IdleMonitor>,
}

fn rig(w: &World, wake: Option<u64>, tick: u64) -> Rig {
    let clock = FakeClock::new();
    let activity = Activity::new(clock.clone());
    let scheduler = TickScheduler::new(w.rt.clone(), Duration::from_secs(tick), clock.clone());
    let policy = IdlePolicy {
        exit_after: Some(Duration::from_secs(60)),
        wake_interval: wake.map(Duration::from_secs),
    };
    let duty = TickDuty::new(
        w.rt.clone(),
        scheduler.clone(),
        activity.clone(),
        wake.map_or(ko_api::DEFAULT_SCHEDULE_HORIZON, Duration::from_secs),
    );
    let monitor = Arc::new(IdleMonitor::new(
        policy,
        clock.clone(),
        activity,
        vec![duty as Arc<dyn Duty>],
    ));
    Rig {
        clock,
        scheduler,
        monitor,
    }
}

fn stays(v: &Verdict, reason: &str) -> bool {
    matches!(v, Verdict::Stay(r) if r.contains(&reason))
}

#[tokio::test]
async fn the_timer_alone_is_not_a_duty_but_the_first_pass_is() {
    let w = manual();
    w.tenant("acme").await;
    let r = rig(&w, Some(3600), INTERVAL);
    // Until the first pass has looked at every tenant, stay up.
    assert!(stays(&r.monitor.check().await, "tick_first_pass"));
    r.scheduler.pass().await;
    // No skill and no connector: nothing is scheduled, so the wake covers the next tick.
    r.clock.advance(60);
    assert_eq!(r.monitor.next_due().await, None);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
}

#[tokio::test]
async fn next_due_is_the_earliest_scheduled_skill_and_it_blocks_exit_only_before_the_wake() {
    let w = manual();
    let acme = w.tenant("acme").await;
    w.member(&acme, "Ann", None, &["member"]).await;
    let (_, lena) = w.member(&acme, "Lena", None, &["lead"]).await;
    schedule_skill(&w, &acme, &lena, "Evening", EVENING).await;
    let evening = DateTime::from_timestamp(1_800_000_000 + 12 * 3600, 0).unwrap();

    // A wake in an hour comes long before 20:00: the skill is beyond the look-ahead (the wake
    // interval), so it neither keeps the process up nor shows in next_due_at.
    let r = rig(&w, Some(3600), INTERVAL);
    r.scheduler.pass().await;
    r.clock.advance(1);
    let due = r.monitor.next_due().await;
    assert!(due.is_none(), "beyond the look-ahead of the wake: {due:?}");
    r.clock.advance(60);
    assert_eq!(r.monitor.check().await, Verdict::Exit);

    // A wake only every 24 hours does not come in time: stay up until the skill has run.
    let r = rig(&w, Some(24 * 3600), INTERVAL);
    r.scheduler.pass().await;
    r.clock.advance(1);
    let v = r.monitor.check().await;
    assert!(stays(&v, "scheduled_skill_due"), "{v:?}");
    let due = r.monitor.next_due().await.unwrap();
    assert!(
        due >= evening && due <= evening + chrono::Duration::seconds(60),
        "{due} should be 20:00 to the minute"
    );
    // Quiet for much longer than the idle period, and it still stays.
    r.clock.advance(3600);
    assert!(stays(&r.monitor.check().await, "scheduled_skill_due"));

    // No wake promised at all: any known future duty keeps it up.
    let r = rig(&w, None, INTERVAL);
    r.scheduler.pass().await;
    r.clock.advance(120);
    assert!(stays(&r.monitor.check().await, "scheduled_skill_due"));
}

#[tokio::test]
async fn a_skill_due_now_keeps_it_up_until_it_has_run() {
    let w = manual();
    let acme = w.tenant("acme").await;
    w.member(&acme, "Ann", None, &["member"]).await;
    let (_, lena) = w.member(&acme, "Lena", None, &["lead"]).await;
    schedule_skill(&w, &acme, &lena, "Every minute", EVERY_MINUTE).await;
    let r = rig(&w, Some(3600), INTERVAL);
    r.scheduler.pass().await;
    r.clock.advance(120);
    assert!(stays(&r.monitor.check().await, "scheduled_skill_due"));
    // The tick runs the skill; the queue empties and the skill is recorded as run.
    run_all(&w, r.clock.now()).await;
    assert_eq!(skill_calls(&w), 1);
    // Every minute is due again within the wake interval, so it still stays: that is what the
    // schedule asks for.
    r.clock.advance(61);
    assert!(stays(&r.monitor.check().await, "scheduled_skill_due"));
}

#[tokio::test]
async fn a_connector_keeps_it_up_when_the_tick_comes_before_the_wake_and_not_otherwise() {
    let tracker = PagedConnector::new(
        "tracker",
        vec![Page {
            items: Vec::new(),
            next_cursor: None,
            done: true,
        }],
    );
    let w = World::with_options(WorldOptions {
        manual_worker: true,
        connectors: vec![tracker],
        ..WorldOptions::default()
    });
    w.tenant("acme").await;

    // Ticks every 15 minutes, a wake every hour: a sync is due before the wake.
    let r = rig(&w, Some(3600), INTERVAL);
    r.scheduler.pass().await;
    r.clock.advance(120);
    assert!(stays(&r.monitor.check().await, "connector_sync_due"));
    let due = r.monitor.next_due().await.unwrap();
    assert_eq!(
        due,
        r.clock.now() - chrono::Duration::seconds(120) + chrono::Duration::seconds(INTERVAL as i64)
    );

    // Ticks every two hours, a wake every hour: the wake starts the process in time.
    run_all(&w, r.clock.now()).await;
    let r = rig(&w, Some(3600), 7200);
    r.scheduler.pass().await;
    r.clock.advance(120);
    assert_eq!(r.monitor.check().await, Verdict::Exit);
}
