#![allow(clippy::unwrap_used)]

mod common;
use common::tenant;

use ko_control::{ControlError, MemoryRegistry, Tenant, TenantRegistry, TenantStatus, tenant_ctx};
use ko_kernel::{Actor, PersonId, TenantId};

#[tokio::test]
async fn registry_create_and_lookup() {
    let reg = MemoryRegistry::new();
    let t = tenant("acme", &["acme.test"], false, TenantStatus::Active);
    reg.create(t.clone()).await.unwrap();

    assert_eq!(reg.get(t.id).await.unwrap(), Some(t.clone()));
    assert_eq!(reg.get(TenantId::new()).await.unwrap(), None);
    assert_eq!(reg.by_slug("acme").await.unwrap(), Some(t.clone()));
    assert_eq!(reg.by_slug("nope").await.unwrap(), None);

    let b = tenant("beta", &[], false, TenantStatus::Active);
    reg.create(b.clone()).await.unwrap();
    let listed: Vec<String> = reg
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.slug)
        .collect();
    assert_eq!(listed, vec!["acme", "beta"]);

    // Clones share state.
    let clone = reg.clone();
    assert!(clone.by_slug("acme").await.unwrap().is_some());
}

#[tokio::test]
async fn registry_rejects_bad_slug_duplicate_slug_and_domain() {
    let reg = MemoryRegistry::new();
    for bad in [
        "a",
        "-acme",
        "Acme",
        "ac me",
        "acme_co",
        "",
        &"x".repeat(64),
    ] {
        let t = tenant(bad, &[], false, TenantStatus::Active);
        assert!(
            matches!(reg.create(t).await, Err(ControlError::BadSlug(_))),
            "slug {bad:?}"
        );
    }
    // 63 characters is the maximum and is accepted.
    let long = tenant(&"x".repeat(63), &[], false, TenantStatus::Active);
    reg.create(long).await.unwrap();

    reg.create(tenant("acme", &["acme.test"], false, TenantStatus::Active))
        .await
        .unwrap();

    let dup_slug = tenant("acme", &["other.test"], false, TenantStatus::Active);
    assert!(matches!(
        reg.create(dup_slug).await,
        Err(ControlError::SlugTaken(_))
    ));

    let dup_domain = tenant("acme-two", &["ACME.test"], false, TenantStatus::Active);
    assert!(matches!(
        reg.create(dup_domain).await,
        Err(ControlError::DomainTaken(_))
    ));
}

#[tokio::test]
async fn by_email_case_insensitive_and_active_only() {
    let reg = MemoryRegistry::new();
    let active = tenant("acme", &["Acme.Test"], false, TenantStatus::Active);
    reg.create(active.clone()).await.unwrap();
    let suspended = tenant("old", &["old.test"], false, TenantStatus::Suspended);
    reg.create(suspended).await.unwrap();

    let found = reg.by_email("Jane.Doe@ACME.test").await.unwrap().unwrap();
    assert_eq!(found.id, active.id);
    assert_eq!(found.domains, vec!["acme.test".to_string()]);

    assert_eq!(reg.by_email("x@old.test").await.unwrap(), None);
    assert_eq!(reg.by_email("x@unknown.test").await.unwrap(), None);
    assert_eq!(reg.by_email("no-at-sign").await.unwrap(), None);
    assert_eq!(reg.by_email("@acme.test").await.unwrap(), None);
    assert_eq!(reg.by_email("x@").await.unwrap(), None);
}

#[tokio::test]
async fn set_status_unknown() {
    let reg = MemoryRegistry::new();
    let t = tenant("acme", &[], false, TenantStatus::Provisioning);
    reg.create(t.clone()).await.unwrap();

    assert!(matches!(
        reg.set_status(TenantId::new(), TenantStatus::Active).await,
        Err(ControlError::NotFound)
    ));
    reg.set_status(t.id, TenantStatus::Active).await.unwrap();
    assert_eq!(
        reg.get(t.id).await.unwrap().unwrap().status,
        TenantStatus::Active
    );
}

#[tokio::test]
async fn tenant_ctx_requires_active() {
    let actor = Actor::Person(PersonId::new());
    for status in [
        TenantStatus::Provisioning,
        TenantStatus::Suspended,
        TenantStatus::Deleted,
    ] {
        let t: Tenant = tenant("acme", &[], false, status);
        assert!(matches!(
            tenant_ctx(&t, actor.clone()),
            Err(ControlError::TenantNotActive(s)) if s == status
        ));
    }
    let t = tenant("acme", &[], false, TenantStatus::Active);
    let ctx = tenant_ctx(&t, actor.clone()).unwrap();
    assert_eq!(ctx.tenant(), t.id);
    assert_eq!(ctx.region(), &t.region);
    assert_eq!(ctx.actor(), &actor);
}

#[tokio::test]
async fn rename_changes_only_the_name_and_checks_it() {
    let reg = MemoryRegistry::new();
    let t = tenant("acme", &["acme.test"], false, TenantStatus::Active);
    reg.create(t.clone()).await.unwrap();

    let renamed = reg.set_name(t.id, "  Acme Inc.  ").await.unwrap();
    assert_eq!(renamed.name, "Acme Inc.");
    let stored = reg.get(t.id).await.unwrap().unwrap();
    assert_eq!(
        stored,
        Tenant {
            name: "Acme Inc.".to_owned(),
            ..t.clone()
        }
    );
    assert_eq!(reg.by_slug("acme").await.unwrap(), Some(stored));

    for (bad, why) in [
        ("", "empty"),
        ("   ", "blank"),
        ("Acme\nInc", "newline"),
        ("Acme\tInc", "tab"),
        ("Acme\u{0}", "nul"),
        (&"x".repeat(101), "too long"),
    ] {
        assert!(
            matches!(reg.set_name(t.id, bad).await, Err(ControlError::BadName(_))),
            "{why}"
        );
    }
    assert!(reg.set_name(t.id, &"x".repeat(100)).await.is_ok());
    assert!(matches!(
        reg.set_name(TenantId::new(), "Nobody").await,
        Err(ControlError::NotFound)
    ));
    // A refused rename left the last good name.
    assert_eq!(reg.get(t.id).await.unwrap().unwrap().name, "x".repeat(100));
}
