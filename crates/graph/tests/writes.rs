#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_graph::{GraphError, ROLE_LEAD, ROLE_MEMBER};
use ko_kernel::*;
use ko_policy::{DenyReason, PolicyError};
use ko_store::{MergeOutcome, Ref, StoreError};

fn denied(e: &GraphError) -> Option<&DenyReason> {
    match e {
        GraphError::Policy(PolicyError::Denied(r)) => Some(r),
        _ => None,
    }
}

#[tokio::test]
async fn write_requires_permission_and_clearance() {
    let e = env().await;
    let main = BranchName::main();
    let mia = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    let nobody = e.add("Nobody", Some(e.admin), &[]).await;
    let lead = e.add("Lee", Some(e.admin), &[ROLE_LEAD]).await;

    // member can write plain data
    e.put_doc(&e.ctx(mia), &main, "ok", &[], &[]).await;
    // no role: no Write
    let mut tx = e.graph.tx(&e.ctx(nobody), &main).await.unwrap();
    let err = tx.put_node(doc("x", &[], &[])).err().unwrap();
    assert_eq!(denied(&err), Some(&DenyReason::NoPolicyPermits));
    // member cannot attach a label they are not cleared for
    let mut tx = e.graph.tx(&e.ctx(mia), &main).await.unwrap();
    let err = tx.put_node(doc("x", &["confidential"], &[])).err().unwrap();
    assert!(matches!(
        denied(&err),
        Some(DenyReason::MissingClearance(_))
    ));
    // the lead is cleared
    e.put_doc(&e.ctx(lead), &main, "c", &["confidential"], &[])
        .await;
    // nobody but the owner writes into a private scope
    let v = e.graph.view(&e.ctx(mia), &main_ref()).await.unwrap();
    let private = v.scope_for(&ScopeKind::PersonPrivate(mia)).unwrap();
    for who in [lead, e.admin] {
        let mut tx = e.graph.tx(&e.ctx(who), &main).await.unwrap();
        let err = tx.put_node(doc("x", &[], &[private])).err().unwrap();
        assert_eq!(denied(&err), Some(&DenyReason::PrivateScope));
    }
    e.put_doc(&e.ctx(mia), &main, "mine", &[], &[private]).await;
    // unknown scope fails closed
    let mut tx = e.graph.tx(&e.ctx(mia), &main).await.unwrap();
    let err = tx.put_node(doc("x", &[], &[ScopeId::new()])).err().unwrap();
    assert_eq!(denied(&err), Some(&DenyReason::UnknownScope));
}

#[tokio::test]
async fn agents_and_skills_must_use_branch_on_main() {
    let e = env().await;
    let main = BranchName::main();
    let work = BranchName::new("work").unwrap();
    let agent = ctx_for(
        e.tenant,
        Actor::Agent {
            agent: AgentId::new(),
            on_behalf_of: e.admin,
        },
    );
    let mut tx = e.graph.tx(&agent, &main).await.unwrap();
    tx.put_node(doc("a", &[], &[])).unwrap();
    let err = tx.commit(Cause::Human, "m", vec![]).await.unwrap_err();
    assert!(matches!(err, GraphError::BranchRequired(_)));

    e.graph
        .create_branch(&e.admin_ctx(), &work, &main_ref())
        .await
        .unwrap();
    let mut tx = e.graph.tx(&agent, &work).await.unwrap();
    tx.put_node(doc("a", &[], &[])).unwrap();
    let c = tx.commit(Cause::Human, "m", vec![]).await.unwrap();
    assert_eq!(c.meta.actor, *agent.actor());

    // A skill has no roles, so it cannot put; a link alone still must not reach main.
    let a = e.put_doc(&e.admin_ctx(), &main, "a", &[], &[]).await;
    let b = e.put_doc(&e.admin_ctx(), &main, "b", &[], &[]).await;
    let skill = ctx_for(e.tenant, Actor::Skill(SkillId::new()));
    let mut tx = e.graph.tx(&skill, &main).await.unwrap();
    tx.link("rel", a, b);
    let err = tx.commit(Cause::Human, "m", vec![]).await.unwrap_err();
    assert!(matches!(err, GraphError::BranchRequired(_)));
}

#[tokio::test]
async fn ontology_changes_require_branch() {
    let e = env().await;
    let main = BranchName::main();
    let work = BranchName::new("ont").unwrap();
    let onto = |name: &str| {
        let mut n = doc(name, &[], &[]);
        n.ty = TypeName::new("OntologyType");
        n
    };
    let node = onto("Deal");
    let id = node.id;
    let mut tx = e.graph.tx(&e.admin_ctx(), &main).await.unwrap();
    tx.put_node(node.clone()).unwrap();
    let err = tx.commit(Cause::Human, "m", vec![]).await.unwrap_err();
    assert!(matches!(err, GraphError::BranchRequired(_)));

    e.graph
        .create_branch(&e.admin_ctx(), &work, &main_ref())
        .await
        .unwrap();
    let mut tx = e.graph.tx(&e.admin_ctx(), &work).await.unwrap();
    tx.put_node(node).unwrap();
    tx.commit(Cause::Human, "m", vec![]).await.unwrap();

    // System may change structure on main.
    let rel = {
        let mut n = onto("rel");
        n.ty = TypeName::new("OntologyRelation");
        n
    };
    let mut tx = e.graph.tx(&e.system_ctx(), &main).await.unwrap();
    tx.put_node(rel).unwrap();
    tx.commit(Cause::System { job: "t".into() }, "m", vec![])
        .await
        .unwrap();

    // Deleting an ontology node on main by a human is also refused.
    let main_node = onto("Gone");
    let gone = main_node.id;
    let mut tx = e.graph.tx(&e.system_ctx(), &main).await.unwrap();
    tx.put_node(main_node).unwrap();
    tx.commit(Cause::System { job: "t".into() }, "m", vec![])
        .await
        .unwrap();
    let mut tx = e.graph.tx(&e.admin_ctx(), &main).await.unwrap();
    tx.delete_node(gone);
    let err = tx.commit(Cause::Human, "m", vec![]).await.unwrap_err();
    assert!(matches!(err, GraphError::BranchRequired(_)));
    let _ = id;
}

fn claim(subject: NodeId, object: ClaimObject, confidential: bool) -> Claim {
    Claim {
        id: ClaimId::new(),
        subject,
        predicate: "owns".into(),
        object,
        statement: "x owns y".into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential,
        asserted_at: ts(),
    }
}

fn source(text: &str) -> Source {
    Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: text.into(),
            language: "en".into(),
        },
        author: None,
        captured_at: ts(),
    }
}

#[tokio::test]
async fn assert_claim_propagates_labels_scopes_and_edges() {
    let e = env().await;
    let main = BranchName::main();
    let sys = e.system_ctx();
    let subject = e.put_doc(&sys, &main, "subject", &[], &[]).await;
    let object = e.put_doc(&sys, &main, "object", &[], &[]).await;
    let team = TeamId::new();

    let mut tx = e.graph.tx(&sys, &main).await.unwrap();
    let team_scope = tx.ensure_scope(ScopeKind::Team(team), "team").unwrap();
    // ensure_scope is idempotent, also for pre-existing scopes
    assert_eq!(
        tx.ensure_scope(ScopeKind::Team(team), "team").unwrap(),
        team_scope
    );
    assert_eq!(
        tx.ensure_scope(ScopeKind::Tenant, "tenant").unwrap(),
        e.boot.tenant_scope
    );
    let s1 = tx
        .add_source(
            Record::new(source("one"))
                .with_labels(LabelSet::from_labels([Label::new("hr").unwrap()]))
                .with_scope(e.boot.tenant_scope),
        )
        .unwrap();
    let s2 = tx
        .add_source(
            Record::new(source("two"))
                .with_labels(LabelSet::from_labels([Label::new("legal").unwrap()]))
                .with_scope(team_scope),
        )
        .unwrap();
    // scopes empty -> union of the sources' scopes
    let c1 = tx
        .assert_claim(
            claim(subject, ClaimObject::Node(object), false),
            &[s1, s2],
            Some(e.admin),
            &[],
        )
        .unwrap();
    // explicit scopes win
    let c2 = tx
        .assert_claim(
            claim(subject, ClaimObject::Value(serde_json::json!(3)), false),
            &[s1],
            None,
            &[team_scope],
        )
        .unwrap();
    tx.commit_at(Cause::Human, "claims", vec![s1, s2], ts())
        .await
        .unwrap();

    let v = e.graph.view(&sys, &main_ref()).await.unwrap();
    let r1 = v.record::<Claim>(c1.into()).await.unwrap().unwrap();
    let labels: Vec<&str> = r1.labels.iter().map(|l| l.as_str()).collect();
    assert_eq!(labels, ["hr", "legal"]);
    assert_eq!(
        r1.scopes,
        [e.boot.tenant_scope, team_scope].into_iter().collect()
    );
    let out = v.out(c1.into(), None).await.unwrap();
    let count = |ty: &str, to: NodeId| {
        out.iter()
            .filter(|(edge, n)| edge.ty.as_str() == ty && n.id == to)
            .count()
    };
    assert_eq!(count(DERIVED_FROM, s1.into()), 1);
    assert_eq!(count(DERIVED_FROM, s2.into()), 1);
    assert_eq!(count(ASSERTED_BY, e.admin.into()), 1);
    assert_eq!(count(ABOUT, subject), 1);
    assert_eq!(count(ABOUT, object), 1);
    assert_eq!(count(IN_SCOPE, e.boot.tenant_scope.into()), 1);
    assert_eq!(count(IN_SCOPE, team_scope.into()), 1);

    let r2 = v.record::<Claim>(c2.into()).await.unwrap().unwrap();
    assert_eq!(r2.scopes, [team_scope].into_iter().collect());
    let out2 = v.out(c2.into(), Some(ABOUT)).await.unwrap();
    assert_eq!(out2.len(), 1);
    // The claim is reachable from its source.
    assert_eq!(v.inn(s1.into(), Some(DERIVED_FROM)).await.unwrap().len(), 2);
}

#[tokio::test]
async fn assert_claim_confidential_label() {
    let e = env().await;
    let main = BranchName::main();
    let subject = e.put_doc(&e.admin_ctx(), &main, "subject", &[], &[]).await;
    let mia = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    let mut tx = e.graph.tx(&e.admin_ctx(), &main).await.unwrap();
    let s = tx.add_source(Record::new(source("plain"))).unwrap();
    let c = tx
        .assert_claim(
            claim(subject, ClaimObject::Value(serde_json::json!(1)), true),
            &[s],
            None,
            &[],
        )
        .unwrap();
    tx.commit_at(Cause::Human, "c", vec![s], ts())
        .await
        .unwrap();

    let av = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    let rec = av.record::<Claim>(c.into()).await.unwrap().unwrap();
    assert!(rec.labels.contains(&Label::new("confidential").unwrap()));
    let mv = e.graph.view(&e.ctx(mia), &main_ref()).await.unwrap();
    assert!(mv.record::<Claim>(c.into()).await.unwrap().is_none());
    // The unlabeled source stays readable, the claim does not leak through its edges.
    assert!(mv.node(s.into()).await.unwrap().is_some());
    assert!(mv.inn(s.into(), None).await.unwrap().is_empty());

    // A member cannot assert a confidential claim: not cleared for the label.
    let mut tx = e.graph.tx(&e.ctx(mia), &main).await.unwrap();
    let ms = tx.add_source(Record::new(source("m"))).unwrap();
    let err = tx
        .assert_claim(
            claim(subject, ClaimObject::Value(serde_json::json!(1)), true),
            &[ms],
            None,
            &[],
        )
        .err()
        .unwrap();
    assert!(matches!(
        denied(&err),
        Some(DenyReason::MissingClearance(_))
    ));
}

#[tokio::test]
async fn assert_claim_unknown_source() {
    let e = env().await;
    let main = BranchName::main();
    let subject = e.put_doc(&e.admin_ctx(), &main, "subject", &[], &[]).await;
    let mut tx = e.graph.tx(&e.admin_ctx(), &main).await.unwrap();
    let ghost = SourceId::new();
    // Spec 0123: a source this transaction did not add is looked up at commit, by id.
    tx.assert_claim(
        claim(subject, ClaimObject::Value(serde_json::json!(1)), false),
        &[ghost],
        None,
        &[],
    )
    .unwrap();
    let head = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    let err = tx
        .commit_at(Cause::Human, "c", vec![], ts())
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::UnknownSource(s) if s == ghost));
    // Nothing was committed.
    let after = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    assert_eq!(head.commit(), after.commit());
}

#[tokio::test]
async fn add_person_requires_admin() {
    let e = env().await;
    let mia = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    let lead = e.add("Lee", Some(e.admin), &[ROLE_LEAD]).await;
    for who in [mia, lead] {
        let err = e
            .graph
            .add_person(&e.ctx(who), person("New", None), &[ROLE_MEMBER], &[])
            .await
            .unwrap_err();
        assert!(denied(&err).is_some(), "{err:?}");
    }
    let err = e
        .graph
        .add_person(&e.admin_ctx(), person("New", None), &["wizard"], &[])
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::UnknownRole(r) if r == "wizard"));
    let err = e
        .graph
        .add_person(
            &e.admin_ctx(),
            person("New", Some(PersonId::new())),
            &[],
            &[],
        )
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::UnknownPerson(_)));
}

#[tokio::test]
async fn merge_requires_merge_permission() {
    let e = env().await;
    let main = BranchName::main();
    let work = BranchName::new("work").unwrap();
    let mia = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    let lead = e.add("Lee", Some(e.admin), &[ROLE_LEAD]).await;
    e.graph
        .create_branch(&e.ctx(mia), &work, &main_ref())
        .await
        .unwrap();
    let id = e.put_doc(&e.ctx(mia), &work, "draft", &[], &[]).await;

    let err = e
        .graph
        .merge(&e.ctx(mia), &work, &main, &[], "merge")
        .await
        .unwrap_err();
    assert!(denied(&err).is_some());
    let v = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    assert!(v.node(id).await.unwrap().is_none());

    let out = e
        .graph
        .merge(&e.ctx(lead), &work, &main, &[], "merge")
        .await
        .unwrap();
    assert!(matches!(
        out,
        MergeOutcome::FastForward(_) | MergeOutcome::Merged(_)
    ));
    let v = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    assert!(v.node(id).await.unwrap().is_some());

    // System passes.
    let w2 = BranchName::new("w2").unwrap();
    e.graph
        .create_branch(&e.system_ctx(), &w2, &main_ref())
        .await
        .unwrap();
    e.put_doc(&e.admin_ctx(), &w2, "more", &[], &[]).await;
    e.graph
        .merge(&e.system_ctx(), &w2, &main, &[], "sys")
        .await
        .unwrap();
}

#[tokio::test]
async fn tx_head_moved() {
    let e = env().await;
    let main = BranchName::main();
    let mut first = e.graph.tx(&e.admin_ctx(), &main).await.unwrap();
    let mut second = e.graph.tx(&e.admin_ctx(), &main).await.unwrap();
    first.put_node(doc("one", &[], &[])).unwrap();
    second.put_node(doc("two", &[], &[])).unwrap();
    let c1 = first.commit(Cause::Human, "1", vec![]).await.unwrap();
    let err = second.commit(Cause::Human, "2", vec![]).await.unwrap_err();
    assert!(matches!(
        err,
        GraphError::Store(StoreError::HeadMoved { .. })
    ));
    // The caller retries on the new head.
    let mut retry = e.graph.tx(&e.admin_ctx(), &main).await.unwrap();
    retry.put_node(doc("two", &[], &[])).unwrap();
    let c2 = retry.commit(Cause::Human, "2", vec![]).await.unwrap();
    assert_eq!(c2.parents, vec![c1.id]);
}

#[tokio::test]
async fn empty_tx_is_rejected_and_actor_recorded() {
    let e = env().await;
    let main = BranchName::main();
    let tx = e.graph.tx(&e.admin_ctx(), &main).await.unwrap();
    assert!(tx.is_empty());
    let err = tx.commit(Cause::Human, "m", vec![]).await.unwrap_err();
    assert!(matches!(err, GraphError::Store(StoreError::EmptyCommit)));

    let mut tx = e.graph.tx(&e.admin_ctx(), &main).await.unwrap();
    tx.put_node(doc("d", &[], &[])).unwrap();
    let c = tx.commit_at(Cause::Human, "m", vec![], ts()).await.unwrap();
    assert_eq!(c.meta.actor, Actor::Person(e.admin));
    assert_eq!(c.meta.at, ts());
    let _ = Ref::main();
}

#[tokio::test]
async fn tx_at_detects_moved_head() {
    let e = env().await;
    let main = BranchName::main();
    let pinned = e
        .graph
        .view(&e.admin_ctx(), &main_ref())
        .await
        .unwrap()
        .commit()
        .clone();
    e.put_doc(&e.admin_ctx(), &main, "moves head", &[], &[])
        .await;
    let mut tx = e.graph.tx_at(&e.admin_ctx(), &main, &pinned).await.unwrap();
    tx.put_node(doc("late", &[], &[])).unwrap();
    let err = tx.commit(Cause::Human, "m", vec![]).await.unwrap_err();
    assert!(matches!(
        err,
        GraphError::Store(StoreError::HeadMoved { .. })
    ));
    // Pinned to the current head it succeeds.
    let head = e
        .graph
        .view(&e.admin_ctx(), &main_ref())
        .await
        .unwrap()
        .commit()
        .clone();
    let mut tx = e.graph.tx_at(&e.admin_ctx(), &main, &head).await.unwrap();
    tx.put_node(doc("ok", &[], &[])).unwrap();
    tx.commit(Cause::Human, "m", vec![]).await.unwrap();
}

#[tokio::test]
async fn tx_on_behalf_records_actor_and_requires_system() {
    let e = env().await;
    let main = BranchName::main();
    let nobody = e.add("Nobody", Some(e.admin), &[ROLE_MEMBER]).await;
    let who = Actor::Person(nobody);
    // Not a system ctx.
    let err = e
        .graph
        .tx_on_behalf(&e.admin_ctx(), &main, who.clone())
        .await
        .err()
        .unwrap();
    assert!(matches!(err, GraphError::NotSystem));
    // A confidential write the member could not make themselves is attributed to them.
    let mut tx = e
        .graph
        .tx_on_behalf(&e.system_ctx(), &main, who.clone())
        .await
        .unwrap();
    tx.put_node(doc("secret", &["confidential"], &[])).unwrap();
    let c = tx.commit(Cause::Human, "m", vec![]).await.unwrap();
    assert_eq!(c.meta.actor, who);
}

#[tokio::test]
async fn tx_on_behalf_still_blocks_agents_on_main() {
    let e = env().await;
    let main = BranchName::main();
    let agent = Actor::Agent {
        agent: AgentId::new(),
        on_behalf_of: e.admin,
    };
    let mut tx = e
        .graph
        .tx_on_behalf(&e.system_ctx(), &main, agent.clone())
        .await
        .unwrap();
    tx.put_node(doc("a", &[], &[])).unwrap();
    let err = tx.commit(Cause::Human, "m", vec![]).await.unwrap_err();
    assert!(matches!(err, GraphError::BranchRequired(_)));
    let skill = Actor::Skill(SkillId::new());
    let mut tx = e
        .graph
        .tx_on_behalf(&e.system_ctx(), &main, skill)
        .await
        .unwrap();
    tx.put_node(doc("b", &[], &[])).unwrap();
    let err = tx.commit(Cause::Human, "m", vec![]).await.unwrap_err();
    assert!(matches!(err, GraphError::BranchRequired(_)));
    // On a branch an agent actor is fine.
    let work = BranchName::new("work").unwrap();
    e.graph
        .create_branch(&e.admin_ctx(), &work, &main_ref())
        .await
        .unwrap();
    let mut tx = e
        .graph
        .tx_on_behalf(&e.system_ctx(), &work, agent.clone())
        .await
        .unwrap();
    tx.put_node(doc("c", &[], &[])).unwrap();
    let c = tx.commit(Cause::Human, "m", vec![]).await.unwrap();
    assert_eq!(c.meta.actor, agent);
}
