#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 0220 rule 1 and 2: change requests live in Postgres when the server has a database, so
//! they survive a restart and two processes share one set of limits. The memory store passes the
//! same suite. Postgres tests skip, saying so, without `KO_TEST_DATABASE_URL`. Also: erasing a
//! person blanks their name and address on their requests (the lead's decision 3).

mod common;
mod dev_kit;

use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use dev_kit::{Kit, Opts, PgSchema, opened, start_time};
use ko_api::{
    ChangeRequest, ChangeRequests, DevBudget, DevEffects, DevEventKind, DevLane, DevLimits,
    DevNotificationKind, DevNotify, MemoryRequests, RateWindow, RequestStatus, RequestsError,
};
use ko_control_pg::{AccessActor, AccessOutcome, BudgetScope, DevAccessRow};
use ko_kernel::{PersonId, TenantId};
use serde_json::json;

const ENG: &str = "acme:eng@example.com";

fn request(id: &str, tenant: TenantId, person: PersonId, at: DateTime<Utc>) -> ChangeRequest {
    ChangeRequest {
        id: id.to_owned(),
        tenant,
        person,
        title: "Rename a button".to_owned(),
        description: "It should say Add files.".to_owned(),
        route: Some("/vault".to_owned()),
        screenshot: None,
        has_screenshot: false,
        status: RequestStatus::Planned,
        reason: None,
        branch: None,
        pull_request_url: None,
        canary_id: None,
        created_at: at,
        updated_at: at,
        lane: DevLane::Ui,
        iteration: 1,
        run_url: None,
        ci: None,
        requester_name: "Ada".to_owned(),
        requester_slug: "acme".to_owned(),
        requester_email: "ada@example.com".to_owned(),
        dispatched_at: None,
        kind: None,
        pointed: None,
        shape: None,
        approved_at: None,
        handoff: false,
        follow_up: None,
    }
}

fn window(now: DateTime<Utc>) -> RateWindow {
    RateWindow {
        max: 2,
        span: Duration::hours(1),
        now,
    }
}

fn budget(person: u32, month_start: DateTime<Utc>) -> DevBudget {
    DevBudget {
        person_limit: person,
        everyone_limit: 100,
        month_start,
    }
}

fn actor(at: DateTime<Utc>) -> AccessActor {
    AccessActor {
        by_email: "owner@example.com".to_owned(),
        by_tenant_slug: "acme".to_owned(),
        at,
    }
}

/// What every store must do, through the trait only.
async fn suite(s: Arc<dyn ChangeRequests>) {
    let t0 = start_time();
    let month = t0 - Duration::days(13);
    let (tenant, person) = (TenantId::new(), PersonId::new());

    // Filing, within the hourly window.
    s.insert(
        request("cr_a", tenant, person, t0),
        window(t0),
        vec![DevEventKind::Filed],
    )
    .await
    .unwrap();
    let t1 = t0 + Duration::minutes(1);
    s.insert(
        request("cr_b", tenant, person, t1),
        window(t1),
        vec![DevEventKind::Filed],
    )
    .await
    .unwrap();
    let t2 = t0 + Duration::minutes(2);
    match s
        .insert(request("cr_c", tenant, person, t2), window(t2), vec![])
        .await
    {
        Err(RequestsError::RateLimited { retry_at }) => {
            assert_eq!(retry_at, t0 + Duration::hours(1));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(s.get("cr_c").await, Err(RequestsError::NotFound)));
    let a = s.get("cr_a").await.unwrap();
    assert_eq!(
        (a.title.as_str(), a.status),
        ("Rename a button", RequestStatus::Planned)
    );
    assert_eq!(a.requester_email, "ada@example.com");
    let mine = s.list(Some((tenant, person)), 10).await.unwrap();
    assert_eq!(
        mine.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["cr_b", "cr_a"]
    );
    assert!(
        s.list(Some((tenant, PersonId::new())), 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Approval counts a build within the caps; a refusal writes nothing.
    let mut approve = |r: &mut ChangeRequest| {
        r.status = RequestStatus::Queued;
        r.approved_at = Some(t2);
        let mut fx = DevEffects::event(DevEventKind::Approved);
        fx.count_run = Some("build");
        Ok(Some(fx))
    };
    let u = s
        .update("cr_a", Some(budget(1, month)), t2, &mut approve)
        .await
        .unwrap();
    assert!(u.written);
    assert!(matches!(
        s.update("cr_b", Some(budget(1, month)), t2, &mut approve)
            .await,
        Err(RequestsError::BudgetSpent(BudgetScope::Person))
    ));
    assert_eq!(s.get("cr_b").await.unwrap().status, RequestStatus::Planned);
    let mut refuse = |r: &mut ChangeRequest| Err(RequestsError::WrongState(r.status));
    assert!(matches!(
        s.update("cr_b", None, t2, &mut refuse).await,
        Err(RequestsError::WrongState(RequestStatus::Planned))
    ));
    let mut nothing = |_: &mut ChangeRequest| Ok(None);
    assert!(
        !s.update("cr_b", None, t2, &mut nothing)
            .await
            .unwrap()
            .written
    );
    assert!(matches!(
        s.update("cr_none", None, t2, &mut nothing).await,
        Err(RequestsError::NotFound)
    ));

    // The slot.
    let c = s.claim(1, t2 - Duration::hours(4), t2).await.unwrap();
    assert_eq!(
        c.started.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["cr_a"]
    );
    let a = s.get("cr_a").await.unwrap();
    assert_eq!(
        (a.status, a.dispatched_at),
        (RequestStatus::Dispatched, Some(t2))
    );
    assert!(
        s.claim(1, t2 - Duration::hours(4), t2)
            .await
            .unwrap()
            .started
            .is_empty()
    );
    let n = s.counts(person, month).await.unwrap();
    assert_eq!((n.person, n.everyone, n.running), (1, 1, 1));
    assert_eq!(
        s.runs_for_address("acme", "ada@example.com", month)
            .await
            .unwrap(),
        1
    );

    // A result: an event and a notification in the same step.
    let t3 = t2 + Duration::minutes(5);
    let mut built = |r: &mut ChangeRequest| {
        r.status = RequestStatus::Opened;
        r.canary_id = Some("canary0123".to_owned());
        r.dispatched_at = None;
        let mut fx = DevEffects::event(DevEventKind::Built);
        fx.notify = vec![DevNotify {
            kind: DevNotificationKind::ReadyToTry,
            tenant_slug: "acme".to_owned(),
            email: "ada@example.com".to_owned(),
        }];
        Ok(Some(fx))
    };
    let u = s.update("cr_a", None, t3, &mut built).await.unwrap();
    assert_eq!(u.notified.len(), 1);
    let (unread, items) = s
        .notifications("acme", "ada@example.com", 10)
        .await
        .unwrap();
    assert_eq!((unread, items.len()), (1, 1));
    assert_eq!(
        (
            items[0].kind.as_str(),
            items[0].request_id.as_str(),
            items[0].title.as_str()
        ),
        ("ready_to_try", "cr_a", "Rename a button")
    );
    assert_eq!(
        s.mark_read("acme", "ada@example.com", None, t3)
            .await
            .unwrap(),
        0
    );
    let events = s.events("cr_a").await.unwrap();
    assert_eq!(
        events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["filed", "approved", "build_started", "built"]
    );
    assert!(
        s.with_canary(tenant, person, "canary0123")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        s.with_canary(tenant, PersonId::new(), "canary0123")
            .await
            .unwrap()
            .is_none()
    );

    // Pictures and bundles.
    s.put_screenshot("cr_a", "after", 1, b"one".to_vec(), t3)
        .await
        .unwrap();
    s.put_screenshot("cr_a", "after", 2, b"two".to_vec(), t3)
        .await
        .unwrap();
    assert_eq!(
        s.screenshot("cr_a", "after").await.unwrap(),
        Some((2, b"two".to_vec()))
    );
    assert_eq!(s.screenshot_tries("cr_a").await.unwrap(), (None, Some(2)));
    assert!(s.add_canary("canary0123", "cr_a", 10, t3).await.unwrap());
    assert!(!s.add_canary("canary0123", "cr_a", 10, t3).await.unwrap());
    let stored = s.canaries().await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].status, Some(RequestStatus::Opened));

    // Checks of the assistant, per person per day.
    let day = t3 - Duration::hours(9);
    for want in [true, true, false] {
        assert_eq!(
            s.take_shape_call(tenant, person, 2, day, t3).await.unwrap(),
            want
        );
    }
    assert_eq!(s.shape_calls(person, day).await.unwrap(), 2);

    // Merged: the files go with it.
    let mut merged = |r: &mut ChangeRequest| {
        r.status = RequestStatus::Merged;
        let mut fx = DevEffects::event(DevEventKind::Shipped);
        fx.drop_files = true;
        Ok(Some(fx))
    };
    let u = s.update("cr_a", None, t3, &mut merged).await.unwrap();
    assert_eq!(u.dropped_canaries, ["canary0123"]);
    assert_eq!(s.screenshot("cr_a", "after").await.unwrap(), None);

    // Erasure blanks the requester on every request of theirs.
    assert_eq!(s.erase_person(tenant, person).await.unwrap(), 2);
    for id in ["cr_a", "cr_b"] {
        let r = s.get(id).await.unwrap();
        assert_eq!(
            (r.requester_name.as_str(), r.requester_email.as_str()),
            ("Someone", "")
        );
    }

    // The access list.
    let entry = DevAccessRow {
        id: "da_one".to_owned(),
        tenant_slug: "acme".to_owned(),
        email: "bo@example.com".to_owned(),
        role: "shaper".to_owned(),
        monthly_runs: Some(4),
        added_at: t3,
        updated_at: t3,
    };
    assert!(matches!(
        s.access_add(entry.clone(), actor(t3)).await.unwrap(),
        AccessOutcome::Done { .. }
    ));
    assert_eq!(
        s.access_add(entry.clone(), actor(t3)).await.unwrap(),
        AccessOutcome::AlreadyListed
    );
    assert_eq!(
        s.access_find("acme", "bo@example.com").await.unwrap(),
        Some(entry.clone())
    );
    assert!(matches!(
        s.access_update("da_one", Some("shaper".to_owned()), None, actor(t3))
            .await
            .unwrap(),
        AccessOutcome::Unchanged(_)
    ));
    assert!(matches!(
        s.access_update("da_one", Some("engineer".to_owned()), Some(None), actor(t3))
            .await
            .unwrap(),
        AccessOutcome::Done { .. }
    ));
    assert!(matches!(
        s.access_remove("da_one", actor(t3)).await.unwrap(),
        AccessOutcome::Done { .. }
    ));
    assert!(s.access_list().await.unwrap().is_empty());
    assert_eq!(
        s.access_changes(10)
            .await
            .unwrap()
            .iter()
            .map(|c| c.action.as_str())
            .collect::<Vec<_>>(),
        ["removed", "changed", "added"]
    );
}

#[tokio::test]
async fn memory_and_postgres_stores_pass_the_same_suite() {
    suite(Arc::new(MemoryRequests::new())).await;
    let Some(db) = PgSchema::new("memory_and_postgres_stores_pass_the_same_suite").await else {
        return;
    };
    let store = db.store().await;
    assert!(store.persistent());
    suite(store).await;
    db.drop_all().await;
}

#[tokio::test]
async fn dev_requests_survive_a_restart_on_postgres() {
    let Some(db) = PgSchema::new("dev_requests_survive_a_restart_on_postgres").await else {
        return;
    };
    // First server: no CI yet, so an approved request is saved and waits.
    let k = Kit::start(Opts::new(ENG).no_ci().store(db.store().await));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (a, r) = k.file_approved(&eng).await;
    assert_eq!(r.json()["dispatch"], json!("not_configured"));
    let b = k.file(&eng).await;
    let before = k.request(&eng, &a).await;

    // A restart with CI set up: the waiting build starts on the first call, nothing is lost.
    let k = k.restart(Opts::new(ENG).store(db.store().await));
    let me = k.get("/v1/me", &eng).await;
    assert_eq!(me.json()["dev_role"], json!("engineer"));
    assert_eq!(k.rec.seen().len(), 1);
    assert_eq!(k.rec.seen()[0].request_id, a);
    let after = k.request(&eng, &a).await;
    assert_eq!(after["status"], json!("dispatched"));
    assert_eq!(after["created_at"], before["created_at"]);
    let kinds: Vec<_> = after["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds, ["filed", "plan_ready", "approved", "build_started"]);
    assert_eq!(k.status(&eng, &b).await, "planned");
    let list = k.get("/v1/dev/requests", &eng).await.json();
    assert_eq!(list["requests"].as_array().unwrap().len(), 2);
    assert_eq!(list["budget"]["runs_used"], json!(1));
    // A result reaches the restarted server.
    let r = k.result(&a, &opened(&a, 1, None)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    drop(k);
    db.drop_all().await;
}

#[tokio::test]
async fn two_processes_never_pass_the_hourly_limit() {
    let Some(db) = PgSchema::new("two_processes_never_pass_the_hourly_limit").await else {
        return;
    };
    let (one, two) = (db.store().await, db.store().await);
    let (tenant, person) = (TenantId::new(), PersonId::new());
    let mut tasks = Vec::new();
    for i in 0..30 {
        let s = if i % 2 == 0 { one.clone() } else { two.clone() };
        tasks.push(tokio::spawn(async move {
            let now = start_time();
            s.insert(
                request(&format!("cr_{i:02}"), tenant, person, now),
                RateWindow {
                    max: 20,
                    span: Duration::hours(1),
                    now,
                },
                vec![],
            )
            .await
        }));
    }
    let mut stored = 0;
    for t in tasks {
        match t.await.unwrap() {
            Ok(()) => stored += 1,
            Err(RequestsError::RateLimited { .. }) => {}
            Err(e) => panic!("{e:?}"),
        }
    }
    assert_eq!(stored, 20);
    assert_eq!(
        one.list(Some((tenant, person)), 100).await.unwrap().len(),
        20
    );
    db.drop_all().await;
}

#[tokio::test]
async fn two_processes_never_pass_max_running() {
    let Some(db) = PgSchema::new("two_processes_never_pass_max_running").await else {
        return;
    };
    let (one, two) = (db.store().await, db.store().await);
    let t0 = start_time();
    for i in 0..6 {
        let at = t0 + Duration::seconds(i);
        one.insert(
            request(&format!("cr_{i}"), TenantId::new(), PersonId::new(), at),
            window(at),
            vec![],
        )
        .await
        .unwrap();
        let mut approve = |r: &mut ChangeRequest| {
            r.status = RequestStatus::Queued;
            r.approved_at = Some(at);
            Ok(Some(DevEffects {
                count_run: Some("build"),
                ..DevEffects::default()
            }))
        };
        one.update(&format!("cr_{i}"), None, at, &mut approve)
            .await
            .unwrap();
    }
    let now = t0 + Duration::minutes(1);
    let mut tasks = Vec::new();
    for k in 0..10 {
        let s = if k % 2 == 0 { one.clone() } else { two.clone() };
        tasks.push(tokio::spawn(async move {
            s.claim(2, now - Duration::hours(4), now).await.unwrap()
        }));
    }
    let mut started = Vec::new();
    for t in tasks {
        started.extend(t.await.unwrap().started.into_iter().map(|r| r.id));
    }
    started.sort();
    assert_eq!(
        started,
        ["cr_0", "cr_1"],
        "the oldest approvals, two at most"
    );
    db.drop_all().await;
}

#[tokio::test]
async fn erasing_a_person_blanks_them_on_their_requests() {
    let k = Kit::start(Opts::new(ENG).limits(DevLimits {
        max_running: 5,
        ..DevLimits::default()
    }));
    let f = k.w.tenant("acme").await;
    let (eng_id, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (a, _) = k.file_approved(&eng).await;
    k.result(&a, &opened(&a, 1, None)).await;
    assert_eq!(
        k.get("/v1/dev/notifications", &eng).await.json()["unread"],
        json!(1)
    );
    assert_eq!(
        ko_api::erase_requester(&k.dev, f.tenant, eng_id)
            .await
            .unwrap(),
        1
    );
    let v = k.request(&eng, &a).await;
    assert_eq!(
        v["requested_by"],
        json!({ "tenant_slug": "acme", "name": "Someone" })
    );
    assert_eq!(
        k.get("/v1/dev/notifications", &eng).await.json()["unread"],
        json!(0),
        "their notifications are gone"
    );
    assert_eq!(k.store.get(&a).await.unwrap().requester_email, "");
}
