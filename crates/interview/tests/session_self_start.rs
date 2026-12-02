#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_kernel::*;
use ko_store::Ref;

#[tokio::test]
async fn session_self_start() {
    let s = sx().await;
    let ctx = s.env.ctx(s.alice);
    // Never rate limited and never needs approval.
    for i in 0..4 {
        let rec = s
            .sessions
            .self_start(&ctx, " Onboarding ", InterviewMode::Voice, "de", ts())
            .await
            .unwrap();
        assert_eq!(rec.value.status, InterviewStatus::Scheduled, "run {i}");
        assert_eq!(rec.value.interviewee, s.alice);
        assert_eq!(rec.value.topic, "onboarding");
        assert_eq!(rec.value.language, "de");
        assert_eq!(rec.value.mode, InterviewMode::Voice);
        assert_eq!(rec.value.consent_at, None);
    }
    let view = s.env.graph.view(&ctx, &Ref::main()).await.unwrap();
    assert_eq!(view.records::<Interview>().await.unwrap().len(), 4);
    // The system has no person to interview.
    let r = s
        .sessions
        .self_start(&s.env.sys(), "x", InterviewMode::Text, "en", ts())
        .await;
    assert!(r.is_err());
}
