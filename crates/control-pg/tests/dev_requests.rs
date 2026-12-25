#![allow(clippy::unwrap_used)]
//! Spec 0220: change requests in Postgres (migrations 8 to 10): a row round trip, the slot
//! limit across pools, builds counted by calendar month, and migrations that apply once.

mod common;
use common::TestDb;

use chrono::{DateTime, Duration, TimeZone, Utc};
use ko_control_pg::{
    BudgetScope, DevRequestRow, NewEvent, NewNotification, PgDevRequests, RowEffects, RunBudget,
    Updated, migrate,
};
use ko_kernel::{PersonId, TenantId};
use serde_json::json;
use sqlx::Row;

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 14, 9, 0, 0).unwrap()
}

fn row(id: &str, tenant: TenantId, person: PersonId, at: DateTime<Utc>) -> DevRequestRow {
    DevRequestRow {
        id: id.to_owned(),
        tenant_id: tenant,
        person_id: person,
        title: "Rename a button".to_owned(),
        description: "It should say Add files.".to_owned(),
        route: Some("/vault".to_owned()),
        screenshot: Some(b"\x89PNG\r\n\x1a\n".to_vec()),
        has_screenshot: true,
        status: "planned".to_owned(),
        reason: None,
        branch: None,
        pull_request_url: None,
        canary_id: None,
        created_at: at,
        updated_at: at,
        lane: "ui".to_owned(),
        iteration: 1,
        run_url: None,
        ci: None,
        requester_name: "Ada".to_owned(),
        requester_slug: "acme".to_owned(),
        requester_email: "ada@example.com".to_owned(),
        dispatched_at: None,
        kind: Some("words".to_owned()),
        pointed: Some(json!({ "route": "/vault", "theme": "dark" })),
        shape: Some(json!({ "state": "plan", "rounds": 0 })),
        approved_at: None,
        handoff: None,
        follow_up: None,
    }
}

/// Approves request `id`: queued, approved at `at`, one build counted under `budget`.
async fn approve(
    s: &PgDevRequests,
    id: &str,
    at: DateTime<Utc>,
    budget: Option<RunBudget>,
) -> Updated<()> {
    s.update(id, budget, at, |r| {
        r.status = "queued".to_owned();
        r.approved_at = Some(at);
        Ok::<_, ()>(RowEffects {
            write: true,
            events: vec![NewEvent {
                kind: "approved".to_owned(),
                text: None,
            }],
            count_run: Some("build".to_owned()),
            ..RowEffects::default()
        })
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn dev_requests_round_trip() {
    let Some(db) = TestDb::migrated("dev_requests_round_trip").await else {
        return;
    };
    let s = PgDevRequests::new(db.pool.clone());
    let (tenant, person) = (TenantId::new(), PersonId::new());
    let r = row("cr_one", tenant, person, t0());
    let refused = s
        .insert(
            &r,
            20,
            t0() - Duration::hours(1),
            Duration::hours(1),
            &[NewEvent {
                kind: "filed".to_owned(),
                text: None,
            }],
        )
        .await
        .unwrap();
    assert_eq!(refused, None);
    let back = s.get("cr_one").await.unwrap().unwrap();
    assert!(back.has_screenshot);
    assert_eq!(back.screenshot, None, "reads leave the picture out");
    let mut expected = r.clone();
    expected.screenshot = None;
    assert_eq!(back, expected);
    assert_eq!(s.list(Some((tenant, person)), 10).await.unwrap().len(), 1);
    assert_eq!(
        s.list(Some((tenant, PersonId::new())), 10)
            .await
            .unwrap()
            .len(),
        0
    );

    // A change, its event, a notification and a build in one step.
    let later = t0() + Duration::minutes(5);
    let done = s
        .update("cr_one", None, later, |r| {
            r.status = "opened".to_owned();
            r.branch = Some("dev/cr_one".to_owned());
            Ok::<_, ()>(RowEffects {
                write: true,
                events: vec![NewEvent {
                    kind: "change_asked".to_owned(),
                    text: Some("Make it bigger".to_owned()),
                }],
                notify: vec![NewNotification {
                    kind: "ready_to_try".to_owned(),
                    tenant_slug: "acme".to_owned(),
                    email: "ada@example.com".to_owned(),
                }],
                ..RowEffects::default()
            })
        })
        .await
        .unwrap();
    assert!(matches!(done, Updated::Done { written: true, .. }));
    let events = s.events("cr_one").await.unwrap();
    assert_eq!(
        events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["filed", "change_asked"]
    );
    assert_eq!(events[1].text.as_deref(), Some("Make it bigger"));
    let (unread, items) = s
        .notifications("acme", "ada@example.com", 10)
        .await
        .unwrap();
    assert_eq!((unread, items.len()), (1, 1));
    assert_eq!(items[0].title, "Rename a button");
    assert_eq!(
        s.mark_read("acme", "ada@example.com", None, later)
            .await
            .unwrap(),
        0
    );
    // A refusal writes nothing.
    let refused = s
        .update("cr_one", None, later, |_| Err::<RowEffects, _>("no"))
        .await
        .unwrap();
    assert!(matches!(refused, Updated::Rejected("no")));
    assert!(matches!(
        s.update("cr_none", None, later, |_| Ok::<_, ()>(
            RowEffects::default()
        ))
        .await
        .unwrap(),
        Updated::NotFound
    ));

    // Pictures and bundles.
    s.put_screenshot("cr_one", "after", 1, b"png-1", later)
        .await
        .unwrap();
    s.put_screenshot("cr_one", "after", 2, b"png-2", later)
        .await
        .unwrap();
    assert_eq!(
        s.screenshot("cr_one", "after").await.unwrap(),
        Some((2, b"png-2".to_vec()))
    );
    assert!(
        s.add_canary("abcdef0123456789", "cr_one", 10, later)
            .await
            .unwrap()
    );
    assert!(
        !s.add_canary("abcdef0123456789", "cr_one", 10, later)
            .await
            .unwrap()
    );

    // Merged: files go with it.
    let merged = s
        .update("cr_one", None, later, |r| {
            r.status = "merged".to_owned();
            Ok::<_, ()>(RowEffects {
                write: true,
                drop_files: true,
                ..RowEffects::default()
            })
        })
        .await
        .unwrap();
    let Updated::Done {
        dropped_canaries, ..
    } = merged
    else {
        panic!("not done");
    };
    assert_eq!(dropped_canaries, vec!["abcdef0123456789".to_owned()]);
    assert_eq!(s.screenshot("cr_one", "after").await.unwrap(), None);

    // A changed address (spec 0237): the request and its notifications follow, in that workspace.
    let (old, new) = ("ada@example.com", "ada+old@example.com");
    s.move_address("globex", old, new).await.unwrap();
    assert_eq!(s.get("cr_one").await.unwrap().unwrap().requester_email, old);
    let had = s.notifications("acme", old, 10).await.unwrap();
    for _ in 0..2 {
        s.move_address("acme", old, new).await.unwrap();
        assert_eq!(s.get("cr_one").await.unwrap().unwrap().requester_email, new);
        let (unread, items) = s.notifications("acme", new, 10).await.unwrap();
        assert_eq!((unread, items.len()), (had.0, 1));
        assert_eq!(items[0].id, had.1[0].id);
        assert!(s.notifications("acme", old, 10).await.unwrap().1.is_empty());
    }
    s.move_address("acme", new, old).await.unwrap();

    // Erasure blanks the requester and removes their notifications.
    assert_eq!(s.erase_person(tenant, person, "Someone").await.unwrap(), 1);
    let erased = s.get("cr_one").await.unwrap().unwrap();
    assert_eq!(erased.requester_name, "Someone");
    assert_eq!(erased.requester_email, "");
    assert_eq!(
        s.notifications("acme", "ada@example.com", 10)
            .await
            .unwrap()
            .1
            .len(),
        0
    );
    db.cleanup().await;
}

#[tokio::test]
async fn claim_next_respects_max_running_across_pools() {
    let Some(db) = TestDb::migrated("claim_next_respects_max_running_across_pools").await else {
        return;
    };
    let a = PgDevRequests::new(db.pool.clone());
    let b = PgDevRequests::new(db.reconnect().await);
    let tenant = TenantId::new();
    for i in 0..6 {
        let at = t0() + Duration::seconds(i);
        let r = row(&format!("cr_{i}"), tenant, PersonId::new(), at);
        a.insert(&r, 20, at - Duration::hours(1), Duration::hours(1), &[])
            .await
            .unwrap();
        // Approved in the opposite order of filing: approval time decides.
        approve(
            &a,
            &format!("cr_{i}"),
            t0() + Duration::minutes(10 - i),
            None,
        )
        .await;
    }
    let now = t0() + Duration::hours(1);
    let stale = now - Duration::hours(4);
    let mut tasks = Vec::new();
    for k in 0..8 {
        let s = if k % 2 == 0 { a.clone() } else { b.clone() };
        tasks.push(tokio::spawn(async move {
            s.claim(2, stale, now, "lost", "needs_you").await.unwrap()
        }));
    }
    let mut started = Vec::new();
    for t in tasks {
        started.extend(t.await.unwrap().started.into_iter().map(|r| r.id));
    }
    started.sort();
    assert_eq!(started, vec!["cr_4".to_owned(), "cr_5".to_owned()]);
    let running: i64 =
        sqlx::query("SELECT count(*) AS n FROM dev_change_requests WHERE status = 'dispatched'")
            .fetch_one(&db.pool)
            .await
            .unwrap()
            .get("n");
    assert_eq!(running, 2);

    // A build with no word for too long is lost and frees its slot.
    let much_later = now + Duration::hours(5);
    let c = a
        .claim(
            2,
            much_later - Duration::hours(4),
            much_later,
            "lost",
            "needs_you",
        )
        .await
        .unwrap();
    assert_eq!(c.lost.len(), 2);
    assert!(
        c.lost
            .iter()
            .all(|r| r.status == "failed" && r.reason.as_deref() == Some("lost"))
    );
    assert_eq!(
        c.started.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        vec!["cr_3", "cr_2"]
    );
    db.cleanup().await;
}

#[tokio::test]
async fn builds_count_by_calendar_month_utc() {
    let Some(db) = TestDb::migrated("builds_count_by_calendar_month_utc").await else {
        return;
    };
    let s = PgDevRequests::new(db.pool.clone());
    let tenant = TenantId::new();
    let (ada, bo) = (PersonId::new(), PersonId::new());
    let last_day = Utc.with_ymd_and_hms(2026, 11, 30, 23, 59, 0).unwrap();
    let december = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
    let budget = |month_start| RunBudget {
        person_limit: 2,
        everyone_limit: 3,
        month_start,
    };
    let file = |id: &str, person, at| {
        let r = row(id, tenant, person, at);
        let s = s.clone();
        async move {
            s.insert(&r, 20, at - Duration::hours(1), Duration::hours(1), &[])
                .await
                .unwrap()
        }
    };
    file("cr_n1", ada, last_day).await;
    file("cr_n2", ada, last_day).await;
    assert!(matches!(
        approve(
            &s,
            "cr_n1",
            last_day,
            Some(budget(last_day - Duration::days(29)))
        )
        .await,
        Updated::Done { .. }
    ));
    assert!(matches!(
        approve(
            &s,
            "cr_n2",
            last_day,
            Some(budget(last_day - Duration::days(29)))
        )
        .await,
        Updated::Done { .. }
    ));
    // December: November's builds no longer count.
    for (id, person) in [
        ("cr_d1", ada),
        ("cr_d2", ada),
        ("cr_d3", ada),
        ("cr_d4", bo),
        ("cr_d5", bo),
    ] {
        file(id, person, december).await;
    }
    assert!(matches!(
        approve(&s, "cr_d1", december, Some(budget(december))).await,
        Updated::Done { .. }
    ));
    assert!(matches!(
        approve(&s, "cr_d2", december, Some(budget(december))).await,
        Updated::Done { .. }
    ));
    assert!(matches!(
        approve(&s, "cr_d3", december, Some(budget(december))).await,
        Updated::BudgetSpent(BudgetScope::Person)
    ));
    assert!(matches!(
        approve(&s, "cr_d4", december, Some(budget(december))).await,
        Updated::Done { .. }
    ));
    assert!(matches!(
        approve(&s, "cr_d5", december, Some(budget(december))).await,
        Updated::BudgetSpent(BudgetScope::Everyone)
    ));
    // Nothing was written for a refused build.
    assert_eq!(s.get("cr_d3").await.unwrap().unwrap().status, "planned");
    assert_eq!(s.counts(ada, december).await.unwrap(), (2, 3, 0));
    assert_eq!(
        s.counts(ada, december - Duration::days(30))
            .await
            .unwrap()
            .0,
        4
    );
    assert_eq!(
        s.runs_for_address("acme", "ada@example.com", december)
            .await
            .unwrap(),
        3,
        "both people here share the test's address"
    );
    // A build given back no longer counts.
    s.update("cr_d1", None, december, |r| {
        r.status = "cancelled".to_owned();
        Ok::<_, ()>(RowEffects {
            write: true,
            give_back_run: true,
            ..RowEffects::default()
        })
    })
    .await
    .unwrap();
    assert_eq!(s.counts(ada, december).await.unwrap(), (1, 2, 0));
    db.cleanup().await;
}

#[tokio::test]
async fn migration_8_applies_twice_without_change() {
    let Some(db) = TestDb::migrated("migration_8_applies_twice_without_change").await else {
        return;
    };
    let tables = || async {
        let rows = sqlx::query(
            "SELECT table_name FROM information_schema.tables
             WHERE table_schema = current_schema() AND table_name LIKE 'dev_%'
             ORDER BY table_name",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap();
        rows.iter()
            .map(|r| r.get::<String, _>("table_name"))
            .collect::<Vec<_>>()
    };
    let before = tables().await;
    assert_eq!(
        before,
        vec![
            "dev_access",
            "dev_access_changes",
            "dev_canaries",
            "dev_change_requests",
            "dev_notifications",
            "dev_request_events",
            "dev_runs",
            "dev_screenshots",
            "dev_shape_calls",
        ]
    );
    migrate(&db.pool).await.unwrap();
    migrate(&db.reconnect().await).await.unwrap();
    assert_eq!(tables().await, before);
    let versions: Vec<i32> =
        sqlx::query("SELECT version FROM schema_migrations WHERE version >= 8 ORDER BY version")
            .fetch_all(&db.pool)
            .await
            .unwrap()
            .iter()
            .map(|r| r.get("version"))
            .collect();
    assert_eq!(versions, vec![8, 9, 10, 11]);
    // The status check holds every status of C2 and nothing else.
    let s = PgDevRequests::new(db.pool.clone());
    let mut bad = row("cr_bad", TenantId::new(), PersonId::new(), t0());
    bad.status = "unknown".to_owned();
    assert!(
        s.insert(&bad, 20, t0() - Duration::hours(1), Duration::hours(1), &[])
            .await
            .is_err()
    );
    db.cleanup().await;
}

#[tokio::test]
async fn the_hourly_limit_holds_across_pools() {
    let Some(db) = TestDb::migrated("the_hourly_limit_holds_across_pools").await else {
        return;
    };
    let a = PgDevRequests::new(db.pool.clone());
    let b = PgDevRequests::new(db.reconnect().await);
    let (tenant, person) = (TenantId::new(), PersonId::new());
    let mut tasks = Vec::new();
    for i in 0..30 {
        let s = if i % 2 == 0 { a.clone() } else { b.clone() };
        let r = row(&format!("cr_h{i}"), tenant, person, t0());
        tasks.push(tokio::spawn(async move {
            s.insert(&r, 20, t0() - Duration::hours(1), Duration::hours(1), &[])
                .await
                .unwrap()
        }));
    }
    let mut stored = 0;
    for t in tasks {
        if t.await.unwrap().is_none() {
            stored += 1;
        }
    }
    assert_eq!(stored, 20);
    db.cleanup().await;
}
