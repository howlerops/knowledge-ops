#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::{InterviewError, TopicTrust};
use ko_kernel::*;

#[tokio::test]
async fn session_approve_reject_update_trust() {
    let s = sx().await;
    let sys = s.env.sys();
    let propose = |topic: &'static str| {
        let s = &s;
        async move {
            s.sessions
                .propose(
                    &s.env.sys(),
                    proposal(
                        s.alice,
                        topic,
                        vec![],
                        InterviewMode::Text,
                        facts(&["confidential"], 0),
                    ),
                    ts(),
                )
                .await
                .unwrap()
                .value
                .id
        }
    };
    let first = propose("Pricing").await;
    let second = propose(" pricing ").await;
    assert_eq!(
        s.sessions.trust(&sys, "pricing").await.unwrap(),
        TopicTrust::default()
    );

    // A plain member may not approve; the interviewee is no exception.
    for who in [s.bob, s.alice] {
        let denied = s.sessions.approve(&s.env.ctx(who), first, ts()).await;
        assert!(
            matches!(denied, Err(InterviewError::Policy(_))),
            "{denied:?}"
        );
    }
    assert_eq!(
        s.interview(first).await.value.status,
        InterviewStatus::AwaitingApproval
    );

    s.sessions
        .approve(&s.env.ctx(s.lead), first, ts())
        .await
        .unwrap();
    assert_eq!(
        s.interview(first).await.value.status,
        InterviewStatus::Scheduled
    );
    assert_eq!(
        s.sessions.trust(&sys, "Pricing").await.unwrap(),
        TopicTrust {
            approved_unchanged: 1,
            changed_or_rejected: 0
        }
    );

    s.sessions
        .reject(&s.env.ctx(s.lead), second, ts())
        .await
        .unwrap();
    assert_eq!(
        s.interview(second).await.value.status,
        InterviewStatus::Cancelled
    );
    assert_eq!(
        s.sessions.trust(&sys, "pricing").await.unwrap(),
        TopicTrust {
            approved_unchanged: 1,
            changed_or_rejected: 1
        }
    );

    // Neither can be decided again.
    let again = s.sessions.approve(&s.env.ctx(s.lead), first, ts()).await;
    assert!(matches!(
        again,
        Err(InterviewError::WrongStatus {
            found: InterviewStatus::Scheduled,
            ..
        })
    ));
    let again = s.sessions.reject(&s.env.ctx(s.lead), second, ts()).await;
    assert!(matches!(
        again,
        Err(InterviewError::WrongStatus {
            found: InterviewStatus::Cancelled,
            ..
        })
    ));
    let missing = s
        .sessions
        .approve(&s.env.ctx(s.lead), InterviewId::new(), ts())
        .await;
    assert!(matches!(missing, Err(InterviewError::UnknownInterview(_))));

    // Trust is internal: nobody but the system can read the counters.
    let view = s
        .env
        .graph
        .view(&s.env.ctx(s.env.admin), &ko_store::Ref::main())
        .await
        .unwrap();
    let nodes = view
        .nodes_of_type(&TypeName::new("TopicTrust"))
        .await
        .unwrap();
    assert!(nodes.is_empty());
}
