#![allow(clippy::unwrap_used)]

mod common;
use common::tenant;

use ko_control::{ControlError, FileRegistry, TenantRegistry, TenantStatus, tenant_ctx};
use ko_kernel::{Actor, PersonId, TenantId};

#[tokio::test]
async fn file_registry_roundtrip_and_rules() {
    let dir = tempfile::tempdir().unwrap();
    let reg = FileRegistry::open(dir.path().join("tenants.json"))
        .await
        .unwrap();
    assert!(reg.list().await.unwrap().is_empty());

    let t = tenant("acme", &["Acme.Test"], false, TenantStatus::Active);
    reg.create(t.clone()).await.unwrap();
    let stored = reg.get(t.id).await.unwrap().unwrap();
    assert_eq!(stored.domains, vec!["acme.test"]);
    assert_eq!(reg.get(TenantId::new()).await.unwrap(), None);
    assert_eq!(reg.by_slug("acme").await.unwrap(), Some(stored.clone()));
    assert_eq!(reg.by_slug("nope").await.unwrap(), None);
    assert_eq!(reg.by_email("Bob@ACME.test").await.unwrap(), Some(stored));
    assert_eq!(reg.by_email("not-an-email").await.unwrap(), None);

    for bad in ["a", "Acme", "-acme", "ac me", &"a".repeat(64)] {
        let r = reg
            .create(tenant(bad, &[], false, TenantStatus::Active))
            .await;
        assert!(matches!(r, Err(ControlError::BadSlug(_))), "{bad}");
    }
    let r = reg
        .create(tenant("acme", &[], false, TenantStatus::Active))
        .await;
    assert!(matches!(r, Err(ControlError::SlugTaken(_))));
    let r = reg
        .create(tenant("other", &["acme.test"], false, TenantStatus::Active))
        .await;
    assert!(matches!(r, Err(ControlError::DomainTaken(_))));
    assert!(reg.by_slug("other").await.unwrap().is_none());

    reg.create(tenant("beta", &[], false, TenantStatus::Active))
        .await
        .unwrap();
    let slugs: Vec<String> = reg
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.slug)
        .collect();
    assert_eq!(slugs, vec!["acme", "beta"]);

    reg.set_status(t.id, TenantStatus::Suspended).await.unwrap();
    assert_eq!(reg.by_email("bob@acme.test").await.unwrap(), None);
    let suspended = reg.get(t.id).await.unwrap().unwrap();
    let actor = Actor::Person(PersonId::new());
    assert!(matches!(
        tenant_ctx(&suspended, actor),
        Err(ControlError::TenantNotActive(TenantStatus::Suspended))
    ));
    assert!(matches!(
        reg.set_status(TenantId::new(), TenantStatus::Active).await,
        Err(ControlError::NotFound)
    ));
}

#[tokio::test]
async fn file_registry_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tenants.json");
    let reg = FileRegistry::open(&path).await.unwrap();
    let a = tenant("acme", &["acme.test"], true, TenantStatus::Active);
    let b = tenant("beta", &[], false, TenantStatus::Provisioning);
    reg.create(a.clone()).await.unwrap();
    reg.create(b.clone()).await.unwrap();
    reg.set_status(b.id, TenantStatus::Active).await.unwrap();
    drop(reg);

    let reg = FileRegistry::open(&path).await.unwrap();
    assert_eq!(reg.get(a.id).await.unwrap(), Some(a.clone()));
    let b2 = reg.by_slug("beta").await.unwrap().unwrap();
    assert_eq!(b2.id, b.id);
    assert_eq!(b2.status, TenantStatus::Active);
    assert_eq!(reg.list().await.unwrap().len(), 2);
    // Rules still hold against reloaded data.
    let r = reg
        .create(tenant("acme", &[], false, TenantStatus::Active))
        .await;
    assert!(matches!(r, Err(ControlError::SlugTaken(_))));
    // No temp file is left behind.
    assert!(!dir.path().join("tenants.json.tmp").exists());
}

#[tokio::test]
async fn file_registry_malformed_file_is_error_and_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tenants.json");
    for content in ["{ not json", "{\"a\":1}", ""] {
        std::fs::write(&path, content).unwrap();
        let r = FileRegistry::open(&path).await;
        assert!(matches!(r, Err(ControlError::Backend(_))), "{content:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
    }
    // A well-formed file that breaks the rules (duplicate slug) is also refused, untouched.
    let t = tenant("acme", &[], false, TenantStatus::Active);
    let mut u = tenant("acme", &[], false, TenantStatus::Active);
    u.id = TenantId::new();
    let dup = serde_json::to_string(&vec![t, u]).unwrap();
    std::fs::write(&path, &dup).unwrap();
    assert!(matches!(
        FileRegistry::open(&path).await,
        Err(ControlError::Backend(_))
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), dup);
    // A directory where the file should be is unreadable, not empty.
    let sub = dir.path().join("dir");
    std::fs::create_dir(&sub).unwrap();
    assert!(matches!(
        FileRegistry::open(&sub).await,
        Err(ControlError::Backend(_))
    ));
}

#[tokio::test]
async fn file_registry_failed_write_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing-dir").join("tenants.json");
    let reg = FileRegistry::open(&path).await.unwrap();
    let r = reg
        .create(tenant("acme", &[], false, TenantStatus::Active))
        .await;
    assert!(matches!(r, Err(ControlError::Backend(_))));
    assert!(reg.list().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn file_registry_concurrent_creates_single_winner_per_slug() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tenants.json");
    let reg = FileRegistry::open(&path).await.unwrap();

    let mut handles = Vec::new();
    for slug in ["alpha", "beta", "gamma"] {
        for _ in 0..8 {
            let reg = reg.clone();
            handles.push(tokio::spawn(async move {
                let r = reg
                    .create(tenant(slug, &[], false, TenantStatus::Active))
                    .await;
                (slug, r.is_ok())
            }));
        }
    }
    let mut wins = std::collections::BTreeMap::<&str, usize>::new();
    for h in handles {
        let (slug, ok) = h.await.unwrap();
        if ok {
            *wins.entry(slug).or_default() += 1;
        }
    }
    assert_eq!(wins.len(), 3);
    assert!(wins.values().all(|n| *n == 1), "{wins:?}");
    assert_eq!(reg.list().await.unwrap().len(), 3);

    let reopened = FileRegistry::open(&path).await.unwrap();
    let slugs: Vec<String> = reopened
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.slug)
        .collect();
    assert_eq!(slugs, vec!["alpha", "beta", "gamma"]);
}

#[tokio::test]
async fn a_rename_is_persisted_and_a_bad_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tenants.json");
    let reg = FileRegistry::open(&path).await.unwrap();
    let t = tenant("acme", &["acme.test"], false, TenantStatus::Active);
    reg.create(t.clone()).await.unwrap();

    assert!(matches!(
        reg.set_name(t.id, " ").await,
        Err(ControlError::BadName(_))
    ));
    assert!(matches!(
        reg.set_name(TenantId::new(), "X Y").await,
        Err(ControlError::NotFound)
    ));
    reg.set_name(t.id, "Acme Inc.").await.unwrap();

    let again = FileRegistry::open(&path).await.unwrap();
    let got = again.get(t.id).await.unwrap().unwrap();
    assert_eq!(got.name, "Acme Inc.");
    assert_eq!(got.slug, "acme");
    assert_eq!(got.id, t.id);
}
