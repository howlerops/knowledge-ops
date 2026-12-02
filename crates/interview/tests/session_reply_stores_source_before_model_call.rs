#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::InterviewError;
use ko_kernel::*;
use ko_store::Ref;

#[tokio::test]
async fn session_reply_stores_source_before_model_call() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    let ctx = s.env.ctx(s.alice);
    say(&s.mock, "How do deploys work?", false);
    s.sessions.start(&ctx, id, false, ts()).await.unwrap();

    s.mock.push_error("model down");
    let r = s
        .sessions
        .reply(&ctx, id, "We deploy on Fridays.", "en", false, ts())
        .await;
    assert!(matches!(r, Err(InterviewError::Model(_))), "{r:?}");

    // The answer survived the failure.
    let sources = s.sources().await;
    assert_eq!(sources.len(), 1);
    let src = &sources[0].value;
    assert_eq!(src.kind, SourceKind::InterviewTurn);
    assert_eq!(src.author, Some(s.alice));
    assert_eq!(
        src.content,
        SourceContent::Inline {
            text: "We deploy on Fridays.".to_owned(),
            language: "en".to_owned()
        }
    );
    let view = s.env.graph.view(&s.env.sys(), &Ref::main()).await.unwrap();
    let derived = view.out(src.id.into(), Some(DERIVED_FROM)).await.unwrap();
    assert_eq!(derived.len(), 1);
    assert_eq!(derived[0].1.id, NodeId::from(id));
    // Scopes follow the interview: the profile scope of the interviewee.
    let profile = view.scope_for(&ScopeKind::PersonProfile(s.alice)).unwrap();
    assert!(sources[0].scopes.contains(&profile));
    assert_eq!(s.interview(id).await.value.status, InterviewStatus::Active);

    // The session continues afterwards.
    say(&s.mock, "And rollbacks?", false);
    let turn = s
        .sessions
        .reply(&ctx, id, "Automated.", "en", false, ts())
        .await
        .unwrap();
    assert_eq!(turn.interviewer, "And rollbacks?");
    assert_eq!(s.sources().await.len(), 2);
}
