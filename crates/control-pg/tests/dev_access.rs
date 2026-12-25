#![allow(clippy::unwrap_used)]
//! Spec 0223: the in-app access list (migration 11): one entry per workspace and address, and
//! every change written with its audit row or not at all.

mod common;
use common::TestDb;

use chrono::{DateTime, Duration, TimeZone, Utc};
use ko_control_pg::{AccessActor, AccessOutcome, DevAccessRow, PgDevRequests};

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 14, 9, 0, 0).unwrap()
}

fn entry(id: &str, slug: &str, email: &str, role: &str) -> DevAccessRow {
    DevAccessRow {
        id: id.to_owned(),
        tenant_slug: slug.to_owned(),
        email: email.to_owned(),
        role: role.to_owned(),
        monthly_runs: None,
        added_at: t0(),
        updated_at: t0(),
    }
}

fn owner(at: DateTime<Utc>) -> AccessActor {
    AccessActor {
        by_email: "owner@example.com".to_owned(),
        by_tenant_slug: "acme".to_owned(),
        at,
    }
}

#[tokio::test]
async fn access_round_trip_and_unique_pair() {
    let Some(db) = TestDb::migrated("access_round_trip_and_unique_pair").await else {
        return;
    };
    let s = PgDevRequests::new(db.pool.clone());
    let ada = entry("da_ada", "acme", "ada@example.com", "shaper");
    let AccessOutcome::Done { change, .. } = s.access_add(&ada, &owner(t0())).await.unwrap() else {
        panic!("not added");
    };
    assert_eq!(change.action, "added");
    assert_eq!(
        (change.role_before, change.role.as_deref()),
        (None, Some("shaper"))
    );

    // The same pair again, from another pool, is refused; another workspace is not.
    let other = PgDevRequests::new(db.reconnect().await);
    let again = entry("da_ada2", "acme", "ada@example.com", "engineer");
    assert_eq!(
        other.access_add(&again, &owner(t0())).await.unwrap(),
        AccessOutcome::AlreadyListed
    );
    let elsewhere = entry("da_ada3", "globex", "ada@example.com", "engineer");
    assert!(matches!(
        other.access_add(&elsewhere, &owner(t0())).await.unwrap(),
        AccessOutcome::Done { .. }
    ));
    assert_eq!(s.access_list().await.unwrap(), vec![ada.clone(), elsewhere]);
    assert_eq!(
        s.access_find("acme", "ada@example.com").await.unwrap(),
        Some(ada.clone())
    );

    // A change, a change to the same values (nothing written), and a removal.
    let later = t0() + Duration::minutes(1);
    let AccessOutcome::Done { after, change, .. } = s
        .access_update("da_ada", Some("engineer"), Some(Some(5)), &owner(later))
        .await
        .unwrap()
    else {
        panic!("not changed");
    };
    let after = after.unwrap();
    assert_eq!(
        (after.role.as_str(), after.monthly_runs),
        ("engineer", Some(5))
    );
    assert_eq!(after.updated_at, later);
    assert_eq!(
        (
            change.role_before.as_deref(),
            change.monthly_runs_before,
            change.monthly_runs
        ),
        (Some("shaper"), None, Some(5))
    );
    assert!(matches!(
        s.access_update("da_ada", Some("engineer"), None, &owner(later))
            .await
            .unwrap(),
        AccessOutcome::Unchanged(_)
    ));
    assert_eq!(
        s.access_update("da_none", Some("engineer"), None, &owner(later))
            .await
            .unwrap(),
        AccessOutcome::NotFound
    );
    let removed_at = later + Duration::minutes(1);
    assert!(matches!(
        s.access_remove("da_ada", &owner(removed_at)).await.unwrap(),
        AccessOutcome::Done { after: None, .. }
    ));
    assert_eq!(
        s.access_remove("da_ada", &owner(removed_at)).await.unwrap(),
        AccessOutcome::NotFound
    );
    assert_eq!(
        s.access_find("acme", "ada@example.com").await.unwrap(),
        None
    );

    // The audit keeps every change, newest first.
    let changes = s.access_changes(10).await.unwrap();
    assert_eq!(
        changes
            .iter()
            .map(|c| c.action.as_str())
            .collect::<Vec<_>>(),
        vec!["removed", "changed", "added", "added"]
    );
    assert!(changes.iter().all(|c| c.by_email == "owner@example.com"));
    assert_eq!(changes[0].role_before.as_deref(), Some("engineer"));
    assert_eq!(changes[0].role, None);
    db.cleanup().await;
}

#[tokio::test]
async fn a_change_and_its_audit_row_commit_together() {
    let Some(db) = TestDb::migrated("a_change_and_its_audit_row_commit_together").await else {
        return;
    };
    let s = PgDevRequests::new(db.pool.clone());
    let ada = entry("da_ada", "acme", "ada@example.com", "shaper");
    s.access_add(&ada, &owner(t0())).await.unwrap();

    // From now on the audit row cannot be written: the change must not be either.
    for sql in [
        "CREATE FUNCTION refuse_audit() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN RAISE EXCEPTION 'audit refused'; END $$",
        "CREATE TRIGGER refuse_audit BEFORE INSERT ON dev_access_changes
             FOR EACH ROW EXECUTE FUNCTION refuse_audit()",
    ] {
        sqlx::query(sql).execute(&db.pool).await.unwrap();
    }
    let bo = entry("da_bo", "acme", "bo@example.com", "engineer");
    assert!(s.access_add(&bo, &owner(t0())).await.is_err());
    assert!(
        s.access_update("da_ada", Some("engineer"), None, &owner(t0()))
            .await
            .is_err()
    );
    assert!(s.access_remove("da_ada", &owner(t0())).await.is_err());
    assert_eq!(s.access_list().await.unwrap(), vec![ada]);
    assert_eq!(s.access_changes(10).await.unwrap().len(), 1);
    db.cleanup().await;
}

/// Spec 0237: an entry follows a changed address in its workspace, and never overwrites one that
/// is there.
#[tokio::test]
async fn an_entry_follows_a_changed_address() {
    let Some(db) = TestDb::migrated("an_entry_follows_a_changed_address").await else {
        return;
    };
    let s = PgDevRequests::new(db.pool.clone());
    let (old, new) = ("ada@example.com", "ada+old@example.com");
    for e in [
        entry("da_1", "acme", old, "engineer"),
        entry("da_2", "globex", old, "shaper"),
        entry("da_3", "globex", new, "engineer"),
    ] {
        s.access_add(&e, &owner(t0())).await.unwrap();
    }
    let changes = s.access_changes(10).await.unwrap();
    for _ in 0..2 {
        s.move_address("acme", old, new).await.unwrap();
        s.move_address("globex", old, new).await.unwrap();
    }
    let role =
        async |slug: &str, email: &str| s.access_find(slug, email).await.unwrap().map(|r| r.role);
    assert_eq!(role("acme", old).await, None);
    assert_eq!(role("acme", new).await.as_deref(), Some("engineer"));
    assert_eq!(role("globex", new).await.as_deref(), Some("engineer"));
    assert_eq!(role("globex", old).await.as_deref(), Some("shaper"));
    assert_eq!(s.access_changes(10).await.unwrap(), changes);
}
