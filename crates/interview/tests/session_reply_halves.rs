#![allow(clippy::unwrap_used)]
//! Spec 0073: a reply is two halves, `store_reply` and `next_message`.
mod common;

use common::*;
use ko_kernel::*;
use ko_store::Ref;
use serde_json::Value;

async fn transcript(s: &Sx, id: InterviewId) -> Vec<Value> {
    let view = s.env.graph.view(&s.env.sys(), &Ref::main()).await.unwrap();
    let node = view.node(id.into()).await.unwrap().unwrap();
    node.props["transcript"].as_array().unwrap().clone()
}

fn speakers(t: &[Value]) -> Vec<&str> {
    t.iter().map(|e| e["speaker"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn store_reply_makes_no_model_call() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    let ctx = s.env.ctx(s.alice);
    say(&s.mock, "How do deploys work?", false);
    s.sessions.start(&ctx, id, false, ts()).await.unwrap();
    let calls = s.mock.requests().len();

    let source = s
        .sessions
        .store_reply(&ctx, id, "We deploy on Fridays.", "en", false, ts())
        .await
        .unwrap();
    assert_eq!(s.mock.requests().len(), calls, "no model call");
    let t = transcript(&s, id).await;
    assert_eq!(speakers(&t), ["interviewer", "interviewee"]);
    assert_eq!(t[1]["source"], source.to_string());
    assert_eq!(s.sources().await.len(), 1);
}

#[tokio::test]
async fn reply_is_store_reply_then_next_message() {
    // Two interviews with the same topic and words: one by `reply`, one by the halves.
    let s = sx().await;
    let (a, _) = s.scheduled(&[]).await;
    let (b, _) = s.scheduled(&[]).await;
    let ctx = s.env.ctx(s.alice);
    say(&s.mock, "Q1", false);
    s.sessions.start(&ctx, a, false, ts()).await.unwrap();
    say(&s.mock, "Q1", false);
    s.sessions.start(&ctx, b, false, ts()).await.unwrap();

    say(&s.mock, "Q2", true);
    let whole = s
        .sessions
        .reply(&ctx, a, "We deploy on Fridays.", "en", false, ts())
        .await
        .unwrap();
    say(&s.mock, "Q2", true);
    let source = s
        .sessions
        .store_reply(&ctx, b, "We deploy on Fridays.", "en", false, ts())
        .await
        .unwrap();
    let halves = s
        .sessions
        .next_message(&ctx, b, source, ts())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(whole, halves);

    let reqs = s.mock.requests();
    let (ra, rb) = (&reqs[reqs.len() - 2], &reqs[reqs.len() - 1]);
    assert_eq!(ra, rb, "the same request");
    let ta = transcript(&s, a).await;
    let tb = transcript(&s, b).await;
    assert_eq!(speakers(&ta), speakers(&tb));
    assert_eq!(ta[2], tb[2]);
    assert_eq!(ta[2]["text"], "Q2");
    assert_eq!(ta[2]["done"], true);
}

#[tokio::test]
async fn a_retried_next_message_does_not_duplicate() {
    let s = sx().await;
    let (id, _) = s.scheduled(&[]).await;
    let ctx = s.env.ctx(s.alice);
    say(&s.mock, "Q1", false);
    s.sessions.start(&ctx, id, false, ts()).await.unwrap();
    let source = s
        .sessions
        .store_reply(&ctx, id, "We deploy on Fridays.", "en", false, ts())
        .await
        .unwrap();

    // The model fails: the reply stays, nothing else is stored.
    s.mock.push_error("model down");
    assert!(
        s.sessions
            .next_message(&ctx, id, source, ts())
            .await
            .is_err()
    );
    assert_eq!(
        speakers(&transcript(&s, id).await),
        ["interviewer", "interviewee"]
    );
    assert_eq!(s.sources().await.len(), 1);

    // The retry answers; a second retry asks nothing and stores nothing.
    say(&s.mock, "Q2", false);
    let turn = s.sessions.next_message(&ctx, id, source, ts()).await;
    assert_eq!(turn.unwrap().unwrap().interviewer, "Q2");
    let calls = s.mock.requests().len();
    let again = s.sessions.next_message(&ctx, id, source, ts()).await;
    assert_eq!(again.unwrap(), None);
    assert_eq!(s.mock.requests().len(), calls, "no model call");
    assert_eq!(
        speakers(&transcript(&s, id).await),
        ["interviewer", "interviewee", "interviewer"]
    );
    assert_eq!(s.sources().await.len(), 1);
}
