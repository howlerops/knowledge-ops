#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The Resend sender, against a stub server on 127.0.0.1 only (spec 0208). Nothing here can
//! reach the network: the endpoint is the stub's.

use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use chrono::Duration;
use ko_auth::{Mail, MailError, Mailer, RecordingMailer, ResendMailer, Secret, sign_in_mail};
use serde_json::Value;

type Seen = Vec<(Option<String>, Value)>;

#[derive(Clone, Default)]
struct Stub {
    seen: Arc<Mutex<Seen>>,
    status: Arc<Mutex<u16>>,
}

async fn emails(
    State(stub): State<Stub>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    stub.seen.lock().unwrap().push((auth, body));
    let status = *stub.status.lock().unwrap();
    (
        StatusCode::from_u16(status).unwrap(),
        Json(serde_json::json!({ "id": "x" })),
    )
}

/// A redirect to a second stub path: the sender must not follow it.
async fn redirect() -> (StatusCode, [(&'static str, &'static str); 1]) {
    (StatusCode::TEMPORARY_REDIRECT, [("location", "/elsewhere")])
}

async fn serve(stub: Stub) -> String {
    let app = Router::new()
        .route("/emails", post(emails))
        .route("/moved", post(redirect))
        .route("/elsewhere", post(emails))
        .with_state(stub);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

fn mail() -> Mail {
    sign_in_mail(
        "lea@example.com",
        "https://ko.example.com/auth/magic/verify?token=abc",
        Duration::minutes(15),
    )
}

#[tokio::test]
async fn resend_posts_the_message_with_a_bearer_key() {
    let stub = Stub::default();
    *stub.status.lock().unwrap() = 200;
    let base = serve(stub.clone()).await;
    let mailer = ResendMailer::new(Secret::new("re_test_key"), "Ko <ko@example.com>")
        .unwrap()
        .with_endpoint(format!("{base}/emails"));
    mailer.send(mail()).await.unwrap();
    let seen = stub.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.as_deref(), Some("Bearer re_test_key"));
    let body = &seen[0].1;
    assert_eq!(body["from"], "Ko <ko@example.com>");
    assert_eq!(body["to"], serde_json::json!(["lea@example.com"]));
    assert_eq!(body["subject"], "Your sign-in link");
    assert!(
        body["text"]
            .as_str()
            .unwrap()
            .contains("/auth/magic/verify?token=abc")
    );
    assert!(body["html"].as_str().unwrap().contains("<a href="));
}

#[tokio::test]
async fn a_refusal_and_a_rate_limit_are_told_apart_and_carry_no_detail() {
    let stub = Stub::default();
    let base = serve(stub.clone()).await;
    let mailer = ResendMailer::new(Secret::new("re_test_key"), "ko@example.com")
        .unwrap()
        .with_endpoint(format!("{base}/emails"));
    *stub.status.lock().unwrap() = 422;
    let e = mailer.send(mail()).await.unwrap_err();
    assert_eq!(e, MailError::Refused);
    *stub.status.lock().unwrap() = 429;
    assert_eq!(
        mailer.send(mail()).await.unwrap_err(),
        MailError::RateLimited
    );
    // What an error prints holds nothing of the message, the key or the endpoint.
    for e in [
        MailError::Refused,
        MailError::RateLimited,
        MailError::Unreachable,
    ] {
        let text = format!("{e} {e:?}");
        for secret in ["re_test_key", "lea@example.com", "127.0.0.1", "token=abc"] {
            assert!(!text.contains(secret));
        }
    }
}

#[tokio::test]
async fn an_unreachable_provider_is_an_error_without_the_address_in_it() {
    // A port nothing listens on: bind, note the port, drop the listener.
    let port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let mailer = ResendMailer::new(Secret::new("re_test_key"), "ko@example.com")
        .unwrap()
        .with_endpoint(format!("http://127.0.0.1:{port}/emails"));
    let e = mailer.send(mail()).await.unwrap_err();
    assert_eq!(e, MailError::Unreachable);
    assert!(!format!("{e}").contains("127.0.0.1"));
}

#[tokio::test]
async fn a_redirect_is_not_followed_so_the_key_goes_nowhere_else() {
    let stub = Stub::default();
    *stub.status.lock().unwrap() = 200;
    let base = serve(stub.clone()).await;
    let mailer = ResendMailer::new(Secret::new("re_test_key"), "ko@example.com")
        .unwrap()
        .with_endpoint(format!("{base}/moved"));
    assert_eq!(mailer.send(mail()).await.unwrap_err(), MailError::Refused);
    assert!(stub.seen.lock().unwrap().is_empty());
}

#[test]
fn the_mail_is_one_sentence_a_link_an_expiry_and_a_warning() {
    let m = mail();
    assert!(m.text.contains("expires in 15 minutes"));
    assert!(
        m.text
            .contains("https://ko.example.com/auth/magic/verify?token=abc")
    );
    assert!(m.text.contains("If this was not you, ignore this email."));
    assert!(m.html.contains("If this was not you, ignore this email."));
    // No tracking: no images, no extra links.
    assert!(!m.html.contains("<img"));
    assert_eq!(m.html.matches("href=").count(), 1);
    // The link is escaped in the HTML part.
    let tricky = sign_in_mail(
        "a@example.com",
        "https://x.example/?a=1&b=\"2\"",
        Duration::minutes(30),
    );
    assert!(tricky.html.contains("a=1&amp;b=&quot;2&quot;"));
    assert!(tricky.text.contains("expires in 30 minutes"));
}

#[test]
fn debug_prints_nothing_of_a_mail_or_a_mailer() {
    let m = mail();
    assert_eq!(format!("{m:?}"), "Mail(..)");
    let r = ResendMailer::new(Secret::new("re_test_key"), "ko@example.com").unwrap();
    assert!(!format!("{r:?}").contains("re_test_key"));
}

#[tokio::test]
async fn the_recording_mailer_keeps_messages_and_the_failing_one_fails() {
    let rec = RecordingMailer::new();
    rec.send(mail()).await.unwrap();
    assert_eq!(rec.sent().len(), 1);
    let failing = RecordingMailer::failing();
    assert!(failing.send(mail()).await.is_err());
    assert!(failing.sent().is_empty());
}
