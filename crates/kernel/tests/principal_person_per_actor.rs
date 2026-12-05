#![allow(clippy::unwrap_used)]

use ko_kernel::{Actor, AgentId, PersonId, Region, SkillId, TenantCtx, TenantId};

#[test]
fn principal_person_per_actor() {
    let (person, owner) = (PersonId::new(), PersonId::new());
    let ctx = TenantCtx::new(
        TenantId::new(),
        Region::new("us-east"),
        Actor::Person(person),
    );
    assert_eq!(ctx.principal_person(), Some(person));
    assert_eq!(ctx.region().as_str(), "us-east");

    let agent = ctx.with_actor(Actor::Agent {
        agent: AgentId::new(),
        on_behalf_of: owner,
    });
    assert_eq!(agent.principal_person(), Some(owner));
    assert_eq!(agent.tenant(), ctx.tenant());
    assert_eq!(agent.region(), ctx.region());

    for actor in [
        Actor::Connector {
            name: "slack".into(),
        },
        Actor::Skill(SkillId::new()),
        Actor::System,
    ] {
        let c = ctx.with_actor(actor.clone());
        assert_eq!(c.actor(), &actor);
        assert_eq!(c.principal_person(), None);
    }
}
