#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_kernel::*;
use ko_store::Ref;

async fn head_commit(s: &Sx) -> ko_store::Commit {
    let sys = s.env.sys();
    let store = s.env.graph.system_store(&sys).unwrap();
    store.log(&sys, &Ref::main(), 1).await.unwrap().remove(0)
}

#[tokio::test]
async fn session_commits_are_attributed_to_the_person() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    let alice = Actor::Person(s.alice);
    let ctx = s.env.ctx(s.alice);
    say(&s.mock, "m1", false);
    say(&s.mock, "m2", false);
    s.sessions.start(&ctx, id, false, ts()).await.unwrap();
    assert_eq!(head_commit(&s).await.meta.actor, alice);

    // Alice has no clearances: the confidential reply is written on her behalf.
    s.sessions
        .reply(&ctx, id, "SECRET", "en", true, ts())
        .await
        .unwrap();
    let store = s.env.graph.system_store(&s.env.sys()).unwrap();
    let log = store.log(&s.env.sys(), &Ref::main(), 2).await.unwrap();
    assert_eq!(log[0].meta.message, "interviewer message");
    assert_eq!(log[1].meta.message, "interview reply");
    for c in &log {
        assert_eq!(c.meta.actor, alice, "{}", c.meta.message);
    }
    let confidential = s
        .sources()
        .await
        .into_iter()
        .next()
        .unwrap()
        .labels
        .contains(&label("confidential"));
    assert!(confidential);

    // mark_confidential on an earlier, plain reply.
    say(&s.mock, "m3", false);
    s.sessions
        .reply(&ctx, id, "plain", "en", false, ts())
        .await
        .unwrap();
    let plain = s
        .sources()
        .await
        .into_iter()
        .find(|x| !x.labels.contains(&label("confidential")))
        .unwrap();
    s.sessions
        .mark_confidential(&ctx, plain.value.id, ts())
        .await
        .unwrap();
    assert_eq!(head_commit(&s).await.meta.actor, alice);

    // complete
    s.sessions.complete(&ctx, id, ts()).await.unwrap();
    let c = head_commit(&s).await;
    assert_eq!(c.meta.message, "complete interview");
    assert_eq!(c.meta.actor, alice);
}

#[tokio::test]
async fn session_approve_attributed_to_approver() {
    let s = sx().await;
    let sys = s.env.sys();
    let rec = s
        .sessions
        .propose(
            &sys,
            proposal(
                s.alice,
                "Pricing",
                vec![],
                InterviewMode::Text,
                facts(&["confidential"], 0),
            ),
            ts(),
        )
        .await
        .unwrap();
    let id = rec.value.id;
    s.sessions
        .approve(&s.env.ctx(s.lead), id, ts())
        .await
        .unwrap();
    let c = head_commit(&s).await;
    assert_eq!(c.meta.message, "approve interview");
    assert_eq!(c.meta.actor, Actor::Person(s.lead));

    // reject on a second proposal
    let rec = s
        .sessions
        .propose(
            &sys,
            proposal(
                s.alice,
                "Other",
                vec![],
                InterviewMode::Text,
                facts(&["confidential"], 0),
            ),
            ts(),
        )
        .await
        .unwrap();
    s.sessions
        .reject(&s.env.ctx(s.lead), rec.value.id, ts())
        .await
        .unwrap();
    let c = head_commit(&s).await;
    assert_eq!(c.meta.message, "reject interview");
    assert_eq!(c.meta.actor, Actor::Person(s.lead));
}

#[tokio::test]
async fn session_decline_and_question_status_attributed() {
    let s = sx().await;
    let (id, _) = s.scheduled(&["confidential"]).await;
    let alice = Actor::Person(s.alice);
    let ctx = s.env.ctx(s.alice);
    s.sessions.decline(&ctx, id, ts()).await.unwrap();
    let c = head_commit(&s).await;
    assert_eq!(c.meta.message, "decline interview");
    assert_eq!(c.meta.actor, alice);

    let (id, _) = s.scheduled(&[]).await;
    say(&s.mock, "m1", false);
    s.sessions.start(&ctx, id, false, ts()).await.unwrap();
    let c = head_commit(&s).await;
    assert_eq!(c.meta.message, "questions asked");
    assert_eq!(c.meta.actor, alice);
}
