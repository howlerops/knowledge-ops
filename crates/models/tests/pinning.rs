//! Spec 0071: a pinned call dials the given address, follows no redirect and keeps its client
//! while the address is unchanged; the platform's own calls build nothing extra.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;

use ko_models::{ChatModel, ChatRequest, ModelError, OpenAiCompatChat, Purpose};
use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn req() -> ChatRequest {
    ChatRequest::new(Purpose::Answer, "hello")
}

fn answer() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1},
        "model": "m",
    }))
}

fn addr_of(server: &MockServer) -> SocketAddr {
    *server.address()
}

#[tokio::test]
async fn the_platform_provider_makes_no_extra_lookup() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(answer())
        .expect(2)
        .mount(&server)
        .await;
    let chat = OpenAiCompatChat::new(server.uri(), None, "m");
    chat.chat(req()).await.unwrap();
    chat.chat(req()).await.unwrap();
    // `chat` uses the one client built with the provider; no per-call client, no pin.
    assert_eq!(chat.pinned_client_count(), 0);
}

#[tokio::test]
async fn a_pinned_call_dials_the_given_address_for_a_name_that_does_not_resolve() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(answer())
        .expect(2)
        .mount(&server)
        .await;
    let a = addr_of(&server);
    // The name has no DNS entry anywhere: only the pin can make this reach the server.
    let base = format!("http://pinned-model.invalid:{}", a.port());
    let chat = OpenAiCompatChat::new(base, None, "m");
    assert_eq!(chat.chat_pinned(req(), &[a]).await.unwrap().text, "hi");
    assert_eq!(chat.chat_pinned(req(), &[a]).await.unwrap().text, "hi");
    // The same address set reuses its client.
    assert_eq!(chat.pinned_client_count(), 1);
    // The unpinned path cannot reach the name.
    assert!(chat.chat(req()).await.is_err());
}

#[tokio::test]
async fn a_pinned_call_follows_no_redirect() {
    let target = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(answer())
        .expect(0)
        .mount(&target)
        .await;
    let first = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(307).insert_header("location", format!("{}/x", target.uri())),
        )
        .expect(1)
        .mount(&first)
        .await;
    let chat = OpenAiCompatChat::new(first.uri(), None, "m");
    let err = chat
        .chat_pinned(req(), &[addr_of(&first)])
        .await
        .unwrap_err();
    assert!(matches!(err, ModelError::NotPermitted(_)), "{err}");
}
