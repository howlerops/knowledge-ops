//! The public clearance profile: what every member of a tenant may read, and nothing else.
//!
//! The graph decides access from a principal, and a principal exists only for a person or the
//! system. A channel is an audience, not one person, so channel answers run as a hidden
//! per-tenant "public" person: role `member`, no team, no clearance, no reports, and no
//! personal knowledge. It is labelled `internal`, so no human (admins included) can read or
//! list it, and its id is derived from the tenant, so it is created once.
//!
//! This is the narrowest approach available without changing `ko-graph` or `ko-answer`; a
//! principal-based entry point in `ko-answer` would replace this module (see the crate notes).

use chrono::{DateTime, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, HAS_ROLE, Label, LabelSet, Person, PersonId, Record, Role, TenantCtx,
    TenantId,
};
use ko_store::Ref;
use ko_worker::TenantRuntime;
use uuid::Uuid;

const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_736c_6163_6b50_7562_6c69_6300_0002);
const PUBLIC_NAME: &str = "Slack channels (public profile)";

fn public_person(tenant: TenantId) -> PersonId {
    PersonId::from_uuid(Uuid::new_v5(&NAMESPACE, tenant.as_uuid().as_bytes()))
}

async fn exists(tenant: &TenantRuntime, id: PersonId) -> Option<bool> {
    let sys = tenant.system_ctx();
    let view = tenant.graph.view(&sys, &Ref::main()).await.ok()?;
    Some(view.node(id.into()).await.ok()?.is_some())
}

async fn create(tenant: &TenantRuntime, id: PersonId, now: DateTime<Utc>) -> Option<()> {
    let sys = tenant.system_ctx();
    let view = tenant.graph.view(&sys, &Ref::main()).await.ok()?;
    let member = view
        .records::<Role>()
        .await
        .ok()?
        .into_iter()
        .find(|r| r.value.name == "member")?
        .value
        .id;
    let person = Record::new(Person {
        id,
        display_name: PUBLIC_NAME.to_owned(),
        email: None,
        manager: None,
        locale: None,
    })
    .with_labels(LabelSet::from_labels([Label::new("internal").ok()?]));
    let mut tx = tenant.graph.tx(&sys, &BranchName::main()).await.ok()?;
    tx.put(person).ok()?;
    tx.link(HAS_ROLE, id.into(), member.into());
    tx.commit_at(
        Cause::System {
            job: "slack_public_profile".to_owned(),
        },
        "slack public profile",
        Vec::new(),
        now,
    )
    .await
    .ok()?;
    Some(())
}

/// A ctx whose reads are exactly what every member of the tenant may read. `None` if the
/// profile cannot be set up (the caller then answers nothing).
pub(crate) async fn ctx(tenant: &TenantRuntime, now: DateTime<Utc>) -> Option<TenantCtx> {
    let id = public_person(tenant.tenant.id);
    if !exists(tenant, id).await? {
        // A concurrent first use may win the race; what matters is that it exists afterwards.
        let created = create(tenant, id, now).await;
        if created.is_none() && !exists(tenant, id).await? {
            return None;
        }
    }
    Some(tenant.ctx(Actor::Person(id)))
}
