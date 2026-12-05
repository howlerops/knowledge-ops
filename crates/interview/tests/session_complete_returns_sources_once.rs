#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::InterviewError;
use ko_kernel::*;

#[tokio::test]
async fn session_complete_returns_sources_once() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    let ctx = s.env.ctx(s.alice);

    // Not active yet.
    let r = s.sessions.complete(&ctx, id, ts()).await;
    assert!(matches!(
        r,
        Err(InterviewError::WrongStatus {
            found: InterviewStatus::Scheduled,
            ..
        })
    ));

    for m in ["m1", "m2", "m3"] {
        say(&s.mock, m, false);
    }
    s.sessions.start(&ctx, id, false, ts()).await.unwrap();
    let at = |n: i64| ts() + chrono::Duration::seconds(n);
    s.sessions
        .reply(&ctx, id, "first", "en", false, at(1))
        .await
        .unwrap();
    s.sessions
        .reply(&ctx, id, "second", "en", false, at(2))
        .await
        .unwrap();

    let r = s.sessions.complete(&s.env.ctx(s.bob), id, ts()).await;
    assert!(matches!(r, Err(InterviewError::NotInterviewee)));

    let done = s.sessions.complete(&ctx, id, at(3)).await.unwrap();
    assert_eq!(done.interview, id);
    assert!(done.commit.is_some());
    let texts: Vec<String> = s
        .sources()
        .await
        .into_iter()
        .filter(|x| done.sources.contains(&x.value.id))
        .map(|x| match x.value.content {
            SourceContent::Inline { text, .. } => text,
            SourceContent::Shredded { .. } | SourceContent::Sealed { .. } => String::new(),
        })
        .collect();
    assert_eq!(done.sources.len(), 2);
    assert_eq!(texts, vec!["first".to_owned(), "second".to_owned()]);
    assert_eq!(
        s.interview(id).await.value.status,
        InterviewStatus::Completed
    );

    let again = s.sessions.complete(&ctx, id, at(4)).await;
    assert!(matches!(
        again,
        Err(InterviewError::WrongStatus {
            found: InterviewStatus::Completed,
            ..
        })
    ));
    let r = s.sessions.reply(&ctx, id, "late", "en", false, at(5)).await;
    assert!(matches!(r, Err(InterviewError::WrongStatus { .. })));

    // The system may complete an active interview too.
    let (other, _) = s.scheduled(&[]).await;
    say(&s.mock, "x", false);
    s.sessions.start(&ctx, other, false, ts()).await.unwrap();
    let done = s
        .sessions
        .complete(&s.env.sys(), other, at(6))
        .await
        .unwrap();
    assert!(done.sources.is_empty());
}
