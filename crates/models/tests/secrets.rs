#![allow(clippy::unwrap_used)]
use ko_models::*;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "sk-super-secret-123";

#[tokio::test]
async fn api_key_not_in_debug_or_errors() {
    let a = AnthropicChat::new(KEY, "m");
    let o = OpenAiCompatChat::new("http://x", Some(KEY.into()), "m");
    let e = OpenAiCompatEmbedder::new("http://x", Some(KEY.into()), "m", 2);
    for d in [
        format!("{a:?}"),
        format!("{o:?}"),
        format!("{e:?}"),
        format!("{a:#?}"),
    ] {
        assert!(!d.contains(KEY), "{d}");
    }

    // server that echoes the key in its error body
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_string(format!("bad key {KEY}")))
        .mount(&server)
        .await;
    let a = AnthropicChat::new(KEY, "m").with_base_url(server.uri());
    let err = a
        .chat(ChatRequest::new(Purpose::Answer, "x"))
        .await
        .unwrap_err();
    assert!(!format!("{err} {err:?}").contains(KEY));
    let o = OpenAiCompatChat::new(server.uri(), Some(KEY.into()), "m");
    let err = o
        .chat(ChatRequest::new(Purpose::Answer, "x"))
        .await
        .unwrap_err();
    assert!(!format!("{err} {err:?}").contains(KEY));

    // connection failure
    let a = AnthropicChat::new(KEY, "m").with_base_url("http://127.0.0.1:1");
    let err = a
        .chat(ChatRequest::new(Purpose::Answer, "x"))
        .await
        .unwrap_err();
    assert!(matches!(err, ModelError::Http(_)));
    assert!(!format!("{err} {err:?}").contains(KEY));
}
