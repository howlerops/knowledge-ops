#![allow(clippy::unwrap_used)]
//! Spec 0231: side chats on a turn, and bringing them back. A side chat has its parent's
//! audience, always; it reads the parent up to its anchor as the asker may read it; bringing it
//! back posts a summary of what the caller may read, labelled with everything it summarises.

mod common;

use std::collections::BTreeSet;

use common::*;
use ko_answer::{Intent, Outcome};
use ko_chat::{
    ChatConfig, ChatError, ForkMode, FromSide, OriginKind, Rating, Thread, ThreadId, ThreadRole,
    ThreadView, Turn, TurnId, TurnView,
};
use ko_graph::{ROLE_LEAD, ROLE_MEMBER};
use ko_kernel::*;
use ko_models::Purpose;
use ko_store::{Commit, Ref};
use serde_json::{Value, json};

// ---------------------------------------------------------------- helpers

fn visible(tv: &ThreadView) -> Vec<Turn> {
    tv.turns
        .iter()
        .filter_map(|t| match t {
            TurnView::Visible(t) => Some(t.clone()),
            TurnView::Hidden { .. } => None,
        })
        .collect()
}

async fn view_of(w: &W, who: PersonId, t: ThreadId) -> ThreadView {
    w.engine.thread(&w.ctx(who), t).await.unwrap()
}

async fn head(w: &W) -> Commit {
    let store = w.graph.system_store(&w.sys()).unwrap();
    store
        .log(&w.sys(), &Ref::main(), 1)
        .await
        .unwrap()
        .remove(0)
}

async fn sys_record<T: KernelType>(w: &W, id: NodeId) -> Option<Record<T>> {
    let v = w.graph.view(&w.sys(), &Ref::main()).await.unwrap();
    v.record::<T>(id).await.unwrap().map(|r| r.into_inner())
}

async fn side(w: &W, who: PersonId, parent: ThreadId, at: TurnId, n: i64) -> Thread {
    w.engine
        .open_side(&w.ctx(who), parent, at, ts(n))
        .await
        .unwrap()
}

async fn bring(w: &W, who: PersonId, side: ThreadId, n: i64) -> Turn {
    w.engine.bring_back(&w.ctx(who), side, ts(n)).await.unwrap()
}

fn confidential() -> Label {
    Label::new("confidential").unwrap()
}

/// A renewal claim anyone reads and a confidential discount claim; Lee (lead) is cleared for
/// confidential, Mia (member) is not. Questions with DISCOUNTQ cite the discount, others the
/// renewal.
async fn world_with(config: ChatConfig) -> (W, PersonId, PersonId) {
    let w = W::with_config(config).await;
    let acme = w.entity("Customer", "Acme").await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    w.claim(
        acme,
        "discount",
        "40",
        "Acme gets SECRETDISCOUNT of forty percent",
        &["confidential"],
        &[],
    )
    .await;
    let lee = w.person("Lee", &[ROLE_LEAD]).await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    {
        let mut s = w.script();
        s.router = Box::new(|m| {
            let terms: &[&str] = if m.contains("DISCOUNTQ") {
                &["SECRETDISCOUNT"]
            } else {
                &["renews"]
            };
            router_reply(m, "question", Value::Null, terms)
        });
        s.answer =
            json!({"answerable": true, "answer": "Answer [1].", "used": [1], "confidence": 0.9});
    }
    (w, lee, mia)
}

async fn world() -> (W, PersonId, PersonId) {
    world_with(ChatConfig::default()).await
}

/// Asks so that the answer cites the statement holding `cite`.
async fn ask_citing(w: &W, who: PersonId, t: ThreadId, message: &str, cite: &str) -> Turn {
    w.script().cite = cite.into();
    w.ask(who, t, message).await.turn
}

async fn open(w: &W, who: PersonId, t: ThreadId, message: &str) -> Turn {
    ask_citing(w, who, t, message, "renews").await
}

async fn secret(w: &W, who: PersonId, t: ThreadId, message: &str) -> Turn {
    ask_citing(w, who, t, message, "SECRETDISCOUNT").await
}

async fn share(w: &W, owner: PersonId, t: ThreadId, with: PersonId, role: ThreadRole, n: i64) {
    w.engine
        .share(&w.ctx(owner), t, with, role, ts(n))
        .await
        .unwrap();
}

// ---------------------------------------------------------------- context

#[tokio::test]
async fn side_uses_parent_turns_up_to_anchor_as_context() {
    let (w, lee, mia) = world().await;
    let t = w.thread(lee).await;
    open(&w, lee, t.id, "HISTONE when does Acme renew? OPENQ").await;
    secret(&w, lee, t.id, "What discount does Acme get? DISCOUNTQ").await;
    share(&w, lee, t.id, mia, ThreadRole::Participant, 5).await;
    let anchor = open(&w, mia, t.id, "HISTTWO and when again? OPENQ").await;
    open(&w, mia, t.id, "HISTAFTER past the anchor OPENQ").await;

    let s = side(&w, mia, t.id, anchor.id, 20).await;
    let origin = s.origin.clone().unwrap();
    assert_eq!(origin.kind, OriginKind::Side);
    assert_eq!(
        (origin.parent, origin.turn, origin.at_index),
        (t.id, anchor.id, 2)
    );
    assert_eq!(origin.audience, None);
    assert_eq!(s.owner, mia);
    assert!(s.participants.is_empty() && s.viewers.is_empty());
    assert_eq!(s.title, "");

    // Mia's question in the side chat reads the parent up to the anchor, as she may read it.
    let mark = w.request_count();
    let hers = open(&w, mia, s.id, "SIDEONE so what then? OPENQ").await;
    let sent = w.sent_for_asking_since(mark);
    assert!(
        sent.contains("HISTONE") && sent.contains("HISTTWO"),
        "{sent}"
    );
    for needle in ["HISTAFTER", "SECRETDISCOUNT", "DISCOUNTQ"] {
        assert!(!sent.contains(needle), "{needle} reached a model: {sent}");
    }
    assert_eq!((hers.thread, hers.index), (s.id, 0));
    assert_eq!(hers.from_side, None);
    let rec = sys_record::<Turn>(&w, hers.id.into()).await.unwrap();
    assert!(!rec.labels.contains(&confidential()));
    // The side chat lives in the parent's scope: its turns carry it.
    let parent = sys_record::<Thread>(&w, t.id.into()).await.unwrap();
    assert!(parent.scopes.iter().all(|sc| rec.scopes.contains(sc)));

    // Lee, cleared, reads the restricted parent turn as context: his side turn carries its
    // labels (every parent turn used is a source), so Mia cannot read it.
    let mark = w.request_count();
    let his = open(&w, lee, s.id, "SIDELEE and the rest? OPENQ").await;
    assert!(w.sent_for_asking_since(mark).contains("DISCOUNTQ"));
    let rec = sys_record::<Turn>(&w, his.id.into()).await.unwrap();
    assert!(rec.labels.contains(&confidential()));
    let mv = view_of(&w, mia, s.id).await;
    assert_eq!(visible(&mv).len(), 1);
    assert!(matches!(mv.turns[1], TurnView::Hidden { index: 1, .. }));
    // The parent is unchanged: the side chat's turns are its own.
    assert_eq!(view_of(&w, lee, t.id).await.turns.len(), 4);
}

#[tokio::test]
async fn side_keeps_its_anchor_when_the_window_is_full() {
    let (w, _, mia) = world_with(ChatConfig {
        history_turns: 2,
        ..ChatConfig::default()
    })
    .await;
    let t = w.thread(mia).await;
    open(&w, mia, t.id, "HISTONE first OPENQ").await;
    let anchor = open(&w, mia, t.id, "HISTTWO anchor OPENQ").await;
    let s = side(&w, mia, t.id, anchor.id, 20).await;
    open(&w, mia, s.id, "SIDEONE first in side OPENQ").await;
    open(&w, mia, s.id, "SIDETWO second in side OPENQ").await;

    let mark = w.request_count();
    open(&w, mia, s.id, "SIDETHREE third in side OPENQ").await;
    let sent = w.sent_for_asking_since(mark);
    // The newest two of (HISTONE, HISTTWO, SIDEONE, SIDETWO), keeping the anchor.
    assert!(
        sent.contains("HISTTWO") && sent.contains("SIDETWO"),
        "{sent}"
    );
    assert!(
        !sent.contains("HISTONE") && !sent.contains("SIDEONE"),
        "{sent}"
    );
}

// ---------------------------------------------------------------- audience and roles

#[tokio::test]
async fn side_follows_parent_sharing() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    let anchor = open(&w, olive, t.id, "When does Acme renew? OPENQ").await;
    let s = side(&w, olive, t.id, anchor.id, 20).await;
    let st = open(&w, olive, s.id, "SIDEQ and then? OPENQ").await;

    // Outside the parent, the side chat does not exist.
    assert!(matches!(
        w.engine.thread(&w.ctx(pat), s.id).await,
        Err(ChatError::UnknownThread(id)) if id == s.id
    ));
    assert!(!w.sees(pat, s.id.into()).await);
    assert!(!w.sees(pat, st.id.into()).await);
    assert!(matches!(
        w.engine.sides_of(&w.ctx(pat), t.id).await,
        Err(ChatError::UnknownThread(_))
    ));

    // Sharing the parent shares the side chat, in that one commit.
    share(&w, olive, t.id, pat, ThreadRole::Participant, 21).await;
    let commit = head(&w).await;
    assert!(!commit.changed_nodes.contains(&NodeId::from(s.id)));
    let pv = view_of(&w, pat, s.id).await;
    assert_eq!(pv.role, ThreadRole::Participant);
    assert_eq!(visible(&pv).len(), 1);
    let theirs = open(&w, pat, s.id, "SIDEPAT and Pat asks? OPENQ").await;
    assert_eq!(theirs.index, 1);
    assert_eq!(view_of(&w, olive, s.id).await.role, ThreadRole::Owner);
    let side_rec = sys_record::<Thread>(&w, s.id.into()).await.unwrap();
    let parent_rec = sys_record::<Thread>(&w, t.id.into()).await.unwrap();
    assert_eq!(side_rec.scopes, parent_rec.scopes);
    // The side chat itself has no members of its own.
    assert!(side_rec.value.participants.is_empty() && side_rec.value.viewers.is_empty());

    // Unsharing hides it again.
    w.engine
        .unshare(&w.ctx(olive), t.id, pat, ts(22))
        .await
        .unwrap();
    assert!(matches!(
        w.engine.thread(&w.ctx(pat), s.id).await,
        Err(ChatError::UnknownThread(_))
    ));
    assert!(!w.sees(pat, theirs.id.into()).await);
    assert!(matches!(
        w.ask_at(pat, s.id, "again? OPENQ", 23).await,
        Err(ChatError::UnknownThread(_))
    ));
}

#[tokio::test]
async fn side_cannot_be_shared_alone() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    let sam = w.person("Sam", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    let anchor = open(&w, olive, t.id, "When does Acme renew? OPENQ").await;
    let s = side(&w, olive, t.id, anchor.id, 20).await;
    let before = head(&w).await;

    for role in [ThreadRole::Participant, ThreadRole::Viewer] {
        assert!(matches!(
            w.engine.share(&w.ctx(olive), s.id, pat, role, ts(21)).await,
            Err(ChatError::SideFollowsParent)
        ));
    }
    assert!(matches!(
        w.engine.unshare(&w.ctx(olive), s.id, pat, ts(21)).await,
        Err(ChatError::SideFollowsParent)
    ));
    // Someone outside the parent cannot tell it exists.
    assert!(matches!(
        w.engine
            .share(&w.ctx(sam), s.id, pat, ThreadRole::Viewer, ts(21))
            .await,
        Err(ChatError::UnknownThread(_))
    ));
    assert_eq!(head(&w).await.id, before.id, "nothing was written");
    assert!(matches!(
        w.engine.thread(&w.ctx(pat), s.id).await,
        Err(ChatError::UnknownThread(_))
    ));
}

#[tokio::test]
async fn viewer_reads_but_cannot_ask_in_side() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let vic = w.person("Vic", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    share(&w, olive, t.id, vic, ThreadRole::Viewer, 2).await;
    share(&w, olive, t.id, pat, ThreadRole::Participant, 3).await;
    let anchor = open(&w, olive, t.id, "When does Acme renew? OPENQ").await;
    let s = side(&w, pat, t.id, anchor.id, 20).await;
    open(&w, pat, s.id, "SIDEQ Pat asks first OPENQ").await;

    // The viewer reads the side chat.
    let vv = view_of(&w, vic, s.id).await;
    assert_eq!(vv.role, ThreadRole::Viewer);
    assert_eq!(visible(&vv).len(), 1);
    assert_eq!(w.engine.sides_of(&w.ctx(vic), t.id).await.unwrap().len(), 1);
    // And acts in it in no way.
    assert!(matches!(
        w.ask_at(vic, s.id, "may I? OPENQ", 21).await,
        Err(ChatError::ReadOnly)
    ));
    assert!(matches!(
        w.engine
            .open_side(&w.ctx(vic), t.id, anchor.id, ts(21))
            .await,
        Err(ChatError::ReadOnly)
    ));
    assert!(matches!(
        w.engine.bring_back(&w.ctx(vic), s.id, ts(21)).await,
        Err(ChatError::ReadOnly)
    ));
    assert!(matches!(
        w.engine.rename(&w.ctx(vic), s.id, "mine", ts(21)).await,
        Err(ChatError::NotOwner)
    ));
    assert!(matches!(
        w.engine.delete_thread(&w.ctx(vic), s.id, ts(21)).await,
        Err(ChatError::NotOwner)
    ));

    // Roles come from the parent; the side chat's creator owns it for rename and delete.
    assert_eq!(view_of(&w, pat, s.id).await.role, ThreadRole::Owner);
    assert_eq!(view_of(&w, olive, s.id).await.role, ThreadRole::Owner);
    w.engine
        .rename(&w.ctx(pat), s.id, "Pat's tangent", ts(22))
        .await
        .unwrap();
    assert_eq!(view_of(&w, vic, s.id).await.thread.title, "Pat's tangent");
    // The parent's owner asks there too.
    open(&w, olive, s.id, "SIDEOLIVE the owner asks OPENQ").await;
}

#[tokio::test]
async fn list_threads_leaves_sides_out() {
    let (w, lee, mia) = world().await;
    let t = w.thread(lee).await;
    share(&w, lee, t.id, mia, ThreadRole::Participant, 2).await;
    let first = open(&w, lee, t.id, "When does Acme renew? OPENQ").await;
    let second = open(&w, mia, t.id, "and again? OPENQ").await;
    let a = side(&w, mia, t.id, first.id, 20).await;
    let b = side(&w, lee, t.id, second.id, 21).await;
    w.ask_at(mia, a.id, "SIDEA Mia asks OPENQ", 30)
        .await
        .unwrap();
    w.script().cite = "SECRETDISCOUNT".into();
    w.ask_at(lee, a.id, "What discount? DISCOUNTQ", 31)
        .await
        .unwrap();
    w.script().cite = "renews".into();
    w.ask_at(lee, b.id, "SIDEB Lee asks OPENQ", 25)
        .await
        .unwrap();

    for who in [lee, mia] {
        let listed = w.engine.list_threads(&w.ctx(who)).await.unwrap();
        let ids: Vec<ThreadId> = listed.iter().map(|(t, _)| t.id).collect();
        assert_eq!(ids, vec![t.id], "only the parent is listed");
    }

    // Newest activity first, each with its anchor and the turns the caller can read.
    let mine = w.engine.sides_of(&w.ctx(mia), t.id).await.unwrap();
    let rows: Vec<(ThreadId, TurnId, usize)> = mine
        .iter()
        .map(|s| (s.thread.id, s.anchor, s.turns))
        .collect();
    assert_eq!(rows, vec![(a.id, first.id, 1), (b.id, second.id, 1)]);
    let his = w.engine.sides_of(&w.ctx(lee), t.id).await.unwrap();
    let rows: Vec<(ThreadId, usize)> = his.iter().map(|s| (s.thread.id, s.turns)).collect();
    assert_eq!(rows, vec![(a.id, 2), (b.id, 1)]);
    // A side chat has no sides; forks_of lists none of them.
    assert!(
        w.engine
            .sides_of(&w.ctx(mia), a.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        w.engine
            .forks_of(&w.ctx(mia), t.id)
            .await
            .unwrap()
            .is_empty()
    );
}

// ---------------------------------------------------------------- bring back

#[tokio::test]
async fn bring_back_posts_a_labelled_summary_turn() {
    let (w, lee, mia) = world().await;
    let t = w.thread(lee).await;
    share(&w, lee, t.id, mia, ThreadRole::Participant, 2).await;
    let anchor = open(&w, lee, t.id, "When does Acme renew? OPENQ").await;
    open(&w, mia, t.id, "and again? OPENQ").await;
    let s = side(&w, mia, t.id, anchor.id, 20).await;
    let hers = open(&w, mia, s.id, "SIDEQ Mia asks OPENQ").await;
    let his = secret(&w, lee, s.id, "What discount does Acme get? DISCOUNTQ").await;
    w.script().summary = Some("BROUGHTBACK what was worked out".into());

    let turn = bring(&w, lee, s.id, 40).await;
    assert_eq!((turn.thread, turn.index, turn.asker), (t.id, 2, lee));
    assert_eq!(
        (turn.message.as_str(), turn.standalone_question.as_str()),
        ("", "")
    );
    assert_eq!(turn.intent, Intent::Other);
    assert_eq!(turn.noted, None);
    assert!(turn.steps.is_empty());
    assert_eq!(
        turn.outcome,
        Outcome::Noted {
            text: "BROUGHTBACK what was worked out".into()
        }
    );
    let got: BTreeSet<NodeId> = turn.focus.iter().copied().collect();
    let want: BTreeSet<NodeId> = hers.focus.iter().chain(&his.focus).copied().collect();
    assert_eq!(got, want);
    assert!(turn.focus.len() <= 12);
    let from = turn.from_side.clone().unwrap();
    assert_eq!(from.thread, s.id);
    assert_eq!(from.askers, BTreeSet::from([lee, mia]));
    assert_eq!(from.drew_on.len(), 2);
    assert!(from.drew_on.iter().all(|a| a.text.is_empty()));

    // Stored in the parent, labelled with everything it summarises, in the parent's scope.
    let rec = sys_record::<Turn>(&w, turn.id.into()).await.unwrap();
    assert_eq!(rec.value, turn);
    assert!(rec.labels.contains(&confidential()));
    let parent = sys_record::<Thread>(&w, t.id.into()).await.unwrap();
    assert!(parent.scopes.iter().all(|sc| rec.scopes.contains(sc)));
    assert_eq!(parent.value.updated_at, ts(40));
    let commit = head(&w).await;
    assert_eq!(commit.meta.message, "bring back side chat");
    assert_eq!(commit.meta.actor, Actor::Person(lee));
    assert!(commit.changed_nodes.contains(&NodeId::from(turn.id)));

    // Lee reads it in the parent; Mia, who cannot read what it summarises, does not.
    let lv = view_of(&w, lee, t.id).await;
    assert_eq!(visible(&lv).last().unwrap().id, turn.id);
    let mv = view_of(&w, mia, t.id).await;
    assert!(matches!(mv.turns[2], TurnView::Hidden { index: 2, .. }));

    // Mia's bring-back summarises only her turn, and she reads it.
    let mine = bring(&w, mia, s.id, 41).await;
    assert_eq!(mine.index, 3);
    assert_eq!(
        mine.from_side.as_ref().unwrap().askers,
        BTreeSet::from([mia])
    );
    let rec = sys_record::<Turn>(&w, mine.id.into()).await.unwrap();
    assert!(!rec.labels.contains(&confidential()));
    assert!(w.sees(mia, mine.id.into()).await);

    // A stored turn without the field still reads.
    let mut v = serde_json::to_value(&hers).unwrap();
    v.as_object_mut().unwrap().remove("from_side");
    let old: Turn = serde_json::from_value(v).unwrap();
    assert_eq!(old.from_side, None);
    let f: FromSide = serde_json::from_value(json!({ "thread": s.id, "askers": [mia] })).unwrap();
    assert!(f.drew_on.is_empty());
}

#[tokio::test]
async fn bring_back_request_holds_only_readable_turns() {
    let (w, lee, mia) = world().await;
    let t = w.thread(lee).await;
    share(&w, lee, t.id, mia, ThreadRole::Participant, 2).await;
    let anchor = open(&w, lee, t.id, "When does Acme renew? OPENQ").await;
    let s = side(&w, mia, t.id, anchor.id, 20).await;
    open(&w, mia, s.id, "SIDEQ Mia asks OPENQ").await;
    secret(&w, lee, s.id, "What discount does Acme get? DISCOUNTQ").await;

    let mark = w.request_count();
    bring(&w, mia, s.id, 40).await;
    assert_eq!(w.requests_since(mark, Purpose::Summary).len(), 1);
    let sent = w.sent_since(mark);
    for needle in ["SECRETDISCOUNT", "DISCOUNTQ", "What discount does Acme get"] {
        assert!(!sent.contains(needle), "{needle} reached a model: {sent}");
    }
    assert!(sent.contains("SIDEQ Mia asks OPENQ"));

    // A side chat with nothing she can read: nothing is asked, nothing is written.
    let other = side(&w, lee, t.id, anchor.id, 41).await;
    secret(&w, lee, other.id, "What discount again? DISCOUNTQ").await;
    let before = head(&w).await;
    let mark = w.request_count();
    assert!(matches!(
        w.engine.bring_back(&w.ctx(mia), other.id, ts(42)).await,
        Err(ChatError::NothingToBring)
    ));
    assert_eq!(w.request_count(), mark);
    assert_eq!(head(&w).await.id, before.id);
    // An empty side chat has nothing to bring either; a thread that is not a side is refused.
    let empty = side(&w, mia, t.id, anchor.id, 43).await;
    assert!(matches!(
        w.engine.bring_back(&w.ctx(mia), empty.id, ts(44)).await,
        Err(ChatError::NothingToBring)
    ));
    assert!(matches!(
        w.engine.bring_back(&w.ctx(mia), t.id, ts(44)).await,
        Err(ChatError::NotASide)
    ));
    let sam = w.person("Sam", &[ROLE_MEMBER]).await;
    assert!(matches!(
        w.engine.bring_back(&w.ctx(sam), s.id, ts(44)).await,
        Err(ChatError::UnknownThread(_))
    ));
}

// ---------------------------------------------------------------- deleting

#[tokio::test]
async fn deleting_parent_deletes_sides_once() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    share(&w, olive, t.id, pat, ThreadRole::Participant, 2).await;
    let anchor = open(&w, olive, t.id, "When does Acme renew? OPENQ").await;
    let a = side(&w, olive, t.id, anchor.id, 20).await;
    let b = side(&w, pat, t.id, anchor.id, 21).await;
    let ta = open(&w, olive, a.id, "SIDEA Olive asks OPENQ").await;
    let tb = open(&w, pat, b.id, "SIDEB Pat asks OPENQ").await;
    w.engine
        .rate(&w.ctx(pat), tb.id, Rating::Helpful, Some("good"), ts(22))
        .await
        .unwrap();
    // A stated fact in a side chat offers a capture.
    w.script().router =
        Box::new(|m| router_reply(m, "statement", json!("Acme renews in March"), &["renews"]));
    let stated = w
        .ask_at(pat, b.id, "Acme renews in March now", 23)
        .await
        .unwrap()
        .0;
    let proposal = stated.capture.unwrap();
    let feedback: Vec<NodeId> = w.nodes("Feedback").await.iter().map(|n| n.id).collect();
    assert_eq!(feedback.len(), 1);
    let parent = sys_record::<Thread>(&w, t.id.into()).await.unwrap();
    let scope = *parent.scopes.iter().next().unwrap();

    w.engine
        .delete_thread(&w.ctx(olive), t.id, ts(30))
        .await
        .unwrap();
    let commit = head(&w).await;
    assert_eq!(commit.meta.message, "delete chat thread");
    for id in [
        NodeId::from(t.id),
        a.id.into(),
        b.id.into(),
        anchor.id.into(),
        ta.id.into(),
        tb.id.into(),
        stated.turn.id.into(),
        proposal.id.into(),
        feedback[0],
        scope.into(),
    ] {
        assert!(commit.changed_nodes.contains(&id), "{id} not deleted");
        let v = w.graph.view(&w.sys(), &Ref::main()).await.unwrap();
        assert!(v.node(id).await.unwrap().is_none(), "{id} still there");
    }
    let once = commit
        .changed_nodes
        .iter()
        .filter(|n| **n == NodeId::from(scope))
        .count();
    assert_eq!(once, 1, "the shared scope is deleted once");
    for who in [olive, pat] {
        assert!(matches!(
            w.engine.thread(&w.ctx(who), a.id).await,
            Err(ChatError::UnknownThread(_))
        ));
    }
}

#[tokio::test]
async fn deleting_side_keeps_parent_scope() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    share(&w, olive, t.id, pat, ThreadRole::Participant, 2).await;
    let anchor = open(&w, olive, t.id, "When does Acme renew? OPENQ").await;
    let a = side(&w, pat, t.id, anchor.id, 20).await;
    let b = side(&w, pat, t.id, anchor.id, 21).await;
    let c = side(&w, olive, t.id, anchor.id, 22).await;
    let ta = open(&w, pat, a.id, "SIDEA Pat asks OPENQ").await;
    let brought = bring(&w, pat, a.id, 23).await;
    let parent = sys_record::<Thread>(&w, t.id.into()).await.unwrap();

    // A participant may not delete another person's side chat.
    assert!(matches!(
        w.engine.delete_thread(&w.ctx(pat), c.id, ts(24)).await,
        Err(ChatError::NotOwner)
    ));
    // The parent's owner deletes Pat's; Pat deletes their own.
    w.engine
        .delete_thread(&w.ctx(olive), a.id, ts(25))
        .await
        .unwrap();
    w.engine
        .delete_thread(&w.ctx(pat), b.id, ts(26))
        .await
        .unwrap();
    assert!(sys_record::<Thread>(&w, a.id.into()).await.is_none());
    assert!(sys_record::<Turn>(&w, ta.id.into()).await.is_none());
    assert!(sys_record::<Thread>(&w, b.id.into()).await.is_none());
    for sc in &parent.scopes {
        assert!(sys_record::<Scope>(&w, (*sc).into()).await.is_some());
    }
    // The parent, its bring-back turn and the other side chat are whole.
    for who in [olive, pat] {
        let pv = view_of(&w, who, t.id).await;
        assert_eq!(visible(&pv).len(), 2);
        assert_eq!(visible(&pv)[1].id, brought.id);
        assert_eq!(view_of(&w, who, c.id).await.thread.id, c.id);
    }
    let sides = w.engine.sides_of(&w.ctx(pat), t.id).await.unwrap();
    assert_eq!(sides.len(), 1);
    open(&w, pat, t.id, "and the parent still answers? OPENQ").await;
}

// ---------------------------------------------------------------- erasure, forks, refusals

#[tokio::test]
async fn erasure_blanks_bring_back_turns_covering_the_person() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    share(&w, olive, t.id, pat, ThreadRole::Participant, 2).await;
    let anchor = open(&w, olive, t.id, "When does Acme renew? OPENQ").await;
    let a = side(&w, olive, t.id, anchor.id, 20).await;
    open(&w, pat, a.id, "SIDEA Pat asks OPENQ").await;
    w.script().summary = Some("BROUGHTBACK with Pat's words".into());
    let covering = bring(&w, olive, a.id, 21).await;
    let b = side(&w, olive, t.id, anchor.id, 22).await;
    open(&w, olive, b.id, "SIDEB Olive alone OPENQ").await;
    let other = bring(&w, olive, b.id, 23).await;

    let out = w
        .engine
        .erase_person_text(&w.admin_ctx(), pat, ts(30))
        .await
        .unwrap();
    assert!(out.turns.contains(&NodeId::from(covering.id)));
    assert!(!out.turns.contains(&NodeId::from(other.id)));
    let blanked = sys_record::<Turn>(&w, covering.id.into()).await.unwrap();
    assert_eq!(
        blanked.value.outcome,
        Outcome::Noted {
            text: ko_graph::ERASED_STATEMENT.into()
        }
    );
    assert_eq!(blanked.value.asker, olive);
    let kept = sys_record::<Turn>(&w, other.id.into()).await.unwrap();
    assert_eq!(kept.value, other);
    // Idempotent.
    let again = w
        .engine
        .erase_person_text(&w.admin_ctx(), pat, ts(31))
        .await
        .unwrap();
    assert!(again.turns.is_empty());
}

#[tokio::test]
async fn fork_of_side_is_refused() {
    let (w, _, mia) = world().await;
    let t = w.thread(mia).await;
    let anchor = open(&w, mia, t.id, "When does Acme renew? OPENQ").await;
    let s = side(&w, mia, t.id, anchor.id, 20).await;
    let st = open(&w, mia, s.id, "SIDEQ in the side OPENQ").await;
    for mode in [ForkMode::Branch, ForkMode::Split] {
        assert!(matches!(
            w.engine.fork(&w.ctx(mia), s.id, st.id, mode, ts(21)).await,
            Err(ChatError::UnknownThread(id)) if id == s.id
        ));
    }
    // Forking the parent copies none of its side chats.
    let after = open(&w, mia, t.id, "and later? OPENQ").await;
    let forked = w
        .engine
        .fork(&w.ctx(mia), t.id, after.id, ForkMode::Branch, ts(22))
        .await
        .unwrap();
    assert_eq!(forked.carried, 2);
    let copies = visible(&view_of(&w, mia, forked.thread.id).await);
    assert!(copies.iter().all(|c| !c.message.contains("SIDEQ")));
    assert!(
        w.engine
            .sides_of(&w.ctx(mia), forked.thread.id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn side_of_side_is_refused() {
    let (w, lee, mia) = world().await;
    let t = w.thread(lee).await;
    share(&w, lee, t.id, mia, ThreadRole::Participant, 2).await;
    let anchor = open(&w, lee, t.id, "When does Acme renew? OPENQ").await;
    let hidden = secret(&w, lee, t.id, "What discount does Acme get? DISCOUNTQ").await;
    let s = side(&w, mia, t.id, anchor.id, 20).await;
    let st = open(&w, mia, s.id, "SIDEQ in the side OPENQ").await;
    let sam = w.person("Sam", &[ROLE_MEMBER]).await;
    let before = head(&w).await;

    assert!(matches!(
        w.engine.open_side(&w.ctx(mia), s.id, st.id, ts(21)).await,
        Err(ChatError::UnknownTurn(id)) if id == st.id
    ));
    // A turn she cannot read, or of another thread, or of nothing.
    assert!(matches!(
        w.engine.open_side(&w.ctx(mia), t.id, hidden.id, ts(21)).await,
        Err(ChatError::UnknownTurn(id)) if id == hidden.id
    ));
    assert!(matches!(
        w.engine.open_side(&w.ctx(mia), t.id, st.id, ts(21)).await,
        Err(ChatError::UnknownTurn(_))
    ));
    assert!(matches!(
        w.engine.open_side(&w.ctx(sam), t.id, anchor.id, ts(21)).await,
        Err(ChatError::UnknownThread(id)) if id == t.id
    ));
    assert!(matches!(
        w.engine
            .open_side(&w.ctx(mia), ThreadId::new(), anchor.id, ts(21))
            .await,
        Err(ChatError::UnknownThread(_))
    ));
    assert_eq!(head(&w).await.id, before.id, "nothing was written");
    // The cleared owner may open one on the restricted turn.
    let his = side(&w, lee, t.id, hidden.id, 22).await;
    assert_eq!(his.origin.unwrap().at_index, 1);
}
