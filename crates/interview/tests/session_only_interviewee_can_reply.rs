#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::InterviewError;

#[tokio::test]
async fn session_only_interviewee_can_reply() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    let alice = s.env.ctx(s.alice);
    say(&s.mock, "m1", false);
    s.sessions.start(&alice, id, false, ts()).await.unwrap();
    let before = s.mock.requests().len();

    for who in [s.bob, s.lead, s.env.admin] {
        let r = s
            .sessions
            .reply(&s.env.ctx(who), id, "impostor", "en", false, ts())
            .await;
        assert!(matches!(r, Err(InterviewError::NotInterviewee)), "{r:?}");
        let r = s.sessions.start(&s.env.ctx(who), id, true, ts()).await;
        assert!(matches!(r, Err(InterviewError::NotInterviewee)), "{r:?}");
    }
    let r = s
        .sessions
        .reply(&s.env.sys(), id, "system", "en", false, ts())
        .await;
    assert!(matches!(r, Err(InterviewError::NotInterviewee)));
    assert!(s.sources().await.is_empty());
    assert_eq!(s.mock.requests().len(), before);
}
