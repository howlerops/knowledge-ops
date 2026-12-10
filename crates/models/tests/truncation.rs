#![allow(clippy::unwrap_used)]
//! A reply cut off by the output limit is `ModelError::Truncated`, never partial text or a
//! later "invalid JSON", and is never retried.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ko_models::*;
use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn schema() -> serde_json::Value {
    json!({"type":"object","properties":{"a":{"type":"integer"}},"required":["a"]})
}

fn assert_truncated(e: ModelError, purpose: Purpose, max: u32) {
    match e {
        ModelError::Truncated {
            purpose: p,
            max_tokens,
        } => {
            assert_eq!(p, purpose);
            assert_eq!(max_tokens, max);
        }
        other => panic!("expected Truncated, got {other:?}"),
    }
}

#[tokio::test]
async fn openai_length_finish_is_truncated_even_with_cut_off_json() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model": "m",
            "choices": [{"finish_reason": "length",
                         "message": {"role": "assistant", "content": "{\"a\": [1, 2"}}],
            "usage": {"prompt_tokens": 4, "completion_tokens": 50}
        })))
        .mount(&server)
        .await;
    let m = OpenAiCompatChat::new(server.uri(), None, "m");
    let e = m
        .chat(
            ChatRequest::new(Purpose::Extraction, "x")
                .with_schema(schema())
                .with_max_tokens(50),
        )
        .await
        .unwrap_err();
    assert_truncated(e, Purpose::Extraction, 50);
    // Plain text is not handed back half-finished either.
    let e = m
        .chat(ChatRequest::new(Purpose::Summary, "x").with_max_tokens(7))
        .await
        .unwrap_err();
    assert_truncated(e, Purpose::Summary, 7);
}

#[tokio::test]
async fn openai_stop_finish_is_a_normal_reply() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model": "m",
            "choices": [{"finish_reason": "stop",
                         "message": {"role": "assistant", "content": "done"}}],
        })))
        .mount(&server)
        .await;
    let m = OpenAiCompatChat::new(server.uri(), None, "m");
    let r = m.chat(ChatRequest::new(Purpose::Summary, "x")).await;
    assert_eq!(r.unwrap().text, "done");
}

#[tokio::test]
async fn anthropic_max_tokens_stop_is_truncated() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model": "claude-x",
            "stop_reason": "max_tokens",
            "content": [{"type": "tool_use", "id": "t", "name": "respond", "input": {}}],
            "usage": {"input_tokens": 1, "output_tokens": 9}
        })))
        .mount(&server)
        .await;
    let m = AnthropicChat::new("sk", "claude-x").with_base_url(server.uri());
    let e = m
        .chat(
            ChatRequest::new(Purpose::Extraction, "x")
                .with_schema(schema())
                .with_max_tokens(9),
        )
        .await
        .unwrap_err();
    assert_truncated(e, Purpose::Extraction, 9);
    let e = m
        .chat(ChatRequest::new(Purpose::Answer, "x").with_max_tokens(3))
        .await
        .unwrap_err();
    assert_truncated(e, Purpose::Answer, 3);
}

#[tokio::test]
async fn anthropic_end_turn_is_a_normal_reply() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model": "claude-x",
            "stop_reason": "end_turn",
            "content": [{"type": "text", "text": "hi"}],
        })))
        .mount(&server)
        .await;
    let m = AnthropicChat::new("sk", "claude-x").with_base_url(server.uri());
    let r = m.chat(ChatRequest::new(Purpose::Answer, "x")).await;
    assert_eq!(r.unwrap().text, "hi");
}

#[tokio::test]
async fn mock_can_script_truncation() {
    let mock = MockChat::new();
    mock.push_truncated().push_text("ok");
    let e = mock
        .chat(ChatRequest::new(Purpose::Extraction, "x").with_max_tokens(11))
        .await
        .unwrap_err();
    assert_truncated(e, Purpose::Extraction, 11);
    assert_eq!(
        mock.chat(ChatRequest::new(Purpose::Extraction, "x"))
            .await
            .unwrap()
            .text,
        "ok"
    );
}

#[tokio::test]
async fn resilient_chat_does_not_retry_truncation() {
    let mock = Arc::new(MockChat::new());
    mock.push_truncated().push_text("never reached");
    let sleeps: Arc<Mutex<Vec<Duration>>> = Arc::default();
    let log = sleeps.clone();
    let chat = ResilientChat::new(mock.clone(), RetryPolicy::default())
        .with_seed(1)
        .with_sleeper(Arc::new(move |d| {
            log.lock().unwrap().push(d);
            Box::pin(async {})
        }));
    let e = chat
        .chat(ChatRequest::new(Purpose::Extraction, "x").with_max_tokens(20))
        .await
        .unwrap_err();
    assert_truncated(e, Purpose::Extraction, 20);
    assert_eq!(mock.requests().len(), 1, "one attempt only");
    assert!(sleeps.lock().unwrap().is_empty());
}
