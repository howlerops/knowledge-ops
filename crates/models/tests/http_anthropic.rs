#![allow(clippy::unwrap_used)]
use ko_models::*;
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn ok_text() -> serde_json::Value {
    json!({"model":"claude-x","content":[{"type":"text","text":"hel"},{"type":"text","text":"lo"}],
           "usage":{"input_tokens":7,"output_tokens":3}})
}

#[tokio::test]
async fn anthropic_request_shape_and_text_reply() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", "sk-test"))
        .and(header("anthropic-version", "2023-06-01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ok_text()))
        .mount(&server)
        .await;
    let m = AnthropicChat::new("sk-test", "claude-x").with_base_url(server.uri());
    let mut req = ChatRequest::new(Purpose::Answer, "hi")
        .with_system("be brief")
        .with_max_tokens(55);
    req.temperature = Some(0.5);
    let r = m.chat(req).await.unwrap();
    assert_eq!(r.text, "hello");
    assert!(r.json.is_none());
    assert_eq!(
        r.usage,
        Usage {
            input_tokens: 7,
            output_tokens: 3
        }
    );
    let got = &server.received_requests().await.unwrap()[0];
    let b: serde_json::Value = serde_json::from_slice(&got.body).unwrap();
    assert_eq!(b["model"], "claude-x");
    assert_eq!(b["system"], "be brief");
    assert_eq!(b["max_tokens"], 55);
    assert_eq!(b["temperature"], 0.5);
    assert_eq!(b["messages"], json!([{"role":"user","content":"hi"}]));
    assert!(b.get("tools").is_none());
}

#[tokio::test]
async fn anthropic_structured_output_via_tool() {
    let server = MockServer::start().await;
    let reply = json!({"model":"claude-x","content":[
        {"type":"tool_use","id":"t1","name":"respond","input":{"n":3}}],
        "usage":{"input_tokens":1,"output_tokens":2}});
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .mount(&server)
        .await;
    let m = AnthropicChat::new("k", "claude-x").with_base_url(server.uri());
    let schema = json!({"type":"object","properties":{"n":{"type":"integer"}}});
    let r = m
        .chat(ChatRequest::new(Purpose::Extraction, "x").with_schema(schema.clone()))
        .await
        .unwrap();
    assert_eq!(r.text, "");
    assert_eq!(r.json, Some(json!({"n":3})));
    let got = &server.received_requests().await.unwrap()[0];
    let b: serde_json::Value = serde_json::from_slice(&got.body).unwrap();
    assert_eq!(b["tools"][0]["input_schema"], schema);
    assert_eq!(b["tool_choice"]["type"], "tool");
    assert_eq!(b["tool_choice"]["name"], b["tools"][0]["name"]);

    // reply without a tool_use block is invalid
    let server2 = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ok_text()))
        .mount(&server2)
        .await;
    let m2 = AnthropicChat::new("k", "claude-x").with_base_url(server2.uri());
    let e = m2
        .chat(ChatRequest::new(Purpose::Extraction, "x").with_schema(schema))
        .await
        .unwrap_err();
    assert!(matches!(e, ModelError::InvalidResponse(_)));
}

#[tokio::test]
async fn anthropic_error_status() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).set_body_string("slow down"))
        .mount(&server)
        .await;
    let m = AnthropicChat::new("k", "claude-x").with_base_url(server.uri());
    match m
        .chat(ChatRequest::new(Purpose::Summary, "x"))
        .await
        .unwrap_err()
    {
        ModelError::Status { status, body } => {
            assert_eq!(status, 429);
            assert_eq!(body, "slow down");
        }
        other => panic!("unexpected {other:?}"),
    }
}
