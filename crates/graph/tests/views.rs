#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_graph::{ROLE_LEAD, ROLE_MEMBER};
use ko_kernel::*;

#[tokio::test]
async fn view_hides_uncleared_labels_as_missing() {
    let e = env().await;
    let main = BranchName::main();
    let open = e.put_doc(&e.admin_ctx(), &main, "open", &[], &[]).await;
    let secret = e
        .put_doc(&e.admin_ctx(), &main, "secret", &["confidential"], &[])
        .await;
    let member = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    let lead = e.add("Lee", Some(e.admin), &[ROLE_LEAD]).await;

    let mv = e.graph.view(&e.ctx(member), &main_ref()).await.unwrap();
    assert!(mv.node(open).await.unwrap().is_some());
    assert!(mv.node(secret).await.unwrap().is_none());
    assert!(mv.node(NodeId::new()).await.unwrap().is_none());
    let docs = mv.nodes_of_type(&TypeName::new("Doc")).await.unwrap();
    assert_eq!(docs.len(), 1);

    let lv = e.graph.view(&e.ctx(lead), &main_ref()).await.unwrap();
    assert!(lv.node(secret).await.unwrap().is_some());
    assert_eq!(
        lv.nodes_of_type(&TypeName::new("Doc")).await.unwrap().len(),
        2
    );
}

#[tokio::test]
async fn view_private_scope_owner_only_profile_visible_to_manager() {
    let e = env().await;
    let main = BranchName::main();
    let lead = e.add("Lee", Some(e.admin), &[ROLE_LEAD]).await;
    let mia = e.add("Mia", Some(lead), &[ROLE_MEMBER]).await;
    let other = e.add("Otto", Some(lead), &[ROLE_MEMBER]).await;

    let v = e.graph.view(&e.ctx(mia), &main_ref()).await.unwrap();
    let private = v.scope_for(&ScopeKind::PersonPrivate(mia)).unwrap();
    let profile = v.scope_for(&ScopeKind::PersonProfile(mia)).unwrap();
    let diary = e
        .put_doc(&e.ctx(mia), &main, "diary", &[], &[private])
        .await;
    let bio = e.put_doc(&e.ctx(mia), &main, "bio", &[], &[profile]).await;

    let sees = |who: PersonId, id: NodeId| {
        let ctx = e.ctx(who);
        let graph = e.graph.clone();
        async move {
            let v = graph.view(&ctx, &main_ref()).await.unwrap();
            v.node(id).await.unwrap().is_some()
        }
    };
    // Private: owner only, not even the manager chain or admin.
    assert!(sees(mia, diary).await);
    assert!(!sees(lead, diary).await);
    assert!(!sees(e.admin, diary).await);
    assert!(!sees(other, diary).await);
    // Profile: owner and anyone above in the chain.
    assert!(sees(mia, bio).await);
    assert!(sees(lead, bio).await);
    assert!(sees(e.admin, bio).await);
    assert!(!sees(other, bio).await);
}

#[tokio::test]
async fn view_edges_hide_unreadable_endpoints() {
    let e = env().await;
    let main = BranchName::main();
    let a = e.put_doc(&e.admin_ctx(), &main, "a", &[], &[]).await;
    let b = e.put_doc(&e.admin_ctx(), &main, "b", &[], &[]).await;
    let secret = e
        .put_doc(&e.admin_ctx(), &main, "s", &["confidential"], &[])
        .await;
    {
        let mut tx = e.graph.tx(&e.admin_ctx(), &main).await.unwrap();
        tx.link("rel", a, b)
            .link("rel", a, secret)
            .link("rel", secret, b);
        tx.commit_at(Cause::Human, "links", vec![], ts())
            .await
            .unwrap();
    }
    let member = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    let mv = e.graph.view(&e.ctx(member), &main_ref()).await.unwrap();
    let out = mv.out(a, None).await.unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].1.id, b);
    assert_eq!(mv.out(a, Some("other")).await.unwrap().len(), 0);
    let inn = mv.inn(b, None).await.unwrap();
    assert_eq!(inn.len(), 1);
    assert_eq!(inn[0].1.id, a);
    // The unreadable node has no visible edges at all.
    assert!(mv.out(secret, None).await.unwrap().is_empty());
    assert!(mv.inn(secret, None).await.unwrap().is_empty());

    let av = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    assert_eq!(av.out(a, None).await.unwrap().len(), 2);
    assert_eq!(av.inn(b, None).await.unwrap().len(), 2);
}

#[tokio::test]
async fn search_filters_before_limit() {
    let e = env().await;
    let main = BranchName::main();
    for i in 0..12 {
        e.put_doc(
            &e.admin_ctx(),
            &main,
            &format!("quarterly secret {i}"),
            &["confidential"],
            &[],
        )
        .await;
    }
    let visible_a = e
        .put_doc(&e.admin_ctx(), &main, "quarterly plan", &[], &[])
        .await;
    let visible_b = e
        .put_doc(&e.admin_ctx(), &main, "quarterly notes", &[], &[])
        .await;
    let member = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    let mv = e.graph.view(&e.ctx(member), &main_ref()).await.unwrap();
    let hits = mv.search("quarterly", None, 2).await.unwrap();
    assert_eq!(hits.len(), 2);
    let ids: Vec<NodeId> = hits.iter().map(|(n, _)| n.id).collect();
    assert!(ids.contains(&visible_a) && ids.contains(&visible_b));
    assert_eq!(mv.search("quarterly", None, 10).await.unwrap().len(), 2);
    assert!(mv.search("quarterly", None, 0).await.unwrap().is_empty());

    let av = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    assert_eq!(av.search("quarterly", None, 5).await.unwrap().len(), 5);
}

#[tokio::test]
async fn view_is_pinned_to_commit() {
    let e = env().await;
    let main = BranchName::main();
    let first = e.put_doc(&e.admin_ctx(), &main, "first", &[], &[]).await;
    let view = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    let later = e.put_doc(&e.admin_ctx(), &main, "later", &[], &[]).await;
    assert!(view.node(first).await.unwrap().is_some());
    assert!(view.node(later).await.unwrap().is_none());
    assert_eq!(
        view.nodes_of_type(&TypeName::new("Doc"))
            .await
            .unwrap()
            .len(),
        1
    );
    let fresh = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    assert!(fresh.node(later).await.unwrap().is_some());
    assert_ne!(fresh.commit(), view.commit());
}

#[tokio::test]
async fn tenant_isolation_through_graph() {
    let graph = new_graph();
    let a = bootstrap_on(&graph).await;
    let b = bootstrap_on(&graph).await;
    let in_a = a
        .put_doc(&a.admin_ctx(), &BranchName::main(), "alpha", &[], &[])
        .await;
    let bv = graph.view(&b.admin_ctx(), &main_ref()).await.unwrap();
    assert!(bv.node(in_a).await.unwrap().is_none());
    assert!(
        bv.nodes_of_type(&TypeName::new("Doc"))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(bv.search("alpha", None, 10).await.unwrap().is_empty());
    // A's admin does not exist as a person in B.
    let cross = ctx_for(b.tenant, Actor::Person(a.admin));
    assert!(graph.principal(&cross, &main_ref()).await.is_err());
    let av = graph.view(&a.admin_ctx(), &main_ref()).await.unwrap();
    assert!(av.node(in_a).await.unwrap().is_some());
}

#[tokio::test]
async fn view_hides_people_scoped_nodes_from_non_members() {
    let e = env().await;
    let main = BranchName::main();
    let lead = e.add("Lee", Some(e.admin), &[ROLE_LEAD]).await;
    let mia = e.add("Mia", Some(lead), &[ROLE_MEMBER]).await;
    let ned = e.add("Ned", Some(lead), &[ROLE_MEMBER]).await;
    let otto = e.add("Otto", Some(lead), &[ROLE_MEMBER]).await;

    let kind = |members: &[PersonId]| ScopeKind::People(members.iter().copied().collect());
    let scope_id = {
        let mut tx = e.graph.tx(&e.system_ctx(), &main).await.unwrap();
        let id = tx.ensure_scope(kind(&[mia, ned]), "thread").unwrap();
        tx.commit_at(Cause::Human, "scope", Vec::new(), ts())
            .await
            .unwrap();
        id
    };
    let note = e
        .put_doc(&e.system_ctx(), &main, "chat", &[], &[scope_id])
        .await;

    let sees = |who: PersonId, id: NodeId| {
        let ctx = e.ctx(who);
        let graph = e.graph.clone();
        async move {
            let v = graph.view(&ctx, &main_ref()).await.unwrap();
            v.node(id).await.unwrap().is_some()
        }
    };
    assert!(sees(mia, note).await);
    assert!(sees(ned, note).await);
    assert!(!sees(otto, note).await);
    assert!(!sees(lead, note).await);
    assert!(!sees(e.admin, note).await);
    let v = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    assert!(
        v.nodes_of_type(&TypeName::new("Doc"))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(v.scope_for(&kind(&[mia, ned])), Some(scope_id));

    // Rewriting the Scope node changes who is in the set.
    let mut tx = e.graph.tx(&e.system_ctx(), &main).await.unwrap();
    tx.put(Record::new(Scope {
        id: scope_id,
        kind: kind(&[mia, otto]),
        name: "thread".into(),
    }))
    .unwrap();
    tx.commit_at(Cause::Human, "share", Vec::new(), ts())
        .await
        .unwrap();
    assert!(sees(otto, note).await);
    assert!(!sees(ned, note).await);
}
