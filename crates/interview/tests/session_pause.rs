#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::InterviewError;

#[tokio::test]
async fn paused_session_refuses_replies_until_resumed() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    let alice = s.env.ctx(s.alice);

    // Not active yet: nothing to pause.
    let r = s.sessions.pause(&alice, id, ts()).await;
    assert!(
        matches!(r, Err(InterviewError::WrongStatus { .. })),
        "{r:?}"
    );

    say(&s.mock, "m1", false);
    s.sessions.start(&alice, id, false, ts()).await.unwrap();
    assert!(!s.sessions.is_paused(&alice, id).await.unwrap());

    // Only the interviewee may pause or resume.
    for who in [s.bob, s.env.admin] {
        let r = s.sessions.pause(&s.env.ctx(who), id, ts()).await;
        assert!(matches!(r, Err(InterviewError::NotInterviewee)), "{r:?}");
    }

    s.sessions.pause(&alice, id, ts()).await.unwrap();
    s.sessions.pause(&alice, id, ts()).await.unwrap(); // idempotent
    assert!(s.sessions.is_paused(&alice, id).await.unwrap());
    let requests = s.mock.requests().len();
    let r = s
        .sessions
        .reply(&alice, id, "an answer", "en", false, ts())
        .await;
    assert!(
        matches!(r, Err(InterviewError::WrongStatus { .. })),
        "{r:?}"
    );
    assert!(
        s.sources().await.is_empty(),
        "a refused reply stores nothing"
    );
    assert_eq!(s.mock.requests().len(), requests, "and calls no model");

    let r = s.sessions.resume(&s.env.ctx(s.bob), id, ts()).await;
    assert!(matches!(r, Err(InterviewError::NotInterviewee)), "{r:?}");
    s.sessions.resume(&alice, id, ts()).await.unwrap();
    s.sessions.resume(&alice, id, ts()).await.unwrap(); // idempotent
    assert!(!s.sessions.is_paused(&alice, id).await.unwrap());
    say(&s.mock, "m2", false);
    let turn = s
        .sessions
        .reply(&alice, id, "an answer", "en", false, ts())
        .await
        .unwrap();
    assert_eq!(turn.interviewer, "m2");
    assert_eq!(s.sources().await.len(), 1);
}
