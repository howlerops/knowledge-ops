#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeZone, Utc};
use ko_control::{
    ControlError, HostPolicy, MemoryRegistry, MemorySecrets, ProviderConfig, SecretStore, Tenant,
    TenantRegistry, TenantStatus,
};
use ko_kernel::{PersonId, Region, TenantId};
use ko_models::{MockChat, ModelSet};
use ko_worker::{
    Candidate, ConnectionTest, FixedModels, ModelSource, ProviderErrorKind, TEST_INTERVAL,
    TenantModels,
};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 2, 12, 0, 0).unwrap()
}

fn tenant(slug: &str, regulated: bool) -> Tenant {
    Tenant {
        id: TenantId::new(),
        slug: slug.to_owned(),
        name: slug.to_owned(),
        region: Region::new("us-east"),
        domains: vec![],
        regulated,
        status: TenantStatus::Active,
        created_at: now(),
    }
}

struct Rig {
    models: TenantModels,
    registry: MemoryRegistry,
    secrets: MemorySecrets,
}

fn rig(policy: HostPolicy) -> Rig {
    let registry = MemoryRegistry::new();
    let secrets = MemorySecrets::new();
    let default = FixedModels(ModelSet::offline(Arc::new(MockChat::new())));
    let models = TenantModels::new(
        Arc::new(default),
        Arc::new(registry.clone()),
        Arc::new(secrets.clone()),
    )
    .with_host_policy(policy);
    Rig {
        models,
        registry,
        secrets,
    }
}

fn zai(model: &str) -> ProviderConfig {
    ProviderConfig::OpenAiCompat {
        base_url: "https://api.z.ai/api/coding/paas/v4".into(),
        model: model.into(),
        self_hosted: false,
        covered_by_agreement: false,
    }
}

fn candidate(provider: ProviderConfig, key: Option<&str>) -> Candidate {
    Candidate {
        provider,
        preset: Some("zai".into()),
        api_key: key.map(str::to_owned),
    }
}

async fn model_of(r: &Rig, t: &Tenant) -> (String, String) {
    let info = r.models.models_for(t).await.unwrap().chat.info();
    (info.name, info.model)
}

#[tokio::test]
async fn falls_back_to_the_default_then_follows_the_tenant_setting() {
    let r = rig(HostPolicy::default());
    let (a, b) = (tenant("acme", false), tenant("beta", false));
    r.registry.create(a.clone()).await.unwrap();
    r.registry.create(b.clone()).await.unwrap();
    assert_eq!(model_of(&r, &a).await, ("mock".into(), "mock".into()));

    r.models
        .save(
            &a,
            candidate(zai("glm-5.4"), Some("sk-a")),
            PersonId::new(),
            now(),
        )
        .await
        .unwrap();
    // Per-tenant selection: a has its own provider, b still the default.
    assert_eq!(
        model_of(&r, &a).await,
        ("openai-compat".into(), "glm-5.4".into())
    );
    assert_eq!(model_of(&r, &b).await, ("mock".into(), "mock".into()));
    assert!(r.models.key_set(a.id).await.unwrap());
    assert!(!r.models.key_set(b.id).await.unwrap());

    // Changing the model invalidates the cache; an omitted key keeps the existing one.
    r.models
        .save(&a, candidate(zai("glm-5.5"), None), PersonId::new(), now())
        .await
        .unwrap();
    assert_eq!(model_of(&r, &a).await.1, "glm-5.5");
    assert_eq!(
        r.secrets
            .get(a.id, "chat_api_key")
            .await
            .unwrap()
            .as_deref(),
        Some("sk-a")
    );

    // Back to the default: the setting and the key go.
    r.models.clear(a.id).await.unwrap();
    assert_eq!(model_of(&r, &a).await, ("mock".into(), "mock".into()));
    assert!(!r.models.key_set(a.id).await.unwrap());
    assert_eq!(r.models.settings(a.id).await.unwrap(), None);
}

#[tokio::test]
async fn the_built_set_is_cached_until_the_setting_or_key_changes() {
    let r = rig(HostPolicy::default());
    let t = tenant("acme", false);
    r.registry.create(t.clone()).await.unwrap();
    r.models
        .save(
            &t,
            candidate(zai("glm-5.4"), Some("sk-1")),
            PersonId::new(),
            now(),
        )
        .await
        .unwrap();
    let first = r.models.models_for(&t).await.unwrap();
    let second = r.models.models_for(&t).await.unwrap();
    assert!(
        Arc::ptr_eq(&first.chat, &second.chat),
        "same key, same setting: cached"
    );
    // The secret changes behind the cache's back.
    r.secrets.put(t.id, "chat_api_key", "sk-2").await.unwrap();
    let third = r.models.models_for(&t).await.unwrap();
    assert!(!Arc::ptr_eq(&first.chat, &third.chat), "a new key rebuilds");
    let fourth = r.models.models_for(&t).await.unwrap();
    assert!(Arc::ptr_eq(&third.chat, &fourth.chat));
}

#[tokio::test]
async fn a_regulated_tenant_is_refused_a_provider_that_is_not_covered() {
    let r = rig(HostPolicy::default());
    let reg = tenant("regulated", true);
    r.registry.create(reg.clone()).await.unwrap();
    let err = r
        .models
        .save(
            &reg,
            candidate(zai("glm-5.4"), Some("sk-x")),
            PersonId::new(),
            now(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ControlError::Model(_)), "{err}");
    // Nothing was stored, neither the setting nor the key.
    assert_eq!(r.models.settings(reg.id).await.unwrap(), None);
    assert!(!r.models.key_set(reg.id).await.unwrap());

    // Covered by an agreement: allowed.
    let covered = ProviderConfig::OpenAiCompat {
        base_url: "https://api.z.ai/api/coding/paas/v4".into(),
        model: "glm-5.4".into(),
        self_hosted: false,
        covered_by_agreement: true,
    };
    r.models
        .save(
            &reg,
            candidate(covered, Some("sk-x")),
            PersonId::new(),
            now(),
        )
        .await
        .unwrap();

    // A tenant that became regulated after saving an uncovered setting is refused at use.
    let late = tenant("late", false);
    r.registry.create(late.clone()).await.unwrap();
    r.models
        .save(
            &late,
            candidate(zai("glm-5.4"), Some("sk-y")),
            PersonId::new(),
            now(),
        )
        .await
        .unwrap();
    let mut now_regulated = late.clone();
    now_regulated.regulated = true;
    assert!(r.models.models_for(&now_regulated).await.is_err());
}

#[tokio::test]
async fn unsafe_base_urls_are_refused_and_nothing_is_stored() {
    let r = rig(HostPolicy {
        allow_private: true,
    });
    let t = tenant("acme", false);
    r.registry.create(t.clone()).await.unwrap();
    for url in [
        "https://169.254.169.254/latest",
        "http://169.254.169.254",
        "https://127.0.0.1",
        "https://10.0.0.1",
        "https://[::1]",
        "http://api.z.ai",
    ] {
        let provider = ProviderConfig::OpenAiCompat {
            base_url: url.into(),
            model: "m".into(),
            // Not self-hosted, so even the operator's flag does not open private hosts.
            self_hosted: false,
            covered_by_agreement: false,
        };
        let err = r
            .models
            .save(
                &t,
                candidate(provider, Some("sk-z")),
                PersonId::new(),
                now(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ControlError::BaseUrl(_)), "{url}: {err}");
    }
    assert_eq!(r.models.settings(t.id).await.unwrap(), None);
    assert!(!r.models.key_set(t.id).await.unwrap());
    // Self-hosted with the flag: a private host is fine, but link-local never.
    let selfhosted = |url: &str| ProviderConfig::OpenAiCompat {
        base_url: url.into(),
        model: "m".into(),
        self_hosted: true,
        covered_by_agreement: false,
    };
    r.models
        .save(
            &t,
            candidate(selfhosted("http://10.1.2.3:8000"), None),
            PersonId::new(),
            now(),
        )
        .await
        .unwrap();
    assert!(
        r.models
            .save(
                &t,
                candidate(selfhosted("http://169.254.169.254"), None),
                PersonId::new(),
                now()
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn connection_tests_are_limited_to_one_per_five_seconds_per_tenant() {
    let base = Instant::now();
    let offset = Arc::new(Mutex::new(Duration::ZERO));
    let o = offset.clone();
    let registry = MemoryRegistry::new();
    let models = TenantModels::new(
        Arc::new(FixedModels(ModelSet::offline(Arc::new(MockChat::new())))),
        Arc::new(registry.clone()),
        Arc::new(MemorySecrets::new()),
    )
    .with_host_policy(HostPolicy {
        allow_private: true,
    })
    .with_clock(move || base + *o.lock().unwrap());
    let (a, b) = (tenant("acme", false), tenant("beta", false));
    // Nothing listens on port 1: the call fails fast, which still uses the slot.
    let closed = || {
        candidate(
            ProviderConfig::OpenAiCompat {
                base_url: "http://127.0.0.1:1".into(),
                model: "m".into(),
                self_hosted: true,
                covered_by_agreement: false,
            },
            Some("sk-t"),
        )
    };
    let first = models.test_connection(&a, closed(), now()).await.unwrap();
    let ConnectionTest::Done(report) = first else {
        panic!("first test must run");
    };
    assert!(!report.ok);
    assert_eq!(report.error_kind, Some(ProviderErrorKind::Unreachable));
    assert!(!report.structured_output);

    *offset.lock().unwrap() = Duration::from_secs(2);
    let again = models.test_connection(&a, closed(), now()).await.unwrap();
    assert_eq!(
        again,
        ConnectionTest::RateLimited {
            retry_after: TEST_INTERVAL - Duration::from_secs(2)
        }
    );
    // Another tenant is not limited by this one.
    let other = models.test_connection(&b, closed(), now()).await.unwrap();
    assert!(matches!(other, ConnectionTest::Done(_)));
    // After five seconds it runs again.
    *offset.lock().unwrap() = Duration::from_secs(5);
    let later = models.test_connection(&a, closed(), now()).await.unwrap();
    assert!(matches!(later, ConnectionTest::Done(_)));
    // A refused configuration neither calls out nor uses the slot.
    let bad = candidate(zai("m"), None);
    let bad = Candidate {
        provider: ProviderConfig::OpenAiCompat {
            base_url: "https://169.254.169.254".into(),
            model: "m".into(),
            self_hosted: false,
            covered_by_agreement: false,
        },
        ..bad
    };
    assert!(models.test_connection(&a, bad, now()).await.is_err());
}

#[test]
fn error_kinds() {
    use ko_models::ModelError as E;
    let k = |e: E| ProviderErrorKind::of(&e).as_str();
    let st = |status| E::Status {
        status,
        body: String::new(),
    };
    assert_eq!(k(st(401)), "unauthorized");
    assert_eq!(k(st(403)), "unauthorized");
    assert_eq!(k(st(404)), "not_found");
    assert_eq!(k(st(429)), "rate_limited");
    assert_eq!(k(st(500)), "bad_response");
    assert_eq!(k(E::Http("x".into())), "unreachable");
    assert_eq!(k(E::InvalidResponse("x".into())), "bad_response");
    assert_eq!(k(E::SchemaViolation("x".into())), "bad_response");
}
