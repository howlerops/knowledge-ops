#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_control::{ControlError, TenantStatus};
use ko_kernel::*;
use ko_models::ModelSet;
use ko_store::Ref;
use ko_worker::{NewTenant, Runtime, RuntimeError};

#[tokio::test]
async fn provision_creates_active_tenant_with_admin() {
    let e = env();
    let admin = admin_person("Ada");
    let admin_id = admin.id;
    let tenant =
        e.rt.provision(
            NewTenant {
                slug: "acme-co".into(),
                name: "Acme Co".into(),
                region: Region::new("eu-west"),
                domains: vec!["Acme.Example".into()],
                regulated: false,
                admin,
            },
            ts(),
        )
        .await
        .unwrap();
    assert_eq!(tenant.status, TenantStatus::Active);
    assert_eq!(tenant.slug, "acme-co");
    assert_eq!(tenant.domains, vec!["acme.example".to_owned()]);
    assert_eq!(tenant.created_at, ts());

    let stored = e.rt.registry().get(tenant.id).await.unwrap().unwrap();
    assert_eq!(stored, tenant);
    assert_eq!(
        e.rt.registry()
            .by_email("ada@acme.example")
            .await
            .unwrap()
            .map(|t| t.id),
        Some(tenant.id)
    );

    // The graph is bootstrapped with the admin holding the admin role.
    let rt = e.rt.tenant(tenant.id).await.unwrap();
    assert_eq!(rt.ctx(Actor::System).region().as_str(), "eu-west");
    let ctx = rt.ctx(Actor::Person(admin_id));
    let principal = rt.graph.principal(&ctx, &Ref::main()).await.unwrap();
    assert!(principal.roles.contains("admin"));
    let view = rt.graph.view(&ctx, &Ref::main()).await.unwrap();
    let person = view
        .record::<Person>(admin_id.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(person.value.display_name, "Ada");

    // Registry rules are enforced: slug and domain are unique.
    let dup =
        e.rt.provision(
            NewTenant {
                slug: "acme-co".into(),
                name: "Other".into(),
                region: Region::new("us-east"),
                domains: vec![],
                regulated: false,
                admin: admin_person("Bob"),
            },
            ts(),
        )
        .await;
    assert!(matches!(
        dup,
        Err(RuntimeError::Control(ControlError::SlugTaken(_)))
    ));
    let dup =
        e.rt.provision(
            NewTenant {
                slug: "other".into(),
                name: "Other".into(),
                region: Region::new("us-east"),
                domains: vec!["acme.example".into()],
                regulated: false,
                admin: admin_person("Bob"),
            },
            ts(),
        )
        .await;
    assert!(matches!(
        dup,
        Err(RuntimeError::Control(ControlError::DomainTaken(_)))
    ));
}

#[tokio::test]
async fn unknown_and_suspended_tenants_rejected() {
    let e = env();
    let missing = TenantId::new();
    assert!(matches!(
        e.rt.tenant(missing).await,
        Err(RuntimeError::UnknownTenant(id)) if id == missing
    ));

    let t = e.tenant("acme-co").await;
    e.rt.registry()
        .set_status(t.id(), TenantStatus::Suspended)
        .await
        .unwrap();
    assert!(matches!(
        e.rt.tenant(t.id()).await,
        Err(RuntimeError::Control(ControlError::TenantNotActive(
            TenantStatus::Suspended
        )))
    ));

    // Reactivated tenants work again; provisioning ones do not.
    e.rt.registry()
        .set_status(t.id(), TenantStatus::Active)
        .await
        .unwrap();
    assert!(e.rt.tenant(t.id()).await.is_ok());
    e.rt.registry()
        .set_status(t.id(), TenantStatus::Provisioning)
        .await
        .unwrap();
    assert!(matches!(
        e.rt.tenant(t.id()).await,
        Err(RuntimeError::Control(ControlError::TenantNotActive(
            TenantStatus::Provisioning
        )))
    ));
}

#[tokio::test]
async fn in_memory_runtime_provisions() {
    let chat = std::sync::Arc::new(ko_models::MockChat::new());
    let rt = Runtime::in_memory(ModelSet::offline(chat));
    let tenant = rt
        .provision(
            NewTenant {
                slug: "solo".into(),
                name: "Solo".into(),
                region: Region::new("us-east"),
                domains: vec![],
                regulated: true,
                admin: admin_person("Ada"),
            },
            ts(),
        )
        .await
        .unwrap();
    // MockChat and HashEmbedder are self-hosted, so even a regulated tenant is allowed.
    assert!(rt.tenant(tenant.id).await.is_ok());
}
