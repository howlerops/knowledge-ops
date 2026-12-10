#![allow(clippy::unwrap_used)]
mod common;

use std::collections::BTreeSet;

use common::*;
use ko_kernel::*;
use ko_store::Ref;

#[tokio::test]
async fn session_reply_sources_are_tenant_scoped_not_profile() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    let ctx = s.env.ctx(s.alice);
    say(&s.mock, "q1", false);
    s.sessions.start(&ctx, id, false, ts()).await.unwrap();
    say(&s.mock, "q2", false);
    s.sessions
        .reply(&ctx, id, "We deploy on Fridays.", "en", true, ts())
        .await
        .unwrap();

    let view = s.env.graph.view(&s.env.sys(), &Ref::main()).await.unwrap();
    let tenant = view.scope_for(&ScopeKind::Tenant).unwrap();
    let profile = view.scope_for(&ScopeKind::PersonProfile(s.alice)).unwrap();
    let sources = s.sources().await;
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].scopes, BTreeSet::from([tenant]));
    assert!(!sources[0].scopes.contains(&profile));
    // Labels are unchanged: topic labels plus confidential for a flagged reply.
    assert!(sources[0].labels.contains(&label("confidential")));

    // The Interview node itself stays in the interviewee's profile scope.
    assert!(s.interview(id).await.scopes.contains(&profile));
}

#[tokio::test]
async fn session_reply_includes_team_scopes() {
    let s = sx().await;
    let team = TeamId::new();
    let other_team = TeamId::new();
    s.env
        .write(|tx| {
            tx.put(Record::new(Team {
                id: team,
                name: "A".to_owned(),
            }))
            .unwrap();
            tx.ensure_scope(ScopeKind::Team(team), "team:a").unwrap();
            tx.ensure_scope(ScopeKind::Team(other_team), "team:b")
                .unwrap();
        })
        .await;
    let carol = Person {
        id: PersonId::new(),
        display_name: "Carol".to_owned(),
        email: None,
        manager: None,
        locale: None,
    };
    let carol_id = carol.id;
    s.env
        .graph
        .add_person(&s.env.ctx(s.env.admin), carol, &["member"], &[team])
        .await
        .unwrap();

    let q = s.env.add_question("How?", 0.3, None, &[]).await;
    let rec = s
        .sessions
        .propose(
            &s.env.sys(),
            proposal(
                carol_id,
                "Deploys",
                vec![q],
                InterviewMode::Text,
                facts(&[], 0),
            ),
            ts(),
        )
        .await
        .unwrap();
    let id = rec.value.id;
    let ctx = s.env.ctx(carol_id);
    say(&s.mock, "q1", false);
    s.sessions.start(&ctx, id, false, ts()).await.unwrap();
    say(&s.mock, "q2", false);
    s.sessions
        .reply(&ctx, id, "answer", "en", false, ts())
        .await
        .unwrap();

    let view = s.env.graph.view(&s.env.sys(), &Ref::main()).await.unwrap();
    let tenant = view.scope_for(&ScopeKind::Tenant).unwrap();
    let team_scope = view.scope_for(&ScopeKind::Team(team)).unwrap();
    let sources = s.sources().await;
    assert_eq!(sources[0].scopes, BTreeSet::from([tenant, team_scope]));
}
