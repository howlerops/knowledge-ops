#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::InterviewError;
use ko_kernel::*;

#[tokio::test]
async fn session_decline_interviewee_only() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    for who in [s.bob, s.lead, s.env.admin] {
        let r = s.sessions.decline(&s.env.ctx(who), id, ts()).await;
        assert!(matches!(r, Err(InterviewError::NotInterviewee)), "{r:?}");
    }
    assert_eq!(
        s.interview(id).await.value.status,
        InterviewStatus::Scheduled
    );
    s.sessions
        .decline(&s.env.ctx(s.alice), id, ts())
        .await
        .unwrap();
    assert_eq!(
        s.interview(id).await.value.status,
        InterviewStatus::Declined
    );
    let r = s.sessions.decline(&s.env.ctx(s.alice), id, ts()).await;
    assert!(matches!(
        r,
        Err(InterviewError::WrongStatus {
            found: InterviewStatus::Declined,
            ..
        })
    ));

    // Also possible while awaiting approval.
    let awaiting = s
        .sessions
        .propose(
            &s.env.sys(),
            proposal(
                s.alice,
                "hr",
                vec![],
                InterviewMode::Text,
                facts(&["confidential"], 0),
            ),
            ts(),
        )
        .await
        .unwrap()
        .value
        .id;
    s.sessions
        .decline(&s.env.ctx(s.alice), awaiting, ts())
        .await
        .unwrap();
    assert_eq!(
        s.interview(awaiting).await.value.status,
        InterviewStatus::Declined
    );
}
