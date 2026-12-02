#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::InterviewError;
use ko_kernel::*;
use ko_store::Ref;

#[tokio::test]
async fn session_propose_follows_autonomy() {
    let s = sx().await;
    let sys = s.env.sys();
    let q = s
        .env
        .add_question("How do deploys work?", 0.3, None, &[])
        .await;

    let invited = s
        .sessions
        .propose(
            &sys,
            proposal(
                s.alice,
                "  Release Process ",
                vec![q],
                InterviewMode::Text,
                facts(&[], 0),
            ),
            ts(),
        )
        .await
        .unwrap();
    assert_eq!(invited.value.status, InterviewStatus::Scheduled);
    assert_eq!(invited.value.topic, "release process");
    assert_eq!(invited.value.interviewee, s.alice);

    let sensitive = s
        .sessions
        .propose(
            &sys,
            proposal(
                s.alice,
                "Layoffs",
                vec![],
                InterviewMode::Text,
                facts(&["confidential"], 0),
            ),
            ts(),
        )
        .await
        .unwrap();
    assert_eq!(sensitive.value.status, InterviewStatus::AwaitingApproval);
    assert!(sensitive.labels.contains(&label("confidential")));

    let limited = s
        .sessions
        .propose(
            &sys,
            proposal(
                s.alice,
                "Anything",
                vec![],
                InterviewMode::Text,
                facts(&[], 2),
            ),
            ts(),
        )
        .await;
    assert!(matches!(limited, Err(InterviewError::RateLimited)));

    let unknown = s
        .sessions
        .propose(
            &sys,
            proposal(
                s.alice,
                "x",
                vec![QuestionId::new()],
                InterviewMode::Text,
                facts(&[], 0),
            ),
            ts(),
        )
        .await;
    assert!(matches!(unknown, Err(InterviewError::UnknownQuestion(_))));

    // Only the two accepted proposals were written.
    let view = s.env.graph.view(&sys, &Ref::main()).await.unwrap();
    let stored = view.records::<Interview>().await.unwrap();
    assert_eq!(stored.len(), 2);

    // The node carries the interviewee's profile scope and an about edge per question.
    let profile = view.scope_for(&ScopeKind::PersonProfile(s.alice)).unwrap();
    assert!(invited.scopes.contains(&profile));
    let about = view
        .out(invited.value.id.into(), Some(ABOUT))
        .await
        .unwrap();
    assert_eq!(about.len(), 1);
    assert_eq!(about[0].1.id, NodeId::from(q));
    // Profile data is private to the interviewee: Bob cannot see it.
    let bob_view = s
        .env
        .graph
        .view(&s.env.ctx(s.bob), &Ref::main())
        .await
        .unwrap();
    assert!(bob_view.records::<Interview>().await.unwrap().is_empty());
}
