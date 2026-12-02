#![allow(clippy::unwrap_used)]

mod common;
use common::tenant;

use chrono::{TimeZone, Utc};
use ko_control::{
    ControlError, FileRegistry, HostPolicy, MemoryRegistry, ProviderConfig, TenantModelSettings,
    TenantRegistry, TenantStatus, build_tenant_models,
};
use ko_kernel::{PersonId, TenantId};

fn settings(provider: ProviderConfig) -> TenantModelSettings {
    TenantModelSettings {
        provider,
        preset: Some("zai".into()),
        updated_at: Utc.with_ymd_and_hms(2026, 12, 2, 12, 0, 0).unwrap(),
        updated_by: PersonId::new(),
    }
}

fn zai() -> ProviderConfig {
    ProviderConfig::OpenAiCompat {
        base_url: "https://api.z.ai/api/coding/paas/v4".into(),
        model: "glm-5.4".into(),
        self_hosted: false,
        covered_by_agreement: false,
    }
}

async fn exercise(reg: &dyn TenantRegistry) {
    let a = tenant("acme", &[], false, TenantStatus::Active);
    let b = tenant("beta", &[], false, TenantStatus::Active);
    reg.create(a.clone()).await.unwrap();
    reg.create(b.clone()).await.unwrap();
    assert_eq!(reg.model_settings(a.id).await.unwrap(), None);

    let s = settings(zai());
    reg.set_model_settings(a.id, Some(s.clone())).await.unwrap();
    assert_eq!(reg.model_settings(a.id).await.unwrap(), Some(s.clone()));
    // Isolation: the other tenant has none.
    assert_eq!(reg.model_settings(b.id).await.unwrap(), None);
    // Replace, then remove.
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
    // Unknown tenant.
    let r = reg.set_model_settings(TenantId::new(), Some(s)).await;
    assert!(matches!(r, Err(ControlError::NotFound)));
}

#[tokio::test]
async fn memory_registry_stores_settings() {
    exercise(&MemoryRegistry::new()).await;
}

#[tokio::test]
async fn file_registry_stores_settings_and_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tenants.json");
    let reg = FileRegistry::open(&path).await.unwrap();
    exercise(&reg).await;

    let t = tenant("gamma", &[], false, TenantStatus::Active);
    reg.create(t.clone()).await.unwrap();
    let s = settings(zai());
    reg.set_model_settings(t.id, Some(s.clone())).await.unwrap();
    drop(reg);
    let reg = FileRegistry::open(&path).await.unwrap();
    assert_eq!(reg.model_settings(t.id).await.unwrap(), Some(s));
    assert_eq!(reg.list().await.unwrap().len(), 3);
}

#[tokio::test]
async fn a_file_written_before_settings_loads_with_none() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tenants.json");
    let t = tenant("acme", &["acme.test"], false, TenantStatus::Active);
    // The old format: a bare list of tenants.
    std::fs::write(&path, serde_json::to_vec(&vec![t.clone()]).unwrap()).unwrap();
    let reg = FileRegistry::open(&path).await.unwrap();
    assert_eq!(reg.get(t.id).await.unwrap(), Some(t.clone()));
    assert_eq!(reg.model_settings(t.id).await.unwrap(), None);
    // The next write uses the current form and keeps the tenant.
    reg.set_model_settings(t.id, Some(settings(zai())))
        .await
        .unwrap();
    let reg = FileRegistry::open(&path).await.unwrap();
    assert_eq!(reg.get(t.id).await.unwrap(), Some(t));
}

#[test]
fn building_enforces_regulated_mode_and_url_rules() {
    let policy = HostPolicy::default();
    let regulated = tenant("reg", &[], true, TenantStatus::Active);
    let open = tenant("open", &[], false, TenantStatus::Active);

    // Not self-hosted, no agreement: refused for a regulated tenant, fine otherwise.
    let s = settings(zai());
    let err = build_tenant_models(&regulated, &s, Some("sk-x".into()), policy).unwrap_err();
    assert!(matches!(err, ControlError::Model(_)), "{err}");
    let models = build_tenant_models(&open, &s, Some("sk-x".into()), policy).unwrap();
    let info = models.chat.info();
    assert_eq!(
        (info.name.as_str(), info.model.as_str()),
        ("openai-compat", "glm-5.4")
    );
    // Covered by an agreement: allowed for a regulated tenant.
    let covered = settings(ProviderConfig::OpenAiCompat {
        base_url: "https://api.z.ai/api/coding/paas/v4".into(),
        model: "glm-5.4".into(),
        self_hosted: false,
        covered_by_agreement: true,
    });
    build_tenant_models(&regulated, &covered, None, policy).unwrap();

    // Anthropic needs its key.
    let anthropic = settings(ProviderConfig::Anthropic {
        model: "claude-fable-5-2".into(),
        covered_by_agreement: false,
    });
    assert!(matches!(
        build_tenant_models(&open, &anthropic, None, policy),
        Err(ControlError::MissingSecret(_))
    ));

    // Internal addresses are refused.
    let internal = settings(ProviderConfig::OpenAiCompat {
        base_url: "https://169.254.169.254".into(),
        model: "m".into(),
        self_hosted: true,
        covered_by_agreement: false,
    });
    let allow = HostPolicy {
        allow_private: true,
    };
    assert!(matches!(
        build_tenant_models(&open, &internal, None, allow),
        Err(ControlError::BaseUrl(_))
    ));
    // The error never contains the key or the URL.
    let err = build_tenant_models(&open, &internal, Some("sk-secret-1".into()), allow).unwrap_err();
    let text = format!("{err} {err:?}");
    assert!(
        !text.contains("sk-secret-1") && !text.contains("169.254"),
        "{text}"
    );
}
