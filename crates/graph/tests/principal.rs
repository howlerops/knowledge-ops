#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_graph::{GraphError, LABEL_CONFIDENTIAL, ROLE_ADMIN, ROLE_LEAD, ROLE_MEMBER};
use ko_kernel::*;
use ko_store::StoreError;

#[tokio::test]
async fn bootstrap_creates_roles_scopes_admin() {
    let e = env().await;
    let ctx = e.admin_ctx();
    let view = e.graph.view(&ctx, &main_ref()).await.unwrap();

    let roles = view.records::<Role>().await.unwrap();
    let names: Vec<&str> = roles.iter().map(|r| r.value.name.as_str()).collect();
    assert_eq!(roles.len(), 3);
    for n in [ROLE_MEMBER, ROLE_LEAD, ROLE_ADMIN] {
        assert!(names.contains(&n), "missing role {n}");
    }
    let conf = Label::new(LABEL_CONFIDENTIAL).unwrap();
    for r in &roles {
        let cleared = r.value.clearances.contains(&conf);
        assert_eq!(cleared, r.value.name != ROLE_MEMBER, "{}", r.value.name);
    }

    assert_eq!(
        view.scope_for(&ScopeKind::Tenant),
        Some(e.boot.tenant_scope)
    );
    assert_eq!(
        view.scope_for(&ScopeKind::PersonProfile(e.admin)),
        Some(e.boot.admin_profile_scope)
    );
    assert_eq!(
        view.scope_for(&ScopeKind::PersonPrivate(e.admin)),
        Some(e.boot.admin_private_scope)
    );
    assert_eq!(e.boot.admin, e.admin);

    let p = view
        .record::<Person>(e.admin.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p.value.display_name, "Ada");
    let roles_out = view.out(e.admin.into(), Some(HAS_ROLE)).await.unwrap();
    assert_eq!(roles_out.len(), 1);
    assert!(view.principal().roles.contains(ROLE_ADMIN));
    assert_eq!(view.commit(), &e.boot.commit.id);

    // A second bootstrap for the same tenant fails.
    let err = e
        .graph
        .bootstrap(&ctx, person("Again", None))
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::Store(StoreError::GraphExists)));
}

#[tokio::test]
async fn principal_from_graph_roles_teams_clearances_reports() {
    let e = env().await;
    let team = TeamId::new();
    {
        let mut tx = e
            .graph
            .tx(&e.admin_ctx(), &BranchName::main())
            .await
            .unwrap();
        tx.put(Record::new(Team {
            id: team,
            name: "core".into(),
        }))
        .unwrap();
        tx.commit_at(Cause::Human, "team", vec![], ts())
            .await
            .unwrap();
    }
    // admin <- boss <- carol <- dan
    let boss = person("Boss", Some(e.admin));
    let boss_id = boss.id;
    e.graph
        .add_person(&e.admin_ctx(), boss, &[ROLE_LEAD], &[team])
        .await
        .unwrap();
    let carol = e.add("Carol", Some(boss_id), &[ROLE_MEMBER]).await;
    let dan = e.add("Dan", Some(carol), &[ROLE_MEMBER]).await;

    let pa = e
        .graph
        .principal(&e.admin_ctx(), &main_ref())
        .await
        .unwrap();
    assert_eq!(pa.reports, [boss_id, carol, dan].into_iter().collect());
    assert!(pa.roles.contains(ROLE_ADMIN));

    let pb = e
        .graph
        .principal(&e.ctx(boss_id), &main_ref())
        .await
        .unwrap();
    assert_eq!(pb.person, Some(boss_id));
    assert_eq!(pb.reports, [carol, dan].into_iter().collect());
    assert!(pb.roles.contains(ROLE_LEAD) && pb.roles.len() == 1);
    assert_eq!(pb.teams, [team].into_iter().collect());
    assert!(
        pb.clearances
            .contains(&Label::new(LABEL_CONFIDENTIAL).unwrap())
    );
    assert!(!pb.system);

    let pc = e.graph.principal(&e.ctx(carol), &main_ref()).await.unwrap();
    assert_eq!(pc.reports, [dan].into_iter().collect());
    assert!(pc.clearances.is_empty());
    let pd = e.graph.principal(&e.ctx(dan), &main_ref()).await.unwrap();
    assert!(pd.reports.is_empty());

    let sys = e
        .graph
        .principal(&e.system_ctx(), &main_ref())
        .await
        .unwrap();
    assert!(sys.system);
}

#[tokio::test]
async fn principal_for_agent_uses_on_behalf_of() {
    let e = env().await;
    let lead = e.add("Lee", Some(e.admin), &[ROLE_LEAD]).await;
    let ctx = ctx_for(
        e.tenant,
        Actor::Agent {
            agent: AgentId::new(),
            on_behalf_of: lead,
        },
    );
    let p = e.graph.principal(&ctx, &main_ref()).await.unwrap();
    assert_eq!(p.person, Some(lead));
    assert!(p.roles.contains(ROLE_LEAD));
    assert!(!p.system);

    let skill = ctx_for(e.tenant, Actor::Skill(SkillId::new()));
    let p = e.graph.principal(&skill, &main_ref()).await.unwrap();
    assert!(p.roles.is_empty() && !p.system);
}

#[tokio::test]
async fn principal_unknown_person() {
    let e = env().await;
    let ghost = PersonId::new();
    let err = e
        .graph
        .principal(&e.ctx(ghost), &main_ref())
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::UnknownPerson(p) if p == ghost));
    let ctx = ctx_for(
        e.tenant,
        Actor::Agent {
            agent: AgentId::new(),
            on_behalf_of: ghost,
        },
    );
    assert!(matches!(
        e.graph.view(&ctx, &main_ref()).await,
        Err(GraphError::UnknownPerson(_))
    ));
}

#[tokio::test]
async fn system_store_requires_system() {
    let e = env().await;
    assert!(e.graph.system_store(&e.system_ctx()).is_ok());
    assert!(matches!(
        e.graph.system_store(&e.admin_ctx()),
        Err(GraphError::NotSystem)
    ));
}
