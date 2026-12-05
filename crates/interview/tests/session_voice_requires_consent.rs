#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::InterviewError;
use ko_kernel::*;

#[tokio::test]
async fn session_voice_requires_consent() {
    let s = sx().await;
    let ctx = s.env.ctx(s.alice);
    let voice = s
        .sessions
        .propose(
            &s.env.sys(),
            proposal(s.alice, "ops", vec![], InterviewMode::Voice, facts(&[], 0)),
            ts(),
        )
        .await
        .unwrap()
        .value
        .id;
    let r = s.sessions.start(&ctx, voice, false, ts()).await;
    assert!(matches!(r, Err(InterviewError::ConsentRequired)), "{r:?}");
    assert!(s.mock.requests().is_empty());
    assert_eq!(
        s.interview(voice).await.value.status,
        InterviewStatus::Scheduled
    );

    say(&s.mock, "Hello, shall we begin?", false);
    let turn = s.sessions.start(&ctx, voice, true, ts()).await.unwrap();
    assert_eq!(turn.interviewer, "Hello, shall we begin?");
    assert!(!turn.done);
    let iv = s.interview(voice).await.value;
    assert_eq!(iv.status, InterviewStatus::Active);
    assert_eq!(iv.consent_at, Some(ts()));

    // Text mode ignores the flag.
    let (text, q) = s.scheduled(&[]).await;
    say(&s.mock, "First question", false);
    s.sessions.start(&ctx, text, false, ts()).await.unwrap();
    assert_eq!(
        s.interview(text).await.value.status,
        InterviewStatus::Active
    );
    // Starting twice is a status error; the proposed question became Asked.
    say(&s.mock, "again", false);
    let r = s.sessions.start(&ctx, text, false, ts()).await;
    assert!(matches!(
        r,
        Err(InterviewError::WrongStatus {
            found: InterviewStatus::Active,
            ..
        })
    ));
    let asked = s
        .env
        .questions()
        .await
        .into_iter()
        .find(|x| x.value.id == q)
        .unwrap();
    assert_eq!(asked.value.status, QuestionStatus::Asked);
}
