#![allow(clippy::unwrap_used)]

mod common;
use common::{TestDb, tenant};

use chrono::{TimeZone, Utc};
use ko_control::{
    ControlError, MemoryRegistry, ProviderConfig, Tenant, TenantModelSettings, TenantRegistry,
    TenantStatus,
};
use ko_control_pg::PgRegistry;
use ko_kernel::{PersonId, TenantId};

// The in-memory registry's behavioural tests (crates/control/tests/registry.rs and
// settings.rs) as functions over any registry; each runs on MemoryRegistry and PgRegistry.

async fn create_and_lookup(reg: &dyn TenantRegistry) {
    let t = tenant("acme", &["acme.test"], false, TenantStatus::Active);
    reg.create(t.clone()).await.unwrap();
    assert_eq!(reg.get(t.id).await.unwrap(), Some(t.clone()));
    assert_eq!(reg.get(TenantId::new()).await.unwrap(), None);
    assert_eq!(reg.by_slug("acme").await.unwrap(), Some(t.clone()));
    assert_eq!(reg.by_slug("nope").await.unwrap(), None);

    // Insert out of order; list is sorted by slug.
    for slug in ["beta", "a1", "a-b"] {
        reg.create(tenant(slug, &[], false, TenantStatus::Active))
            .await
            .unwrap();
    }
    let listed: Vec<String> = reg
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.slug)
        .collect();
    assert_eq!(listed, vec!["a-b", "a1", "acme", "beta"]);
}

async fn rules(reg: &dyn TenantRegistry) {
    for bad in [
        "a",
        "-acme",
        "Acme",
        "ac me",
        "acme_co",
        "",
        &"x".repeat(64),
        "ab\n",
    ] {
        let t = tenant(bad, &[], false, TenantStatus::Active);
        assert!(
            matches!(reg.create(t).await, Err(ControlError::BadSlug(_))),
            "slug {bad:?}"
        );
    }
    reg.create(tenant(&"x".repeat(63), &[], false, TenantStatus::Active))
        .await
        .unwrap();
    reg.create(tenant("acme", &["acme.test"], false, TenantStatus::Active))
        .await
        .unwrap();
    assert!(matches!(
        reg.create(tenant("acme", &["other.test"], false, TenantStatus::Active))
            .await,
        Err(ControlError::SlugTaken(s)) if s == "acme"
    ));
    assert!(matches!(
        reg.create(tenant("acme-two", &["ACME.test"], false, TenantStatus::Active))
            .await,
        Err(ControlError::DomainTaken(d)) if d == "acme.test"
    ));
    // The failed creates left nothing behind (the whole create is atomic).
    assert_eq!(reg.by_slug("acme-two").await.unwrap(), None);
    assert_eq!(
        reg.by_slug("acme").await.unwrap().unwrap().domains,
        vec!["acme.test"]
    );
    // The same id twice is a backend error, not a rule error.
    let t = tenant("gamma", &[], false, TenantStatus::Active);
    reg.create(t.clone()).await.unwrap();
    let mut again = tenant("gamma-2", &[], false, TenantStatus::Active);
    again.id = t.id;
    assert!(matches!(
        reg.create(again).await,
        Err(ControlError::Backend(_))
    ));
}

async fn rename(reg: &dyn TenantRegistry) {
    let t = tenant("acme", &["acme.test"], false, TenantStatus::Active);
    reg.create(t.clone()).await.unwrap();
    let renamed = reg.set_name(t.id, "  Acme Inc.  ").await.unwrap();
    assert_eq!(renamed.name, "Acme Inc.");
    let got = reg.get(t.id).await.unwrap().unwrap();
    assert_eq!(got.name, "Acme Inc.");
    assert_eq!(got.slug, "acme");
    assert_eq!(got.domains, vec!["acme.test"]);
    for bad in ["", "  ", "a\nb", &"x".repeat(101)] {
        assert!(
            matches!(reg.set_name(t.id, bad).await, Err(ControlError::BadName(_))),
            "{bad:?}"
        );
    }
    assert!(matches!(
        reg.set_name(TenantId::new(), "Nobody").await,
        Err(ControlError::NotFound)
    ));
    assert_eq!(reg.get(t.id).await.unwrap().unwrap().name, "Acme Inc.");
}

async fn email_lookup(reg: &dyn TenantRegistry) {
    let active = tenant(
        "acme",
        &["Acme.Test", "acme.example"],
        false,
        TenantStatus::Active,
    );
    reg.create(active.clone()).await.unwrap();
    reg.create(tenant("old", &["old.test"], false, TenantStatus::Suspended))
        .await
        .unwrap();
    let found = reg.by_email("Jane.Doe@ACME.test").await.unwrap().unwrap();
    assert_eq!(found.id, active.id);
    // Domains are lowercase and keep the order they were given.
    assert_eq!(found.domains, vec!["acme.test", "acme.example"]);
    assert_eq!(reg.by_email("x@old.test").await.unwrap(), None);
    assert_eq!(reg.by_email("x@unknown.test").await.unwrap(), None);
    assert_eq!(reg.by_email("no-at-sign").await.unwrap(), None);
    assert_eq!(reg.by_email("@acme.test").await.unwrap(), None);
    assert_eq!(reg.by_email("x@").await.unwrap(), None);
    // Suspending removes the match; reactivating restores it.
    reg.set_status(active.id, TenantStatus::Suspended)
        .await
        .unwrap();
    assert_eq!(reg.by_email("x@acme.test").await.unwrap(), None);
    reg.set_status(active.id, TenantStatus::Active)
        .await
        .unwrap();
    assert!(reg.by_email("x@acme.test").await.unwrap().is_some());
}

async fn status(reg: &dyn TenantRegistry) {
    let t = tenant("acme", &[], true, TenantStatus::Provisioning);
    reg.create(t.clone()).await.unwrap();
    assert!(matches!(
        reg.set_status(TenantId::new(), TenantStatus::Active).await,
        Err(ControlError::NotFound)
    ));
    for s in [
        TenantStatus::Active,
        TenantStatus::Suspended,
        TenantStatus::Deleted,
    ] {
        reg.set_status(t.id, s).await.unwrap();
        let got = reg.get(t.id).await.unwrap().unwrap();
        assert_eq!(got.status, s);
        assert!(got.regulated);
    }
}

fn settings(provider: ProviderConfig) -> TenantModelSettings {
    TenantModelSettings {
        provider,
        preset: Some("zai".into()),
        updated_at: Utc.with_ymd_and_hms(2026, 12, 2, 12, 0, 0).unwrap(),
        updated_by: PersonId::new(),
    }
}

async fn model_settings(reg: &dyn TenantRegistry) {
    let a = tenant("acme", &[], false, TenantStatus::Active);
    let b = tenant("beta", &[], false, TenantStatus::Active);
    reg.create(a.clone()).await.unwrap();
    reg.create(b.clone()).await.unwrap();
    assert_eq!(reg.model_settings(a.id).await.unwrap(), None);

    let s = settings(ProviderConfig::OpenAiCompat {
        base_url: "https://api.z.ai/api/coding/paas/v4".into(),
        model: "glm-5.4".into(),
        self_hosted: false,
        covered_by_agreement: false,
    });
    reg.set_model_settings(a.id, Some(s.clone())).await.unwrap();
    assert_eq!(reg.model_settings(a.id).await.unwrap(), Some(s.clone()));
    assert_eq!(reg.model_settings(b.id).await.unwrap(), None);
    let s2 = settings(ProviderConfig::Anthropic {
        model: "claude-fable-5-2".into(),
        covered_by_agreement: true,
    });
    reg.set_model_settings(a.id, Some(s2.clone()))
        .await
        .unwrap();
    assert_eq!(reg.model_settings(a.id).await.unwrap(), Some(s2));
    reg.set_model_settings(a.id, None).await.unwrap();
    assert_eq!(reg.model_settings(a.id).await.unwrap(), None);
    // Removing settings that are not there is fine; an unknown tenant is not.
    reg.set_model_settings(a.id, None).await.unwrap();
    assert!(matches!(
        reg.set_model_settings(TenantId::new(), Some(s)).await,
        Err(ControlError::NotFound)
    ));
    assert!(matches!(
        reg.set_model_settings(TenantId::new(), None).await,
        Err(ControlError::NotFound)
    ));
}

macro_rules! both {
    ($name:ident, $scenario:ident) => {
        #[tokio::test]
        async fn $name() {
            $scenario(&MemoryRegistry::new()).await;
            let Some(db) = TestDb::migrated(stringify!($name)).await else {
                return;
            };
            $scenario(&PgRegistry::new(db.pool.clone())).await;
            db.cleanup().await;
        }
    };
}

both!(create_and_lookup_same_as_memory, create_and_lookup);
both!(slug_and_domain_rules_same_as_memory, rules);
both!(email_lookup_same_as_memory, email_lookup);
both!(status_changes_same_as_memory, status);
both!(rename_same_as_memory, rename);

#[tokio::test]
async fn a_rename_is_seen_at_once_through_another_connection() {
    let Some(db) = TestDb::migrated("a_rename_is_seen_at_once_through_another_connection").await
    else {
        return;
    };
    let a = PgRegistry::new(db.pool.clone());
    let b = PgRegistry::new(db.reconnect().await);
    let t = tenant("acme", &[], false, TenantStatus::Active);
    a.create(t.clone()).await.unwrap();
    a.set_name(t.id, "Acme Inc.").await.unwrap();
    assert_eq!(b.get(t.id).await.unwrap().unwrap().name, "Acme Inc.");
    db.cleanup().await;
}
both!(model_settings_same_as_memory, model_settings);

#[tokio::test]
async fn two_creates_of_one_slug_one_wins() {
    let Some(db) = TestDb::migrated("two_creates_of_one_slug_one_wins").await else {
        return;
    };
    let reg = PgRegistry::new(db.pool.clone());
    for round in 0..5 {
        let slug = format!("race-{round}");
        let mut tasks = Vec::new();
        for i in 0..10 {
            let reg = reg.clone();
            // Distinct ids and domains: only the slug collides.
            let t = tenant(
                &slug,
                &[&format!("d{round}-{i}.test")],
                false,
                TenantStatus::Active,
            );
            tasks.push(tokio::spawn(async move { reg.create(t).await }));
        }
        let mut won = 0;
        for t in tasks {
            match t.await.unwrap() {
                Ok(()) => won += 1,
                Err(ControlError::SlugTaken(s)) => assert_eq!(s, slug),
                Err(e) => panic!("unexpected error: {e}"),
            }
        }
        assert_eq!(won, 1, "round {round}");
    }
    db.cleanup().await;
}

#[tokio::test]
async fn two_creates_of_one_domain_one_wins() {
    let Some(db) = TestDb::migrated("two_creates_of_one_domain_one_wins").await else {
        return;
    };
    let reg = PgRegistry::new(db.pool.clone());
    let mut tasks = Vec::new();
    for i in 0..10 {
        let reg = reg.clone();
        let t = tenant(
            &format!("tenant-{i}"),
            &["shared.test"],
            false,
            TenantStatus::Active,
        );
        tasks.push(tokio::spawn(async move { reg.create(t).await }));
    }
    let mut won = 0;
    for t in tasks {
        match t.await.unwrap() {
            Ok(()) => won += 1,
            Err(ControlError::DomainTaken(d)) => assert_eq!(d, "shared.test"),
            Err(e) => panic!("unexpected error: {e}"),
        }
    }
    assert_eq!(won, 1);
    // Losers rolled back completely: exactly one tenant exists.
    assert_eq!(reg.list().await.unwrap().len(), 1);
    db.cleanup().await;
}

#[tokio::test]
async fn data_survives_reconnect_and_clones_share_state() {
    let Some(db) = TestDb::migrated("data_survives_reconnect_and_clones_share_state").await else {
        return;
    };
    let reg = PgRegistry::new(db.pool.clone());
    let t: Tenant = tenant("acme", &["acme.test"], true, TenantStatus::Active);
    reg.create(t.clone()).await.unwrap();
    let s = settings(ProviderConfig::Anthropic {
        model: "m".into(),
        covered_by_agreement: false,
    });
    reg.set_model_settings(t.id, Some(s.clone())).await.unwrap();
    assert!(reg.clone().by_slug("acme").await.unwrap().is_some());

    let fresh = PgRegistry::new(db.reconnect().await);
    assert_eq!(fresh.get(t.id).await.unwrap(), Some(t.clone()));
    assert_eq!(fresh.model_settings(t.id).await.unwrap(), Some(s));
    db.cleanup().await;
}

#[tokio::test]
async fn one_tenant_never_sees_anothers_rows() {
    let Some(db) = TestDb::migrated("one_tenant_never_sees_anothers_rows").await else {
        return;
    };
    let reg = PgRegistry::new(db.pool.clone());
    let a = tenant("acme", &["acme.test"], false, TenantStatus::Active);
    let b = tenant("beta", &["beta.test"], false, TenantStatus::Active);
    reg.create(a.clone()).await.unwrap();
    reg.create(b.clone()).await.unwrap();
    let s = settings(ProviderConfig::Anthropic {
        model: "only-a".into(),
        covered_by_agreement: false,
    });
    reg.set_model_settings(a.id, Some(s)).await.unwrap();

    // Each id returns its own tenant, with its own domains, and its own (or no) settings.
    assert_eq!(
        reg.get(a.id).await.unwrap().unwrap().domains,
        vec!["acme.test"]
    );
    assert_eq!(
        reg.get(b.id).await.unwrap().unwrap().domains,
        vec!["beta.test"]
    );
    assert!(reg.model_settings(a.id).await.unwrap().is_some());
    assert_eq!(reg.model_settings(b.id).await.unwrap(), None);
    // Changing one tenant's status or settings leaves the other alone.
    reg.set_status(a.id, TenantStatus::Suspended).await.unwrap();
    assert_eq!(
        reg.get(b.id).await.unwrap().unwrap().status,
        TenantStatus::Active
    );
    reg.set_model_settings(a.id, None).await.unwrap();
    assert_eq!(reg.model_settings(b.id).await.unwrap(), None);
    // An email at one tenant's domain never resolves to the other.
    assert_eq!(reg.by_email("x@beta.test").await.unwrap().unwrap().id, b.id);
    db.cleanup().await;
}
