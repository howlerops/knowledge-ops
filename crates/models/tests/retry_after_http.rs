//! The HTTP clients surface a provider's `Retry-After` on a 429 (spec 0058).
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use ko_models::*;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn error_of(template: ResponseTemplate) -> ModelError {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(template)
        .mount(&server)
        .await;
    OpenAiCompatChat::new(server.uri(), None, "m-1")
        .chat(ChatRequest::new(Purpose::Router, "hi"))
        .await
        .unwrap_err()
}

#[tokio::test]
async fn retry_after_seconds_is_surfaced() {
    let e = error_of(
        ResponseTemplate::new(429)
            .insert_header("retry-after", "7")
            .set_body_string("limit"),
    )
    .await;
    assert!(matches!(e, ModelError::Status { status: 429, .. }));
    assert_eq!(e.retry_after(), Some(Duration::from_secs(7)));
}

#[tokio::test]
async fn without_the_header_there_is_none() {
    let e = error_of(ResponseTemplate::new(429).set_body_string("limit")).await;
    assert_eq!(e.retry_after(), None);
    match e {
        ModelError::Status { body, .. } => assert_eq!(body, "limit"),
        other => panic!("{other:?}"),
    }
    // A date is not understood and reads as absent.
    let e = error_of(
        ResponseTemplate::new(429).insert_header("retry-after", "Wed, 21 Oct 2026 07:28:00 GMT"),
    )
    .await;
    assert_eq!(e.retry_after(), None);
}
