#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_models::{ChatRole, Purpose};

#[tokio::test]
async fn session_transcript_sent_to_model_in_order() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    let ctx = s.env.ctx(s.alice);
    say(&s.mock, "m1", false);
    say(&s.mock, "m2", false);
    say(&s.mock, "m3", true);
    let t1 = s.sessions.start(&ctx, id, false, ts()).await.unwrap();
    let t2 = s
        .sessions
        .reply(&ctx, id, "r1", "en", false, ts())
        .await
        .unwrap();
    let t3 = s
        .sessions
        .reply(&ctx, id, "r2", "en", false, ts())
        .await
        .unwrap();
    assert_eq!((t1.interviewer.as_str(), t1.done), ("m1", false));
    assert_eq!((t2.interviewer.as_str(), t2.done), ("m2", false));
    assert_eq!((t3.interviewer.as_str(), t3.done), ("m3", true));

    let reqs = s.mock.requests();
    assert_eq!(reqs.len(), 3);
    assert!(reqs.iter().all(|r| r.purpose == Purpose::Interview));
    assert!(reqs.iter().all(|r| r.json_schema.is_some()));
    let system = reqs[0].system.clone().unwrap().to_lowercase();
    for needle in [
        "one question at a time",
        "follow up",
        "interview language",
        "never reveal",
        "done",
    ] {
        assert!(system.contains(needle), "system prompt lacks {needle:?}");
    }
    let briefing = &reqs[0].messages[0];
    assert_eq!(briefing.role, ChatRole::User);
    for needle in ["deploys", "How do deploys work?", "en"] {
        assert!(
            briefing.content.contains(needle),
            "briefing lacks {needle:?}"
        );
    }
    assert_eq!(reqs[0].messages.len(), 1);

    let shape: Vec<(ChatRole, &str)> = reqs[2]
        .messages
        .iter()
        .skip(1)
        .map(|m| (m.role, m.content.as_str()))
        .collect();
    assert_eq!(
        shape,
        vec![
            (ChatRole::Assistant, "m1"),
            (ChatRole::User, "r1"),
            (ChatRole::Assistant, "m2"),
            (ChatRole::User, "r2"),
        ]
    );
    assert_eq!(reqs[1].messages.len(), 3);
}
