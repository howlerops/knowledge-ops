#![allow(clippy::unwrap_used)]
use ko_models::*;
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn completion(content: &str) -> serde_json::Value {
    json!({"model":"m-1","choices":[{"message":{"role":"assistant","content":content}}],
           "usage":{"prompt_tokens":4,"completion_tokens":6}})
}

#[tokio::test]
async fn openai_compat_request_shape() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer sk-abc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(completion("yo")))
        .mount(&server)
        .await;
    let m = OpenAiCompatChat::new(server.uri(), Some("sk-abc".into()), "m-1");
    let r = m
        .chat(
            ChatRequest::new(Purpose::Router, "hi")
                .with_system("sys")
                .with_max_tokens(9),
        )
        .await
        .unwrap();
    assert_eq!(r.text, "yo");
    assert_eq!(
        r.usage,
        Usage {
            input_tokens: 4,
            output_tokens: 6
        }
    );
    let b: serde_json::Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(b["model"], "m-1");
    assert_eq!(b["max_tokens"], 9);
    assert_eq!(
        b["messages"],
        json!([{"role":"system","content":"sys"},{"role":"user","content":"hi"}])
    );
    assert!(b.get("response_format").is_none());

    let server2 = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server2)
        .await;
    let m2 = OpenAiCompatChat::new(server2.uri(), None, "m-1");
    let e = m2
        .chat(ChatRequest::new(Purpose::Router, "hi"))
        .await
        .unwrap_err();
    assert!(matches!(e, ModelError::Status { status: 500, .. }));
}

#[tokio::test]
async fn openai_compat_structured_output() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(completion("{\"a\":1}")))
        .mount(&server)
        .await;
    let m = OpenAiCompatChat::new(server.uri(), None, "m-1").self_hosted(true);
    assert!(m.info().self_hosted);
    let schema = json!({"type":"object"});
    let r = m
        .chat(ChatRequest::new(Purpose::Extraction, "x").with_schema(schema.clone()))
        .await
        .unwrap();
    assert_eq!(r.text, "");
    assert_eq!(r.json, Some(json!({"a":1})));
    let b: serde_json::Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(b["response_format"]["type"], "json_schema");
    assert_eq!(b["response_format"]["json_schema"]["schema"], schema);

    let server2 = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(completion("not json")))
        .mount(&server2)
        .await;
    let m2 = OpenAiCompatChat::new(server2.uri(), None, "m-1");
    let e = m2
        .chat(ChatRequest::new(Purpose::Extraction, "x").with_schema(schema))
        .await
        .unwrap_err();
    assert!(matches!(e, ModelError::InvalidResponse(_)));
}

#[tokio::test]
async fn openai_compat_no_auth_header_without_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(completion("ok")))
        .mount(&server)
        .await;
    let m = OpenAiCompatChat::new(server.uri(), None, "m-1");
    m.chat(ChatRequest::new(Purpose::Summary, "x"))
        .await
        .unwrap();
    let got = &server.received_requests().await.unwrap()[0];
    assert!(got.headers.get("authorization").is_none());
}

#[tokio::test]
async fn openai_compat_embedder_roundtrip() {
    let server = MockServer::start().await;
    let reply = json!({"data":[
        {"index":1,"embedding":[0.0,1.0]},
        {"index":0,"embedding":[1.0,0.0]}]});
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .and(header("authorization", "Bearer k"))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .mount(&server)
        .await;
    let e = OpenAiCompatEmbedder::new(server.uri(), Some("k".into()), "emb", 2);
    assert_eq!(e.dimensions(), 2);
    let out = e.embed(&["a".to_string(), "b".to_string()]).await.unwrap();
    assert_eq!(out, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    let b: serde_json::Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(b["model"], "emb");
    assert_eq!(b["input"], json!(["a", "b"]));
    // wrong dimensionality is rejected
    let bad = OpenAiCompatEmbedder::new(server.uri(), Some("k".into()), "emb", 3);
    assert!(matches!(
        bad.embed(&["a".to_string(), "b".to_string()]).await,
        Err(ModelError::InvalidResponse(_))
    ));
}

#[tokio::test]
async fn thinking_is_sent_only_when_set() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(completion("yo")))
        .mount(&server)
        .await;
    for (set, want) in [
        (None, None),
        (Some(false), Some("disabled")),
        (Some(true), Some("enabled")),
    ] {
        let m = OpenAiCompatChat::new(server.uri(), None, "m-1").thinking(set);
        m.chat(ChatRequest::new(Purpose::Router, "hi"))
            .await
            .unwrap();
        let reqs = server.received_requests().await.unwrap();
        let b: serde_json::Value = serde_json::from_slice(&reqs[reqs.len() - 1].body).unwrap();
        assert_eq!(b["thinking"]["type"].as_str(), want);
    }
}
