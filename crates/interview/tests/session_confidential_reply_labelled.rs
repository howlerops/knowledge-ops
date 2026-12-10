#![allow(clippy::unwrap_used)]
mod common;

use common::*;

#[tokio::test]
async fn session_confidential_reply_labelled() {
    let s = sx().await;
    let (id, _) = s.scheduled(&["team-x"]).await;
    let ctx = s.env.ctx(s.alice);
    say(&s.mock, "m1", false);
    say(&s.mock, "m2", false);
    say(&s.mock, "m3", false);
    s.sessions.start(&ctx, id, false, ts()).await.unwrap();
    s.sessions
        .reply(&ctx, id, "open answer", "en", false, ts())
        .await
        .unwrap();
    s.sessions
        .reply(&ctx, id, "SECRET answer", "en", true, ts())
        .await
        .unwrap();

    let sources = s.sources().await;
    assert_eq!(sources.len(), 2);
    let open = sources.iter().find(|x| matches!(&x.value.content, ko_kernel::SourceContent::Inline { text, .. } if text == "open answer")).unwrap();
    let secret = sources.iter().find(|x| matches!(&x.value.content, ko_kernel::SourceContent::Inline { text, .. } if text == "SECRET answer")).unwrap();
    assert_eq!(open.labels, labels(&["team-x"]));
    assert_eq!(secret.labels, labels(&["team-x", "confidential"]));

    // The confidential text never leaks into the (less restricted) interview node.
    let view = s
        .env
        .graph
        .view(&s.env.sys(), &ko_store::Ref::main())
        .await
        .unwrap();
    let node = view.node(id.into()).await.unwrap().unwrap();
    assert!(
        !serde_json::to_string(&node.props)
            .unwrap()
            .contains("SECRET")
    );
    assert!(!node.labels.contains(&label("confidential")));
}
