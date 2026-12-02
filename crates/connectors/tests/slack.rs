#![allow(clippy::unwrap_used)]
use ko_connectors::slack::{SlackChannel, SlackConnector};
use ko_connectors::{Connector, ConnectorError};
use ko_kernel::SourceKind;
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "xoxb-secret-token";

fn chan(id: &str, name: &str, private: bool) -> SlackChannel {
    SlackChannel {
        id: id.to_owned(),
        name: name.to_owned(),
        private,
    }
}

fn slack(server: &MockServer, channels: Vec<SlackChannel>) -> SlackConnector {
    SlackConnector::new(TOKEN, channels).with_base_url(server.uri())
}

fn msg(ts: &str, text: &str, user: &str) -> Value {
    json!({"type": "message", "ts": ts, "text": text, "user": user})
}

/// A pull cursor as the sync engine stores it.
fn cursor(channel: usize, oldest: &[(&str, &str)], page: Option<&str>) -> String {
    let oldest: serde_json::Map<String, Value> = oldest
        .iter()
        .map(|(k, v)| ((*k).to_owned(), json!(v)))
        .collect();
    json!({"channel": channel, "oldest": oldest, "page": page, "newest": null}).to_string()
}

fn parse(c: &Option<String>) -> Value {
    serde_json::from_str(c.as_deref().unwrap()).unwrap()
}

fn ids(items: &[ko_connectors::ExternalItem]) -> Vec<&str> {
    items.iter().map(|i| i.external_id.as_str()).collect()
}

async fn count(server: &MockServer, p: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == p)
        .count()
}

async fn status_server(status: u16, headers: &[(&str, &str)], body: &str) -> MockServer {
    let server = MockServer::start().await;
    let mut t = ResponseTemplate::new(status).set_body_string(body);
    for (k, v) in headers {
        t = t.insert_header(*k, *v);
    }
    Mock::given(method("GET"))
        .respond_with(t)
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn slack_request_shape_and_mapping() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/conversations.history"))
        .and(query_param("channel", "C1"))
        .and(query_param("limit", "200"))
        .and(query_param("inclusive", "false"))
        .and(query_param("oldest", "1700000000.000100"))
        .and(query_param_is_missing("cursor"))
        .and(header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "messages": [
                msg("1700000300.000001", "third", "U2"),
                {"type": "message", "subtype": "channel_join", "ts": "1700000250.000000",
                 "text": "joined", "user": "U3"},
                msg("1700000200.000000", "   ", "U1"),
                {"type": "message", "subtype": "thread_broadcast", "ts": "1700000150.000000",
                 "text": "reply", "user": "U1"},
                msg("1700000100.000002", "first", "U1"),
            ],
            "has_more": false
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/users.info"))
        .and(query_param("user", "U1"))
        .and(header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"ok": true, "user": {"profile": {"email": "ada@example.com"}}}),
            ),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/users.info"))
        .and(query_param("user", "U2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"ok": true, "user": {"profile": {}}})),
        )
        .mount(&server)
        .await;

    let c = slack(&server, vec![chan("C1", "general", false)]);
    assert_eq!(c.name(), "slack");
    let page = c
        .pull(Some(&cursor(0, &[("C1", "1700000000.000100")], None)))
        .await
        .unwrap();

    // oldest first; join and empty-text messages dropped
    assert_eq!(
        ids(&page.items),
        [
            "C1:1700000100.000002",
            "C1:1700000150.000000",
            "C1:1700000300.000001"
        ]
    );
    let first = &page.items[0];
    assert_eq!(first.kind, SourceKind::Message);
    assert_eq!(first.title.as_deref(), Some("#general"));
    assert_eq!(first.text, "first");
    assert_eq!(first.uri, None);
    assert_eq!(first.container.as_deref(), Some("general"));
    assert_eq!(first.author_email.as_deref(), Some("ada@example.com"));
    assert_eq!(first.language, "und");
    assert_eq!(first.updated_at.timestamp(), 1_700_000_100);
    assert!(!first.restricted && !first.deleted);
    assert_eq!(page.items[1].text, "reply");
    assert_eq!(page.items[2].author_email, None);

    // U1 authored two messages but was looked up once; U3 was never looked up
    assert_eq!(count(&server, "/users.info").await, 2);

    // single channel, no more pages: done, watermark moved to the newest ts
    assert!(page.done);
    let next = parse(&page.next_cursor);
    assert_eq!(next["channel"], json!(1));
    assert_eq!(next["oldest"]["C1"], json!("1700000300.000001"));
    assert_eq!(next["page"], Value::Null);
}

#[tokio::test]
async fn slack_pagination_and_cursor() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/conversations.history"))
        .and(query_param("oldest", "1700000100.000000"))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "messages": [msg("1700000500.000000", "five", "U1"), msg("1700000400.000000", "four", "U1")],
            "has_more": true,
            "response_metadata": {"next_cursor": "bmV4dA=="}
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/conversations.history"))
        .and(query_param("oldest", "1700000100.000000"))
        .and(query_param("cursor", "bmV4dA=="))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "messages": [msg("1700000300.000000", "three", "U1")],
            "has_more": false,
            "response_metadata": {"next_cursor": ""}
        })))
        .mount(&server)
        .await;

    let c = slack(&server, vec![chan("C1", "general", true)]);
    let p1 = c
        .pull(Some(&cursor(0, &[("C1", "1700000100.000000")], None)))
        .await
        .unwrap();
    assert!(!p1.done);
    assert_eq!(
        ids(&p1.items),
        ["C1:1700000400.000000", "C1:1700000500.000000"]
    );
    assert!(p1.items.iter().all(|i| i.restricted));
    // mid-pass: watermark untouched, page cursor and running newest carried
    let c1 = parse(&p1.next_cursor);
    assert_eq!(c1["channel"], json!(0));
    assert_eq!(c1["page"], json!("bmV4dA=="));
    assert_eq!(c1["oldest"]["C1"], json!("1700000100.000000"));
    assert_eq!(c1["newest"], json!("1700000500.000000"));

    let p2 = c.pull(p1.next_cursor.as_deref()).await.unwrap();
    assert!(p2.done);
    assert_eq!(ids(&p2.items), ["C1:1700000300.000000"]);
    // the pass's newest ts (from the first page) becomes the watermark, not the last page's
    let c2 = parse(&p2.next_cursor);
    assert_eq!(c2["channel"], json!(1));
    assert_eq!(c2["oldest"]["C1"], json!("1700000500.000000"));
    assert_eq!(c2["page"], Value::Null);

    // has_more without a cursor is refused rather than silently skipping older messages
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/conversations.history"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "messages": [msg("1700000500.000000", "five", "U1")], "has_more": true
        })))
        .mount(&server)
        .await;
    let e = slack(&server, vec![chan("C1", "general", false)])
        .pull(None)
        .await
        .unwrap_err();
    assert!(matches!(e, ConnectorError::InvalidResponse(_)));
}

#[tokio::test]
async fn slack_walks_channels_and_resumes_per_channel() {
    let server = MockServer::start().await;
    // first pass, channel C1 (no watermark yet)
    Mock::given(method("GET"))
        .and(path("/conversations.history"))
        .and(query_param("channel", "C1"))
        .and(query_param_is_missing("oldest"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "messages": [msg("1700000200.000000", "a", "U1")], "has_more": false
        })))
        .mount(&server)
        .await;
    // first pass, channel C2 (no watermark yet)
    Mock::given(method("GET"))
        .and(path("/conversations.history"))
        .and(query_param("channel", "C2"))
        .and(query_param_is_missing("oldest"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "messages": [msg("1700000100.000000", "b", "U1")], "has_more": false
        })))
        .mount(&server)
        .await;
    // second pass, C1 resumes after its own watermark
    Mock::given(method("GET"))
        .and(path("/conversations.history"))
        .and(query_param("channel", "C1"))
        .and(query_param("oldest", "1700000200.000000"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "messages": [msg("1700000260.000000", "a2", "U1")], "has_more": false
        })))
        .mount(&server)
        .await;
    // second pass, C2 resumes after its own watermark
    Mock::given(method("GET"))
        .and(path("/conversations.history"))
        .and(query_param("channel", "C2"))
        .and(query_param("oldest", "1700000100.000000"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"ok": true, "messages": [], "has_more": false})),
        )
        .mount(&server)
        .await;

    let c = slack(
        &server,
        vec![chan("C1", "general", false), chan("C2", "random", true)],
    );

    let p1 = c.pull(None).await.unwrap();
    assert!(!p1.done);
    assert_eq!(ids(&p1.items), ["C1:1700000200.000000"]);
    let c1 = p1.next_cursor.clone();

    let p2 = c.pull(c1.as_deref()).await.unwrap();
    assert!(p2.done);
    assert_eq!(ids(&p2.items), ["C2:1700000100.000000"]);
    assert_eq!(p2.items[0].title.as_deref(), Some("#random"));
    assert_eq!(p2.items[0].container.as_deref(), Some("random"));
    assert!(p2.items[0].restricted);
    let c2 = p2.next_cursor.clone();
    assert_eq!(parse(&c2)["oldest"]["C1"], json!("1700000200.000000"));
    assert_eq!(parse(&c2)["oldest"]["C2"], json!("1700000100.000000"));

    // the next run starts a new pass at the first channel, from C1's watermark
    let p3 = c.pull(c2.as_deref()).await.unwrap();
    assert!(!p3.done);
    assert_eq!(ids(&p3.items), ["C1:1700000260.000000"]);

    let p4 = c.pull(p3.next_cursor.as_deref()).await.unwrap();
    assert!(p4.done && p4.items.is_empty());
    assert_eq!(
        parse(&p4.next_cursor)["oldest"]["C1"],
        json!("1700000260.000000")
    );
}

#[tokio::test]
async fn slack_rate_limit_and_errors() {
    let one = |s: &MockServer| slack(s, vec![chan("C1", "general", false)]);

    let s = status_server(429, &[("retry-after", "30")], "").await;
    assert!(matches!(
        one(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: Some(30)
        }
    ));
    let s = status_server(429, &[], "").await;
    assert!(matches!(
        one(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: None
        }
    ));
    // Slack's in-body rate limit signal
    let s = status_server(200, &[], r#"{"ok":false,"error":"ratelimited"}"#).await;
    assert!(matches!(
        one(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: None
        }
    ));
    let s = status_server(
        200,
        &[("retry-after", "7")],
        r#"{"ok":false,"error":"ratelimited"}"#,
    )
    .await;
    assert!(matches!(
        one(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: Some(7)
        }
    ));
    // ok:false with another error code is a status error carrying that code
    let s = status_server(200, &[], r#"{"ok":false,"error":"channel_not_found"}"#).await;
    match one(&s).pull(None).await.unwrap_err() {
        ConnectorError::Status { status, body } => {
            assert_eq!(status, 200);
            assert_eq!(body, "channel_not_found");
        }
        e => panic!("unexpected {e:?}"),
    }
    let s = status_server(500, &[], "oops").await;
    assert!(matches!(
        one(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 500, .. }
    ));
    // 2xx that is not JSON
    let s = status_server(200, &[], "<html>nope</html>").await;
    assert!(matches!(
        one(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    // ok:true without a message list
    let s = status_server(200, &[], r#"{"ok":true}"#).await;
    assert!(matches!(
        one(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    // a malformed ts is refused rather than skipped
    let s = status_server(
        200,
        &[],
        r#"{"ok":true,"messages":[{"ts":"soon","text":"x"}],"has_more":false}"#,
    )
    .await;
    assert!(matches!(
        one(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
}

#[tokio::test]
async fn slack_secret_not_leaked() {
    let c = SlackConnector::new(TOKEN, vec![chan("C1", "general", false)])
        .with_base_url("http://127.0.0.1:9");
    assert!(!format!("{c:?}").contains(TOKEN));
    assert!(format!("{c:?}").contains("C1"));

    // connection refused
    let e = c.pull(None).await.unwrap_err();
    assert!(matches!(e, ConnectorError::Http(_)));
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(!e.to_string().contains(TOKEN));

    // HTTP error bodies that echo the token
    let s = status_server(500, &[], &format!("upstream saw {TOKEN}")).await;
    let e = slack(&s, vec![chan("C1", "general", false)])
        .pull(None)
        .await
        .unwrap_err();
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(e.to_string().contains("[redacted]"));

    // ok:false error echoing the token
    let s = status_server(
        200,
        &[],
        &format!(r#"{{"ok":false,"error":"invalid_auth {TOKEN}"}}"#),
    )
    .await;
    let e = slack(&s, vec![chan("C1", "general", false)])
        .pull(None)
        .await
        .unwrap_err();
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(!e.to_string().contains(TOKEN));

    // invalid JSON echoing the token
    let s = status_server(200, &[], &format!("{TOKEN} not json")).await;
    let e = slack(&s, vec![chan("C1", "general", false)])
        .pull(None)
        .await
        .unwrap_err();
    assert!(!format!("{e:?}").contains(TOKEN));

    // a failed author lookup gives no email and leaks nothing into the page
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/conversations.history"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "messages": [msg("1700000100.000000", "hi", "U1")], "has_more": false
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/users.info"))
        .respond_with(ResponseTemplate::new(500).set_body_string(format!("denied {TOKEN}")))
        .mount(&server)
        .await;
    let page = slack(&server, vec![chan("C1", "general", false)])
        .pull(None)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].author_email, None);
    assert!(!format!("{page:?}").contains(TOKEN));
}
