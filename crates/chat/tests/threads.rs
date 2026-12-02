#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_chat::{ChatError, ThreadRole, TurnView};
use ko_graph::{ROLE_LEAD, ROLE_MEMBER};
use ko_kernel::*;
use ko_store::Ref;

#[tokio::test]
async fn thread_private_to_owner_not_admin_not_manager() {
    let w = W::new().await;
    let lee = w.person("Lee", &[ROLE_LEAD]).await;
    let mia = w.person_under("Mia", &[ROLE_MEMBER], lee).await;
    let t = w.thread(mia).await;
    assert_eq!(t.owner, mia);

    // The owner reads it.
    let tv = w.engine.thread(&w.ctx(mia), t.id).await.unwrap();
    assert_eq!(tv.role, ThreadRole::Owner);
    assert_eq!(w.engine.list_threads(&w.ctx(mia)).await.unwrap().len(), 1);

    // Her manager (a lead), the admin and a stranger: it does not exist.
    let stranger = w.person("Sam", &[ROLE_MEMBER]).await;
    for who in [lee, w.admin, stranger] {
        let ctx = w.ctx(who);
        assert!(matches!(
            w.engine.thread(&ctx, t.id).await,
            Err(ChatError::UnknownThread(id)) if id == t.id
        ));
        assert!(matches!(
            w.engine
                .ask(&ctx, t.id, "hello?", &ko_answer::NoSteps, ts(2))
                .await,
            Err(ChatError::UnknownThread(_))
        ));
        assert!(w.engine.list_threads(&ctx).await.unwrap().is_empty());
        assert!(!w.sees(who, t.id.into()).await);
        // Not even the scope node, which would list the members.
        let v = w.graph.view(&ctx, &Ref::main()).await.unwrap();
        let people: Vec<_> = v
            .records::<Scope>()
            .await
            .unwrap()
            .into_iter()
            .filter(|s| matches!(s.value.kind, ScopeKind::People(_)))
            .collect();
        assert!(people.is_empty());
    }

    // Non-person actors cannot own threads.
    let connector = ctx_for(w.tenant, Actor::Connector { name: "x".into() });
    assert!(matches!(
        w.engine.create_thread(&connector, None, ts(1)).await,
        Err(ChatError::NotAPerson)
    ));
    assert!(matches!(
        w.engine.create_thread(&w.sys(), None, ts(1)).await,
        Err(ChatError::NotAPerson)
    ));
    // A second thread with the same members gets a scope of its own.
    let t2 = w.thread(mia).await;
    w.engine
        .share(&w.ctx(mia), t2.id, stranger, ThreadRole::Viewer, ts(3))
        .await
        .unwrap();
    assert!(
        w.engine
            .list_threads(&w.ctx(stranger))
            .await
            .unwrap()
            .iter()
            .all(|(th, _)| th.id == t2.id)
    );
}

#[tokio::test]
async fn share_viewer_reads_cannot_ask_invite_participant_can_ask() {
    let w = W::new().await;
    let owner = w.person("Olive", &[ROLE_MEMBER]).await;
    let viewer = w.person("Vic", &[ROLE_MEMBER]).await;
    let guest = w.person("Gus", &[ROLE_MEMBER]).await;
    let t = w.thread(owner).await;
    w.ask(owner, t.id, "first question here").await;

    w.engine
        .share(&w.ctx(owner), t.id, viewer, ThreadRole::Viewer, ts(2))
        .await
        .unwrap();
    let tv = w.engine.thread(&w.ctx(viewer), t.id).await.unwrap();
    assert_eq!(tv.role, ThreadRole::Viewer);
    assert!(matches!(tv.turns[0], TurnView::Visible(_)));
    assert_eq!(
        w.engine.list_threads(&w.ctx(viewer)).await.unwrap()[0].1,
        ThreadRole::Viewer
    );
    let turn = match &tv.turns[0] {
        TurnView::Visible(t) => t.id,
        TurnView::Hidden { .. } => panic!("hidden"),
    };
    assert!(matches!(
        w.ask_at(viewer, t.id, "can I?", 3).await,
        Err(ChatError::ReadOnly)
    ));
    assert!(matches!(
        w.engine
            .rate(&w.ctx(viewer), turn, ko_chat::Rating::Helpful, None, ts(3))
            .await,
        Err(ChatError::ReadOnly)
    ));
    assert!(matches!(
        w.engine
            .correct(&w.ctx(viewer), turn, ClaimId::new(), "x", false, ts(3))
            .await,
        Err(ChatError::ReadOnly)
    ));
    // Nothing was stored for the refused ask.
    assert_eq!(
        w.engine
            .thread(&w.ctx(owner), t.id)
            .await
            .unwrap()
            .turns
            .len(),
        1
    );

    // A participant asks; the turn is attributed to them and the owner sees it.
    w.engine
        .share(&w.ctx(owner), t.id, guest, ThreadRole::Participant, ts(4))
        .await
        .unwrap();
    let asked = w
        .ask_at(guest, t.id, "guest question here", 5)
        .await
        .unwrap()
        .0;
    assert_eq!(asked.turn.asker, guest);
    assert_eq!(asked.turn.index, 1);
    let ov = w.engine.thread(&w.ctx(owner), t.id).await.unwrap();
    assert_eq!(ov.turns.len(), 2);
    assert!(matches!(&ov.turns[1], TurnView::Visible(t) if t.asker == guest));

    // The same person is moved, not duplicated; the owner is fixed; unknown people refused.
    w.engine
        .share(&w.ctx(owner), t.id, viewer, ThreadRole::Participant, ts(6))
        .await
        .unwrap();
    let th = w.engine.thread(&w.ctx(owner), t.id).await.unwrap().thread;
    assert!(th.participants.contains(&viewer) && !th.viewers.contains(&viewer));
    assert!(matches!(
        w.engine
            .share(&w.ctx(owner), t.id, owner, ThreadRole::Viewer, ts(7))
            .await,
        Err(ChatError::OwnerImmutable)
    ));
    assert!(matches!(
        w.engine.unshare(&w.ctx(owner), t.id, owner, ts(7)).await,
        Err(ChatError::OwnerImmutable)
    ));
    let nobody = PersonId::new();
    assert!(matches!(
        w.engine
            .share(&w.ctx(owner), t.id, nobody, ThreadRole::Viewer, ts(7))
            .await,
        Err(ChatError::UnknownPerson(p)) if p == nobody
    ));

    // Unsharing removes access at once.
    w.engine
        .unshare(&w.ctx(owner), t.id, guest, ts(8))
        .await
        .unwrap();
    assert!(matches!(
        w.engine.thread(&w.ctx(guest), t.id).await,
        Err(ChatError::UnknownThread(_))
    ));
}

#[tokio::test]
async fn only_owner_shares_renames_deletes() {
    let w = W::new().await;
    let owner = w.person("Olive", &[ROLE_MEMBER]).await;
    let part = w.person("Pat", &[ROLE_MEMBER]).await;
    let view = w.person("Vic", &[ROLE_MEMBER]).await;
    let other = w.person("Otto", &[ROLE_MEMBER]).await;
    let t = w.thread(owner).await;
    let o = w.ctx(owner);
    w.engine
        .share(&o, t.id, part, ThreadRole::Participant, ts(2))
        .await
        .unwrap();
    w.engine
        .share(&o, t.id, view, ThreadRole::Viewer, ts(2))
        .await
        .unwrap();

    for who in [part, view] {
        let c = w.ctx(who);
        assert!(matches!(
            w.engine
                .share(&c, t.id, other, ThreadRole::Viewer, ts(3))
                .await,
            Err(ChatError::NotOwner)
        ));
        assert!(matches!(
            w.engine.unshare(&c, t.id, view, ts(3)).await,
            Err(ChatError::NotOwner)
        ));
        assert!(matches!(
            w.engine.rename(&c, t.id, "mine now", ts(3)).await,
            Err(ChatError::NotOwner)
        ));
        assert!(matches!(
            w.engine.delete_thread(&c, t.id, ts(3)).await,
            Err(ChatError::NotOwner)
        ));
    }
    // A stranger cannot even tell it exists.
    let c = w.ctx(other);
    assert!(matches!(
        w.engine.delete_thread(&c, t.id, ts(3)).await,
        Err(ChatError::UnknownThread(_))
    ));
    assert!(matches!(
        w.engine.rename(&c, t.id, "x", ts(3)).await,
        Err(ChatError::UnknownThread(_))
    ));

    w.engine
        .rename(&o, t.id, "Acme renewals", ts(4))
        .await
        .unwrap();
    assert_eq!(
        w.engine
            .thread(&w.ctx(part), t.id)
            .await
            .unwrap()
            .thread
            .title,
        "Acme renewals"
    );
    assert_eq!(
        w.engine
            .thread(&o, t.id)
            .await
            .unwrap()
            .thread
            .participants
            .len(),
        1
    );
    w.engine.delete_thread(&o, t.id, ts(5)).await.unwrap();
    for who in [owner, part, view] {
        assert!(matches!(
            w.engine.thread(&w.ctx(who), t.id).await,
            Err(ChatError::UnknownThread(_))
        ));
    }
}
