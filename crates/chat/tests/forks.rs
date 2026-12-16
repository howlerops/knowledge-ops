#![allow(clippy::unwrap_used)]
//! Spec 0227: Branch from here and New chat from here. A fork is the forker's own thread; it
//! carries only what they can read now, keeps the labels of what it carries, and never shows the
//! parent conversation to anyone who was not in it.

mod common;

use std::collections::BTreeSet;

use common::*;
use ko_chat::{
    ChatError, ForkMode, Forked, Origin, OriginKind, Thread, ThreadId, ThreadRole, ThreadView,
    Turn, TurnId, TurnView,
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

async fn fork(w: &W, who: PersonId, t: ThreadId, at: TurnId, mode: ForkMode, n: i64) -> Forked {
    w.engine
        .fork(&w.ctx(who), t, at, mode, ts(n))
        .await
        .unwrap()
}

async fn head(w: &W) -> Commit {
    let store = w.graph.system_store(&w.sys()).unwrap();
    store
        .log(&w.sys(), &Ref::main(), 1)
        .await
        .unwrap()
        .remove(0)
}

/// A record as the system reads it.
async fn sys_record<T: KernelType>(w: &W, id: NodeId) -> Option<Record<T>> {
    let v = w.graph.view(&w.sys(), &Ref::main()).await.unwrap();
    v.record::<T>(id).await.unwrap().map(|r| r.into_inner())
}

fn carried_node_id(thread: ThreadId) -> NodeId {
    // The same derivation as the crate's `det_id("carried", thread)`.
    let ns = uuid::Uuid::from_u128(0x6b6f_6368_6174_0000_0000_0000_0000_0001);
    NodeId::from_uuid(uuid::Uuid::new_v5(
        &ns,
        format!("carried:{thread}").as_bytes(),
    ))
}

async fn carried_node(w: &W, thread: ThreadId) -> Option<Node> {
    let v = w.graph.view(&w.sys(), &Ref::main()).await.unwrap();
    v.node(carried_node_id(thread))
        .await
        .unwrap()
        .map(|n| n.into_inner())
}

/// What a file relabel does to a claim drawn from it, in one commit.
async fn relabel_claim(w: &W, claim: ClaimId, lbls: &[&str]) {
    let store = w.graph.system_store(&w.sys()).unwrap();
    let mut node = store
        .get_node(&w.sys(), &Ref::main(), claim.into())
        .await
        .unwrap()
        .unwrap();
    node.labels = labels(lbls);
    let mut tx = w.graph.tx(&w.sys(), &BranchName::main()).await.unwrap();
    tx.put_node(node).unwrap();
    tx.commit_at(Cause::Human, "relabel file", Vec::new(), ts(20))
        .await
        .unwrap();
}

/// A renewal claim anyone reads and a confidential discount claim; Lee (lead) is cleared for
/// confidential, Mia (member) is not. Questions with OPENQ cite the renewal, DISCOUNTQ the
/// discount.
async fn world() -> (W, PersonId, PersonId) {
    let w = W::new().await;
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

/// Asks so that the answer cites the statement holding `cite`.
async fn ask_citing(w: &W, who: PersonId, t: ThreadId, message: &str, cite: &str) -> Turn {
    w.script().cite = cite.into();
    w.ask(who, t, message).await.turn
}

// ---------------------------------------------------------------- branch

#[tokio::test]
async fn branch_copies_turns_up_to_the_chosen_one() {
    let (w, _, mia) = world().await;
    let t = w.thread(mia).await;
    let t0 = ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ one", "renews").await;
    let t1 = ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ two", "renews").await;
    ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ three", "renews").await;

    let forked = fork(&w, mia, t.id, t1.id, ForkMode::Branch, 20).await;
    assert_eq!((forked.carried, forked.left_out), (2, 0));
    let b = &forked.thread;
    assert_ne!(b.id, t.id);
    assert_eq!(b.owner, mia);
    assert!(b.participants.is_empty() && b.viewers.is_empty());
    assert_eq!(b.title, "");
    assert_eq!((b.created_at, b.updated_at), (ts(20), ts(20)));
    assert_eq!(
        b.origin,
        Some(Origin {
            kind: OriginKind::Branch,
            parent: t.id,
            turn: t1.id,
            at_index: 1,
            audience: None,
        })
    );

    // The new thread holds copies of the first two turns, in order, with new ids.
    let bv = view_of(&w, mia, b.id).await;
    assert_eq!(bv.role, ThreadRole::Owner);
    assert_eq!(bv.thread.origin, b.origin);
    let copies = visible(&bv);
    assert_eq!(copies.len(), 2);
    assert_eq!(bv.turns.len(), 2);
    for (i, (copy, src)) in copies.iter().zip([&t0, &t1]).enumerate() {
        assert_eq!(copy.index, i);
        assert_eq!(copy.thread, b.id);
        assert_ne!(copy.id, src.id);
        assert_eq!(
            Turn {
                id: src.id,
                thread: src.thread,
                index: src.index,
                ..copy.clone()
            },
            *src,
            "every other field is the source's"
        );
        let c = sys_record::<Turn>(&w, copy.id.into()).await.unwrap();
        let s = sys_record::<Turn>(&w, src.id.into()).await.unwrap();
        assert_eq!(c.labels, s.labels);
    }

    // One commit, attributed to the forker.
    let commit = head(&w).await;
    assert_eq!(commit.meta.message, "fork chat thread");
    assert_eq!(commit.meta.actor, Actor::Person(mia));
    assert_eq!(commit.meta.cause, Cause::Human);
    for id in [NodeId::from(b.id), copies[0].id.into(), copies[1].id.into()] {
        assert!(commit.changed_nodes.contains(&id));
    }
    // Ratings, captures and feedback are not copied; the parent keeps its three turns.
    assert_eq!(view_of(&w, mia, t.id).await.turns.len(), 3);
}

#[tokio::test]
async fn branch_leaves_the_parent_unchanged() {
    let (w, _, mia) = world().await;
    let t = w.thread(mia).await;
    ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ one", "renews").await;
    let t1 = ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ two", "renews").await;
    let before = view_of(&w, mia, t.id).await;
    let before_rec = sys_record::<Thread>(&w, t.id.into()).await.unwrap();
    let mut before_turns = Vec::new();
    for t in visible(&before) {
        before_turns.push(sys_record::<Turn>(&w, t.id.into()).await.unwrap());
    }

    fork(&w, mia, t.id, t1.id, ForkMode::Branch, 20).await;
    fork(&w, mia, t.id, t1.id, ForkMode::Split, 21).await;

    assert_eq!(view_of(&w, mia, t.id).await, before);
    assert_eq!(
        sys_record::<Thread>(&w, t.id.into()).await.unwrap(),
        before_rec
    );
    for rec in before_turns {
        assert_eq!(
            sys_record::<Turn>(&w, rec.value.id.into()).await.unwrap(),
            rec
        );
    }
}

#[tokio::test]
async fn viewer_can_branch_and_owns_the_branch() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let vic = w.person("Vic", &[ROLE_MEMBER]).await;
    let sam = w.person("Sam", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    ask_citing(&w, olive, t.id, "When does Acme renew? OPENQ one", "renews").await;
    let t1 = ask_citing(&w, olive, t.id, "When does Acme renew? OPENQ two", "renews").await;
    w.engine
        .share(&w.ctx(olive), t.id, vic, ThreadRole::Viewer, ts(15))
        .await
        .unwrap();

    // Someone outside the parent cannot fork it, or tell it exists.
    assert!(matches!(
        w.engine
            .fork(&w.ctx(sam), t.id, t1.id, ForkMode::Branch, ts(19))
            .await,
        Err(ChatError::UnknownThread(id)) if id == t.id
    ));

    let forked = fork(&w, vic, t.id, t1.id, ForkMode::Branch, 20).await;
    assert_eq!(forked.carried, 2);
    let b = forked.thread;
    assert_eq!(b.owner, vic);
    assert_eq!(view_of(&w, vic, b.id).await.role, ThreadRole::Owner);
    // The parent's owner is not in the viewer's branch.
    assert!(matches!(
        w.engine.thread(&w.ctx(olive), b.id).await,
        Err(ChatError::UnknownThread(_))
    ));
    assert!(
        w.engine
            .list_threads(&w.ctx(olive))
            .await
            .unwrap()
            .iter()
            .all(|(th, _)| th.id != b.id)
    );
    // The viewer may ask in their own branch.
    let mine = ask_citing(&w, vic, b.id, "When does Acme renew? OPENQ mine", "renews").await;
    assert_eq!(mine.index, 2);
    // The parent had other members: an audience scope was made for it.
    assert!(b.origin.unwrap().audience.is_some());
}

#[tokio::test]
async fn branch_skips_turns_the_forker_cannot_read() {
    let (w, lee, mia) = world().await;
    let t = w.thread(lee).await;
    let open = ask_citing(&w, lee, t.id, "When does it renew? OPENQ", "renews").await;
    let secret = ask_citing(
        &w,
        lee,
        t.id,
        "What discount does Acme get? DISCOUNTQ",
        "SECRETDISCOUNT",
    )
    .await;
    w.engine
        .share(&w.ctx(lee), t.id, mia, ThreadRole::Participant, ts(15))
        .await
        .unwrap();
    let hers = ask_citing(&w, mia, t.id, "and again, when? OPENQ", "renews").await;

    // A turn she cannot read is not one she can fork from.
    assert!(matches!(
        w.engine
            .fork(&w.ctx(mia), t.id, secret.id, ForkMode::Branch, ts(19))
            .await,
        Err(ChatError::UnknownTurn(id)) if id == secret.id
    ));

    let forked = fork(&w, mia, t.id, hers.id, ForkMode::Branch, 20).await;
    assert_eq!((forked.carried, forked.left_out), (2, 1));
    let copies = visible(&view_of(&w, mia, forked.thread.id).await);
    let messages: Vec<&str> = copies.iter().map(|c| c.message.as_str()).collect();
    assert_eq!(messages, vec![open.message.as_str(), hers.message.as_str()]);
    assert_eq!(
        copies.iter().map(|c| c.index).collect::<Vec<_>>(),
        vec![0, 1]
    );
    let confidential = Label::new("confidential").unwrap();
    for c in &copies {
        let rec = sys_record::<Turn>(&w, c.id.into()).await.unwrap();
        assert!(!rec.labels.contains(&confidential));
    }
    // Nothing of the restricted turn was copied anywhere.
    for n in w.nodes("Turn").await {
        let rec = Record::<Turn>::from_node(&n).unwrap();
        if rec.value.thread == forked.thread.id {
            let text = serde_json::to_string(&rec.value).unwrap();
            assert!(!text.contains("SECRETDISCOUNT") && !text.contains("DISCOUNTQ"));
        }
    }

    // The cleared owner forking at the same turn carries all three.
    let all = fork(&w, lee, t.id, hers.id, ForkMode::Branch, 21).await;
    assert_eq!((all.carried, all.left_out), (3, 0));
}

#[tokio::test]
async fn branch_skips_answers_whose_claims_were_relabelled() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    let secret = w
        .claim(
            acme,
            "discount",
            "40",
            "Acme gets the SECRETX discount",
            &[],
            &[],
        )
        .await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    w.script().router = Box::new(|m| {
        let terms: &[&str] = if m.contains("discount") {
            &["SECRETX"]
        } else {
            &["renews"]
        };
        router_reply(m, "question", Value::Null, terms)
    });
    let t = w.thread(mia).await;
    let t0 = ask_citing(&w, mia, t.id, "Which discount does Acme get?", "SECRETX").await;
    let t1 = ask_citing(&w, mia, t.id, "When does Acme renew?", "renews").await;

    relabel_claim(&w, secret, &["confidential"]).await;
    // The turn itself is still readable (its labels were fixed when written)...
    assert!(w.sees(mia, t0.id.into()).await);
    // ...but its answer drew on a claim she can no longer read: it is left out.
    let forked = fork(&w, mia, t.id, t1.id, ForkMode::Branch, 30).await;
    assert_eq!((forked.carried, forked.left_out), (1, 1));
    let copies = visible(&view_of(&w, mia, forked.thread.id).await);
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].message, t1.message);
    assert_eq!(copies[0].index, 0);

    // A new chat from here leaves it out of the summary too.
    let mark = w.request_count();
    let split = fork(&w, mia, t.id, t1.id, ForkMode::Split, 31).await;
    assert_eq!((split.carried, split.left_out), (1, 1));
    let sent = w.sent_since(mark);
    assert!(!sent.contains("SECRETX"), "leak: {sent}");
    assert!(!sent.contains("Which discount"), "leak: {sent}");
}

#[tokio::test]
async fn copied_turns_keep_labels_and_hide_restricted_answers_when_shared() {
    let (w, lee, mia) = world().await;
    let t = w.thread(lee).await;
    let open = ask_citing(&w, lee, t.id, "When does it renew? OPENQ", "renews").await;
    let secret = ask_citing(
        &w,
        lee,
        t.id,
        "What discount does Acme get? DISCOUNTQ",
        "SECRETDISCOUNT",
    )
    .await;
    let forked = fork(&w, lee, t.id, secret.id, ForkMode::Branch, 20).await;
    assert_eq!(forked.carried, 2);
    let b = forked.thread.id;
    let copies = visible(&view_of(&w, lee, b).await);
    assert_eq!(copies.len(), 2);
    let src = sys_record::<Turn>(&w, secret.id.into()).await.unwrap();
    let copy = sys_record::<Turn>(&w, copies[1].id.into()).await.unwrap();
    assert!(copy.labels.contains(&Label::new("confidential").unwrap()));
    assert_eq!(copy.labels, src.labels);

    // Shared with someone not cleared for it: the restricted answer stays hidden.
    w.engine
        .share(&w.ctx(lee), b, mia, ThreadRole::Viewer, ts(21))
        .await
        .unwrap();
    let mv = view_of(&w, mia, b).await;
    assert!(matches!(&mv.turns[0], TurnView::Visible(t) if t.message == open.message));
    assert!(matches!(
        &mv.turns[1],
        TurnView::Hidden { index: 1, asker, .. } if *asker == lee
    ));
    assert!(!w.sees(mia, copies[1].id.into()).await);
    assert!(w.sees(mia, copies[0].id.into()).await);
}

#[tokio::test]
async fn shared_branch_does_not_show_the_parent_conversation_to_outsiders() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let vic = w.person("Vic", &[ROLE_MEMBER]).await;
    let sam = w.person("Sam", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    w.engine
        .share(&w.ctx(olive), t.id, vic, ThreadRole::Viewer, ts(2))
        .await
        .unwrap();
    ask_citing(
        &w,
        olive,
        t.id,
        "PARENTQONE when does Acme renew? OPENQ",
        "renews",
    )
    .await;
    let t1 = ask_citing(&w, olive, t.id, "PARENTQTWO and when? OPENQ", "renews").await;
    let parent_rec = sys_record::<Thread>(&w, t.id.into()).await.unwrap();

    let forked = fork(&w, olive, t.id, t1.id, ForkMode::Branch, 20).await;
    let b = forked.thread.id;
    let audience = forked.thread.origin.clone().unwrap().audience.unwrap();
    let scope = sys_record::<Scope>(&w, audience.into()).await.unwrap();
    assert_eq!(
        scope.value.kind,
        ScopeKind::People(BTreeSet::from([olive, vic]))
    );
    assert_eq!(scope.value.name, format!("fork-audience:{b}"));
    assert_eq!(scope.scopes, BTreeSet::from([audience]));
    // Copies carry the new thread's scope and the audience, never the parent's own scope.
    let bv = view_of(&w, olive, b).await;
    let branch_rec = sys_record::<Thread>(&w, b.into()).await.unwrap();
    for c in visible(&bv) {
        let rec = sys_record::<Turn>(&w, c.id.into()).await.unwrap();
        assert!(rec.scopes.contains(&audience));
        assert!(rec.scopes.is_superset(&branch_rec.scopes));
        for s in &parent_rec.scopes {
            assert!(!rec.scopes.contains(s));
        }
    }

    // Sam was never in the parent: he sees the branch, none of its copied turns, nor the
    // audience scope.
    w.engine
        .share(&w.ctx(olive), b, sam, ThreadRole::Participant, ts(21))
        .await
        .unwrap();
    let sv = view_of(&w, sam, b).await;
    assert_eq!(sv.turns.len(), 2);
    assert!(
        sv.turns
            .iter()
            .all(|t| matches!(t, TurnView::Hidden { .. }))
    );
    assert!(!w.sees(sam, audience.into()).await);
    // Asking in it, nothing of the parent conversation reaches a model.
    let mark = w.request_count();
    ask_citing(&w, sam, b, "When does Acme renew? OPENQ sam", "renews").await;
    let sent = w.sent_since(mark);
    assert!(!sent.contains("PARENTQ"), "leak: {sent}");

    // Vic was in the parent: shared with him, the branch shows him the copies.
    w.engine
        .share(&w.ctx(olive), b, vic, ThreadRole::Viewer, ts(22))
        .await
        .unwrap();
    let vv = view_of(&w, vic, b).await;
    let seen: Vec<String> = visible(&vv).into_iter().map(|t| t.message).collect();
    assert_eq!(seen.len(), 3, "the two copies and Sam's own turn");
    assert!(seen[0].starts_with("PARENTQONE") && seen[1].starts_with("PARENTQTWO"));
}

#[tokio::test]
async fn solo_parent_branch_has_no_audience_scope_and_shares_fully() {
    let (w, _, mia) = world().await;
    let sam = w.person("Sam", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ one", "renews").await;
    let t1 = ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ two", "renews").await;
    let forked = fork(&w, mia, t.id, t1.id, ForkMode::Branch, 20).await;
    assert_eq!(forked.thread.origin.as_ref().unwrap().audience, None);
    let names: Vec<String> = w
        .nodes("Scope")
        .await
        .iter()
        .map(|n| Record::<Scope>::from_node(n).unwrap().value.name)
        .collect();
    assert!(!names.iter().any(|n| n.starts_with("fork-audience:")));
    // One scope of its own, never the parent's.
    let b = sys_record::<Thread>(&w, forked.thread.id.into())
        .await
        .unwrap();
    let p = sys_record::<Thread>(&w, t.id.into()).await.unwrap();
    assert_eq!(b.scopes.len(), 1);
    assert!(b.scopes.is_disjoint(&p.scopes));

    w.engine
        .share(
            &w.ctx(mia),
            forked.thread.id,
            sam,
            ThreadRole::Viewer,
            ts(21),
        )
        .await
        .unwrap();
    let sv = view_of(&w, sam, forked.thread.id).await;
    assert_eq!(visible(&sv).len(), 2);
}

// ---------------------------------------------------------------- new chat from here

#[tokio::test]
async fn split_carries_a_summary_and_copies_no_turns() {
    let (w, _, mia) = world().await;
    let t = w.thread(mia).await;
    ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ one", "renews").await;
    let t1 = ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ two", "renews").await;
    w.script().summary = Some("  CARRIEDMARK Acme renews in January.  ".into());
    let mark = w.request_count();
    let forked = fork(&w, mia, t.id, t1.id, ForkMode::Split, 20).await;
    assert_eq!((forked.carried, forked.left_out), (2, 0));
    let s = &forked.thread;
    assert_eq!(s.owner, mia);
    assert_eq!(s.title, "");
    assert_eq!(
        s.origin,
        Some(Origin {
            kind: OriginKind::Split,
            parent: t.id,
            turn: t1.id,
            at_index: 1,
            audience: None,
        })
    );
    assert!(view_of(&w, mia, s.id).await.turns.is_empty());
    assert_eq!(
        w.engine
            .carried(&w.ctx(mia), s.id)
            .await
            .unwrap()
            .as_deref(),
        Some("CARRIEDMARK Acme renews in January.")
    );

    // One summary request, as the spec gives it.
    let reqs = w.requests_since(mark, Purpose::Summary);
    assert_eq!(reqs.len(), 1);
    assert_eq!(w.request_count() - mark, 1);
    let req = serde_json::to_string(&reqs[0]).unwrap();
    assert!(req.contains("new chat"), "{req}");
    assert!(req.contains("150 words"), "{req}");
    assert!(req.contains("OPENQ one") && req.contains("OPENQ two"));
    assert_eq!(reqs[0].max_tokens, 600);

    let commit = head(&w).await;
    assert_eq!(commit.meta.message, "fork chat thread");
    assert!(commit.changed_nodes.contains(&carried_node_id(s.id)));

    // A model failure fails the fork and writes nothing.
    w.script().summary = None;
    let before = head(&w).await.id;
    assert!(matches!(
        w.engine
            .fork(&w.ctx(mia), t.id, t1.id, ForkMode::Split, ts(21))
            .await,
        Err(ChatError::Model(_))
    ));
    assert_eq!(head(&w).await.id, before);
    // A thread without a carried summary carries none.
    assert_eq!(w.engine.carried(&w.ctx(mia), t.id).await.unwrap(), None);
}

#[tokio::test]
async fn split_summary_request_holds_only_readable_turns() {
    let (w, lee, mia) = world().await;
    let t = w.thread(lee).await;
    ask_citing(&w, lee, t.id, "When does it renew? OPENQ", "renews").await;
    ask_citing(
        &w,
        lee,
        t.id,
        "What discount does Acme get? DISCOUNTQ",
        "SECRETDISCOUNT",
    )
    .await;
    w.engine
        .share(&w.ctx(lee), t.id, mia, ThreadRole::Participant, ts(15))
        .await
        .unwrap();
    let hers = ask_citing(&w, mia, t.id, "and again, when? OPENQ", "renews").await;

    let mark = w.request_count();
    let forked = fork(&w, mia, t.id, hers.id, ForkMode::Split, 20).await;
    assert_eq!((forked.carried, forked.left_out), (2, 1));
    let reqs = w.requests_since(mark, Purpose::Summary);
    assert_eq!(reqs.len(), 1);
    let sent = w.sent_since(mark);
    for needle in ["SECRETDISCOUNT", "DISCOUNTQ", "What discount does Acme get"] {
        assert!(!sent.contains(needle), "{needle} reached a model: {sent}");
    }
    assert!(sent.contains("When does it renew? OPENQ"));
    assert!(sent.contains("and again, when? OPENQ"));
    // Its labels are those of what it summarised: she reads it.
    let node = carried_node(&w, forked.thread.id).await.unwrap();
    assert!(node.labels.is_empty());
    assert!(
        w.engine
            .carried(&w.ctx(mia), forked.thread.id)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn asking_in_a_split_uses_the_carried_summary_and_its_labels() {
    let (w, lee, mia) = world().await;
    let t = w.thread(lee).await;
    ask_citing(&w, lee, t.id, "When does it renew? OPENQ", "renews").await;
    let secret = ask_citing(
        &w,
        lee,
        t.id,
        "What discount does Acme get? DISCOUNTQ",
        "SECRETDISCOUNT",
    )
    .await;
    w.script().summary = Some("CARRIEDMARK forty percent".into());
    let forked = fork(&w, lee, t.id, secret.id, ForkMode::Split, 20).await;
    let s = forked.thread.id;
    let confidential = Label::new("confidential").unwrap();
    let node = carried_node(&w, s).await.unwrap();
    assert!(node.labels.contains(&confidential));
    let askers = node.props["askers"].clone();
    assert_eq!(askers, json!([lee]));

    // The owner asks: the carried summary is context, and the turn carries its labels.
    let mark = w.request_count();
    let asked = ask_citing(&w, lee, s, "When does Acme renew? OPENQ new", "renews").await;
    let sent = w.sent_for_asking_since(mark);
    assert!(
        sent.contains("Earlier, in the chat this one came from: CARRIEDMARK forty percent"),
        "{sent}"
    );
    let rec = sys_record::<Turn>(&w, asked.id.into()).await.unwrap();
    assert!(rec.labels.contains(&confidential));

    // A participant who cannot read it gets answers without it, and cannot read that turn.
    w.engine
        .share(&w.ctx(lee), s, mia, ThreadRole::Participant, ts(30))
        .await
        .unwrap();
    assert_eq!(w.engine.carried(&w.ctx(mia), s).await.unwrap(), None);
    let mark = w.request_count();
    let hers = ask_citing(&w, mia, s, "When does Acme renew? OPENQ hers", "renews").await;
    let sent = w.sent_since(mark);
    assert!(!sent.contains("CARRIEDMARK"), "leak: {sent}");
    assert!(!sent.contains("SECRETDISCOUNT"), "leak: {sent}");
    assert!(!w.sees(mia, asked.id.into()).await);
    let rec = sys_record::<Turn>(&w, hers.id.into()).await.unwrap();
    assert!(!rec.labels.contains(&confidential));
}

#[tokio::test]
async fn asking_in_a_branch_uses_the_copied_history() {
    let (w, _, mia) = world().await;
    let t = w.thread(mia).await;
    ask_citing(
        &w,
        mia,
        t.id,
        "HISTONE when does Acme renew? OPENQ",
        "renews",
    )
    .await;
    let t1 = ask_citing(&w, mia, t.id, "HISTTWO and when again? OPENQ", "renews").await;
    ask_citing(
        &w,
        mia,
        t.id,
        "HISTTHREE after the fork point OPENQ",
        "renews",
    )
    .await;
    let forked = fork(&w, mia, t.id, t1.id, ForkMode::Branch, 20).await;
    let b = forked.thread.id;

    let mark = w.request_count();
    let asked = ask_citing(&w, mia, b, "When does Acme renew? OPENQ branch", "renews").await;
    let sent = w.sent_for_asking_since(mark);
    assert!(
        sent.contains("HISTONE") && sent.contains("HISTTWO"),
        "{sent}"
    );
    assert!(!sent.contains("HISTTHREE"), "{sent}");
    assert_eq!(asked.index, 2);
    assert_eq!(asked.thread, b);
    // The first question in the branch names it; the parent is unchanged.
    assert_eq!(
        view_of(&w, mia, b).await.thread.title,
        "When does Acme renew? OPENQ branch"
    );
    assert_eq!(view_of(&w, mia, t.id).await.turns.len(), 3);
}

// ---------------------------------------------------------------- refusals

#[tokio::test]
async fn fork_of_a_turn_from_another_thread_is_unknown() {
    let (w, _, mia) = world().await;
    let a = w.thread(mia).await;
    ask_citing(&w, mia, a.id, "When does Acme renew? OPENQ a", "renews").await;
    let b = w.thread(mia).await;
    let other = ask_citing(&w, mia, b.id, "When does Acme renew? OPENQ b", "renews").await;
    for mode in [ForkMode::Branch, ForkMode::Split] {
        assert!(matches!(
            w.engine.fork(&w.ctx(mia), a.id, other.id, mode, ts(20)).await,
            Err(ChatError::UnknownTurn(id)) if id == other.id
        ));
        let nowhere = TurnId::new();
        assert!(matches!(
            w.engine.fork(&w.ctx(mia), a.id, nowhere, mode, ts(20)).await,
            Err(ChatError::UnknownTurn(id)) if id == nowhere
        ));
        let missing = ThreadId::new();
        assert!(matches!(
            w.engine.fork(&w.ctx(mia), missing, other.id, mode, ts(20)).await,
            Err(ChatError::UnknownThread(id)) if id == missing
        ));
    }

    // A side chat cannot be forked here.
    let mut rec = sys_record::<Thread>(&w, b.id.into()).await.unwrap();
    rec.value.origin = Some(Origin {
        kind: OriginKind::Side,
        parent: a.id,
        turn: other.id,
        at_index: 0,
        audience: None,
    });
    let mut tx = w.graph.tx(&w.sys(), &BranchName::main()).await.unwrap();
    tx.put(rec).unwrap();
    tx.commit_at(Cause::Human, "make a side chat", Vec::new(), ts(21))
        .await
        .unwrap();
    assert!(matches!(
        w.engine
            .fork(&w.ctx(mia), b.id, other.id, ForkMode::Branch, ts(22))
            .await,
        Err(ChatError::UnknownThread(id)) if id == b.id
    ));
    // Not a person: refused.
    assert!(matches!(
        w.engine
            .fork(&w.sys(), a.id, other.id, ForkMode::Branch, ts(22))
            .await,
        Err(ChatError::NotAPerson)
    ));
}

#[tokio::test]
async fn nothing_to_carry_writes_nothing() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    let secret = w
        .claim(
            acme,
            "discount",
            "40",
            "Acme gets the SECRETX discount",
            &[],
            &[],
        )
        .await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    w.script().router = Box::new(|m| {
        let terms: &[&str] = if m.contains("discount") {
            &["SECRETX"]
        } else {
            &["renews"]
        };
        router_reply(m, "question", Value::Null, terms)
    });
    let t = w.thread(mia).await;
    let t0 = ask_citing(&w, mia, t.id, "Which discount does Acme get?", "SECRETX").await;
    relabel_claim(&w, secret, &["confidential"]).await;

    let before = head(&w).await.id;
    let threads = w.nodes("Thread").await.len();
    let mark = w.request_count();
    for mode in [ForkMode::Branch, ForkMode::Split] {
        assert!(matches!(
            w.engine.fork(&w.ctx(mia), t.id, t0.id, mode, ts(30)).await,
            Err(ChatError::NothingToCarry)
        ));
    }
    assert_eq!(head(&w).await.id, before);
    assert_eq!(w.nodes("Thread").await.len(), threads);
    assert_eq!(w.request_count(), mark, "no model was asked");

    // A summary that comes back empty carries nothing either.
    let t1 = ask_citing(&w, mia, t.id, "When does Acme renew?", "renews").await;
    w.script().summary = Some("   ".into());
    let before = head(&w).await.id;
    let threads = w.nodes("Thread").await.len();
    assert!(matches!(
        w.engine
            .fork(&w.ctx(mia), t.id, t1.id, ForkMode::Split, ts(31))
            .await,
        Err(ChatError::NothingToCarry)
    ));
    assert_eq!(head(&w).await.id, before);
    assert_eq!(w.nodes("Thread").await.len(), threads);
}

// ---------------------------------------------------------------- deleting and erasing

#[tokio::test]
async fn deleting_the_parent_keeps_the_branch() {
    let (w, _, mia) = world().await;
    let t = w.thread(mia).await;
    ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ one", "renews").await;
    let t1 = ask_citing(&w, mia, t.id, "When does Acme renew? OPENQ two", "renews").await;
    w.script().summary = Some("CARRIEDMARK".into());
    let branch = fork(&w, mia, t.id, t1.id, ForkMode::Branch, 20)
        .await
        .thread;
    let split = fork(&w, mia, t.id, t1.id, ForkMode::Split, 21).await.thread;

    w.engine
        .delete_thread(&w.ctx(mia), t.id, ts(22))
        .await
        .unwrap();
    assert!(matches!(
        w.engine.thread(&w.ctx(mia), t.id).await,
        Err(ChatError::UnknownThread(_))
    ));
    let bv = view_of(&w, mia, branch.id).await;
    assert_eq!(visible(&bv).len(), 2);
    assert_eq!(bv.thread.origin.unwrap().parent, t.id);
    assert_eq!(
        w.engine
            .carried(&w.ctx(mia), split.id)
            .await
            .unwrap()
            .as_deref(),
        Some("CARRIEDMARK")
    );
    // Asking in the branch still works.
    let asked = ask_citing(&w, mia, branch.id, "When does Acme renew? OPENQ", "renews").await;
    assert_eq!(asked.index, 2);
}

#[tokio::test]
async fn deleting_a_fork_removes_its_audience_scope_and_carried_summary() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let vic = w.person("Vic", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    w.engine
        .share(&w.ctx(olive), t.id, vic, ThreadRole::Viewer, ts(2))
        .await
        .unwrap();
    ask_citing(&w, olive, t.id, "When does Acme renew? OPENQ one", "renews").await;
    let t1 = ask_citing(&w, olive, t.id, "When does Acme renew? OPENQ two", "renews").await;
    let split = fork(&w, olive, t.id, t1.id, ForkMode::Split, 20)
        .await
        .thread;
    let branch = fork(&w, olive, t.id, t1.id, ForkMode::Branch, 21).await;
    let split_audience = split.origin.as_ref().unwrap().audience.unwrap();
    let branch_audience = branch.thread.origin.as_ref().unwrap().audience.unwrap();
    assert_ne!(split_audience, branch_audience);
    assert!(carried_node(&w, split.id).await.is_some());

    w.engine
        .delete_thread(&w.ctx(olive), split.id, ts(22))
        .await
        .unwrap();
    assert!(carried_node(&w, split.id).await.is_none());
    assert!(
        sys_record::<Scope>(&w, split_audience.into())
            .await
            .is_none()
    );
    assert!(sys_record::<Thread>(&w, split.id.into()).await.is_none());

    let copies = visible(&view_of(&w, olive, branch.thread.id).await);
    w.engine
        .delete_thread(&w.ctx(olive), branch.thread.id, ts(23))
        .await
        .unwrap();
    assert!(
        sys_record::<Scope>(&w, branch_audience.into())
            .await
            .is_none()
    );
    for c in copies {
        assert!(sys_record::<Turn>(&w, c.id.into()).await.is_none());
    }
    // The parent is whole.
    assert_eq!(view_of(&w, olive, t.id).await.turns.len(), 2);
    assert_eq!(visible(&view_of(&w, vic, t.id).await).len(), 2);
}

#[tokio::test]
async fn erasing_a_person_blanks_carried_summaries_that_cover_them() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    w.engine
        .share(&w.ctx(olive), t.id, pat, ThreadRole::Participant, ts(2))
        .await
        .unwrap();
    let first = ask_citing(
        &w,
        olive,
        t.id,
        "When does Acme renew? OPENQ olive",
        "renews",
    )
    .await;
    let second = ask_citing(&w, pat, t.id, "When does Acme renew? OPENQ pat", "renews").await;
    w.script().summary = Some("CARRIEDMARK with Pat's words".into());
    // Covers Pat's turn.
    let covering = fork(&w, olive, t.id, second.id, ForkMode::Split, 20)
        .await
        .thread;
    // Covers only Olive's.
    let other = fork(&w, olive, t.id, first.id, ForkMode::Split, 21)
        .await
        .thread;
    let node = carried_node(&w, covering.id).await.unwrap();
    let askers: BTreeSet<PersonId> = serde_json::from_value(node.props["askers"].clone()).unwrap();
    assert_eq!(askers, BTreeSet::from([olive, pat]));

    let out = w
        .engine
        .erase_person_text(&w.admin_ctx(), pat, ts(30))
        .await
        .unwrap();
    assert!(out.summaries >= 1);
    let node = carried_node(&w, covering.id).await.unwrap();
    assert_eq!(node.props["text"], json!(ko_graph::ERASED_STATEMENT));
    let untouched = carried_node(&w, other.id).await.unwrap();
    assert_eq!(
        untouched.props["text"],
        json!("CARRIEDMARK with Pat's words")
    );
    // Idempotent.
    let again = w
        .engine
        .erase_person_text(&w.admin_ctx(), pat, ts(31))
        .await
        .unwrap();
    assert_eq!(again.summaries, 0);
    // The person themselves may not erase.
    assert!(
        w.engine
            .erase_person_text(&w.ctx(pat), olive, ts(32))
            .await
            .is_err()
    );
}

// ---------------------------------------------------------------- listing and storage

#[tokio::test]
async fn forks_of_lists_only_readable_forks() {
    let (w, _, _) = world().await;
    let olive = w.person("Olive", &[ROLE_MEMBER]).await;
    let vic = w.person("Vic", &[ROLE_MEMBER]).await;
    let sam = w.person("Sam", &[ROLE_MEMBER]).await;
    let t = w.thread(olive).await;
    w.engine
        .share(&w.ctx(olive), t.id, vic, ThreadRole::Viewer, ts(2))
        .await
        .unwrap();
    let t0 = ask_citing(&w, olive, t.id, "When does Acme renew? OPENQ", "renews").await;
    let hers = fork(&w, olive, t.id, t0.id, ForkMode::Branch, 20)
        .await
        .thread;
    let his = fork(&w, vic, t.id, t0.id, ForkMode::Split, 21).await.thread;
    // Another thread of hers, not a fork of this one.
    let unrelated = w.thread(olive).await;

    let ids = |v: Vec<(Thread, ThreadRole)>| v.into_iter().map(|(t, _)| t.id).collect::<Vec<_>>();
    assert_eq!(
        ids(w.engine.forks_of(&w.ctx(olive), t.id).await.unwrap()),
        vec![hers.id]
    );
    assert_eq!(
        ids(w.engine.forks_of(&w.ctx(vic), t.id).await.unwrap()),
        vec![his.id]
    );
    assert!(
        w.engine
            .forks_of(&w.ctx(sam), t.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        w.engine
            .forks_of(&w.ctx(olive), unrelated.id)
            .await
            .unwrap()
            .is_empty()
    );

    // Shared with Vic, hers is listed for him too, newest first, with his role.
    w.engine
        .share(&w.ctx(olive), hers.id, vic, ThreadRole::Viewer, ts(22))
        .await
        .unwrap();
    let listed = w.engine.forks_of(&w.ctx(vic), t.id).await.unwrap();
    assert_eq!(
        listed.iter().map(|(t, r)| (t.id, *r)).collect::<Vec<_>>(),
        vec![(his.id, ThreadRole::Owner), (hers.id, ThreadRole::Viewer)]
    );
    // Forks are ordinary threads in the list.
    let all = ids(w.engine.list_threads(&w.ctx(olive)).await.unwrap());
    assert!(all.contains(&hers.id) && all.contains(&t.id) && all.contains(&unrelated.id));
}

#[tokio::test]
async fn stored_threads_without_origin_still_read() {
    // A thread written before the field existed.
    let json = json!({
        "id": ThreadId::new(), "title": "old", "owner": PersonId::new(),
        "participants": [], "viewers": [], "summary": null, "summarised_through": 0,
        "created_at": ts(0), "updated_at": ts(0)
    });
    let t: Thread = serde_json::from_value(json).unwrap();
    assert_eq!(t.origin, None);
    // An origin without an audience.
    let o: Origin = serde_json::from_value(json!({
        "kind": "branch", "parent": ThreadId::new(), "turn": TurnId::new(), "at_index": 3
    }))
    .unwrap();
    assert_eq!((o.kind, o.audience), (OriginKind::Branch, None));
    assert_eq!(
        serde_json::to_value(OriginKind::Split).unwrap(),
        json!("split")
    );

    // A stored thread node without the property reads through the engine.
    let w = W::new().await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    let store = w.graph.system_store(&w.sys()).unwrap();
    let mut node = store
        .get_node(&w.sys(), &Ref::main(), t.id.into())
        .await
        .unwrap()
        .unwrap();
    node.props.remove("origin");
    let mut tx = w.graph.tx(&w.sys(), &BranchName::main()).await.unwrap();
    tx.put_node(node).unwrap();
    tx.commit_at(Cause::Human, "old thread", Vec::new(), ts(2))
        .await
        .unwrap();
    let tv = view_of(&w, mia, t.id).await;
    assert_eq!(tv.thread.origin, None);
    assert_eq!(w.engine.list_threads(&w.ctx(mia)).await.unwrap().len(), 1);
    assert!(
        w.engine
            .forks_of(&w.ctx(mia), t.id)
            .await
            .unwrap()
            .is_empty()
    );
}
