#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::InterviewError;
use ko_kernel::*;

#[tokio::test]
async fn session_mark_confidential_author_only() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    let ctx = s.env.ctx(s.alice);
    say(&s.mock, "m1", false);
    say(&s.mock, "m2", false);
    s.sessions.start(&ctx, id, false, ts()).await.unwrap();
    s.sessions
        .reply(&ctx, id, "hmm", "en", false, ts())
        .await
        .unwrap();
    let source = s.sources().await[0].value.id;

    for who in [s.bob, s.lead, s.env.admin] {
        let r = s
            .sessions
            .mark_confidential(&s.env.ctx(who), source, ts())
            .await;
        assert!(matches!(r, Err(InterviewError::NotInterviewee)), "{r:?}");
    }
    let r = s
        .sessions
        .mark_confidential(&s.env.sys(), source, ts())
        .await;
    assert!(matches!(r, Err(InterviewError::NotInterviewee)));
    assert!(s.sources().await[0].labels.is_empty());

    s.sessions
        .mark_confidential(&ctx, source, ts())
        .await
        .unwrap();
    assert!(s.sources().await[0].labels.contains(&label("confidential")));
    // Idempotent.
    s.sessions
        .mark_confidential(&ctx, source, ts())
        .await
        .unwrap();

    let r = s
        .sessions
        .mark_confidential(&ctx, SourceId::new(), ts())
        .await;
    assert!(matches!(r, Err(InterviewError::Graph(_))), "{r:?}");
}
