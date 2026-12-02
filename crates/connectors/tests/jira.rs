#![allow(clippy::unwrap_used)]
use ko_connectors::jira::JiraConnector;
use ko_connectors::*;
use ko_kernel::SourceKind;
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const EMAIL: &str = "jane@example.com";
const TOKEN: &str = "tok_secret";
// base64("jane@example.com:tok_secret")
const ENCODED: &str = "amFuZUBleGFtcGxlLmNvbTp0b2tfc2VjcmV0";

fn jira(server: &MockServer) -> JiraConnector {
    JiraConnector::new(server.uri(), EMAIL, TOKEN)
}

fn issue(key: &str, updated: &str, summary: &str, description: Value, reporter: Value) -> Value {
    json!({
        "key": key,
        "fields": {
            "summary": summary,
            "description": description,
            "updated": updated,
            "reporter": reporter,
            "project": {"key": key.split('-').next().unwrap()},
        }
    })
}

fn adf(text: &str) -> Value {
    json!({"type": "doc", "version": 1, "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": text}]}
    ]})
}

fn reporter(email: &str) -> Value {
    json!({"accountId": "abc", "emailAddress": email})
}

/// A server whose search endpoint answers `body` for any request.
async fn search_server(body: Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/rest/api/3/search/jql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    server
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
async fn jira_request_shape_and_mapping() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/rest/api/3/search/jql"))
        .and(query_param(
            "jql",
            "project = \"OPS\" AND updated >= \"2024-05-01 10:20\" ORDER BY updated ASC",
        ))
        .and(query_param("maxResults", "50"))
        .and(query_param(
            "fields",
            "summary,description,updated,reporter,project",
        ))
        .and(header("authorization", format!("Basic {ENCODED}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "issues": [
                issue("OPS-2", "2024-05-02T10:00:00.000+0000", "Second", Value::Null,
                      reporter("bob@example.com")),
                issue("OPS-1", "2024-05-01T10:30:00.000+0000", "First",
                      adf("Body text"), Value::Null),
            ],
            "isLast": true
        })))
        .mount(&server)
        .await;

    let c = jira(&server).project("OPS");
    assert_eq!(c.name(), "jira");
    let page = c
        .pull(Some(
            r#"{"since":"2024-05-01T10:20:00.000Z","page":null,"max":null}"#,
        ))
        .await
        .unwrap();
    assert!(page.done);
    assert_eq!(page.items.len(), 2);
    // oldest first, even though the reply was newest first
    let ids: Vec<_> = page.items.iter().map(|i| i.external_id.as_str()).collect();
    assert_eq!(ids, ["OPS-1", "OPS-2"]);

    let first = &page.items[0];
    assert_eq!(first.kind, SourceKind::Issue);
    assert_eq!(first.title.as_deref(), Some("First"));
    assert_eq!(first.text, "First\n\nBody text");
    assert_eq!(
        first.uri.as_deref(),
        Some(format!("{}/browse/OPS-1", server.uri()).as_str())
    );
    assert_eq!(first.container.as_deref(), Some("OPS"));
    assert_eq!(first.author_email, None);
    assert_eq!(first.language, "und");
    assert!(!first.restricted && !first.deleted);
    assert_eq!(first.updated_at.to_rfc3339(), "2024-05-01T10:30:00+00:00");

    let second = &page.items[1];
    assert_eq!(second.text, "Second");
    assert_eq!(second.author_email.as_deref(), Some("bob@example.com"));

    // restricted flag and first run without a watermark: no updated clause
    let server = search_server(json!({"issues": [], "isLast": true})).await;
    let page = JiraConnector::new(server.uri(), EMAIL, TOKEN)
        .project("OPS")
        .restricted(true)
        .pull(None)
        .await
        .unwrap();
    assert!(page.items.is_empty() && page.done);
    let req = &server.received_requests().await.unwrap()[0];
    let jql = req
        .url
        .query_pairs()
        .find(|(k, _)| k == "jql")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    assert_eq!(jql, "project = \"OPS\" ORDER BY updated ASC");

    // no project and no watermark
    let server = search_server(json!({"issues": [], "isLast": true})).await;
    jira(&server).pull(None).await.unwrap();
    let req = &server.received_requests().await.unwrap()[0];
    let jql = req
        .url
        .query_pairs()
        .find(|(k, _)| k == "jql")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    assert_eq!(jql, "ORDER BY updated ASC");
    assert!(!req.url.query().unwrap().contains("nextPageToken"));
}

#[tokio::test]
async fn jira_pagination_and_cursor() {
    // page 1 of a pass: more pages to come
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/rest/api/3/search/jql"))
        .and(query_param(
            "jql",
            "updated >= \"2024-05-01 09:00\" ORDER BY updated ASC",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "issues": [issue("OPS-1", "2024-05-01T10:00:05.000+0000", "One", Value::Null, Value::Null)],
            "nextPageToken": "t1",
            "isLast": false
        })))
        .mount(&server)
        .await;
    let c = jira(&server);
    let p1 = c
        .pull(Some(
            r#"{"since":"2024-05-01T09:00:00.000Z","page":null,"max":null}"#,
        ))
        .await
        .unwrap();
    assert!(!p1.done);
    assert_eq!(p1.items.len(), 1);
    let cursor1: Value = serde_json::from_str(p1.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(cursor1["since"], "2024-05-01T09:00:00.000Z");
    assert_eq!(cursor1["page"], "t1");
    assert_eq!(cursor1["max"], "2024-05-01T10:00:05.000Z");

    // page 2 continues with the same query and the page token
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/rest/api/3/search/jql"))
        .and(query_param(
            "jql",
            "updated >= \"2024-05-01 09:00\" ORDER BY updated ASC",
        ))
        .and(query_param("nextPageToken", "t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "issues": [
                issue("OPS-2", "2024-05-01T10:00:09.000+0000", "Two", Value::Null, Value::Null),
                // no summary and no description: skipped, but still advances the watermark
                issue("OPS-3", "2024-05-01T10:00:12.000+0000", "", Value::Null, Value::Null),
            ],
            "isLast": true
        })))
        .mount(&server)
        .await;
    let c = jira(&server);
    let p2 = c.pull(p1.next_cursor.as_deref()).await.unwrap();
    assert!(p2.done);
    let ids: Vec<_> = p2.items.iter().map(|i| i.external_id.as_str()).collect();
    assert_eq!(ids, ["OPS-2"]);
    let cursor2: Value = serde_json::from_str(p2.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(cursor2["since"], "2024-05-01T10:00:12.000Z");
    assert!(cursor2["page"].is_null() && cursor2["max"].is_null());

    // the next pass starts from the new watermark
    let server = search_server(json!({"issues": [], "isLast": true})).await;
    let p3 = jira(&server).pull(p2.next_cursor.as_deref()).await.unwrap();
    assert!(p3.done && p3.items.is_empty());
    let req = &server.received_requests().await.unwrap()[0];
    let jql = req.url.query_pairs().find(|(k, _)| k == "jql").unwrap().1;
    assert_eq!(jql, "updated >= \"2024-05-01 10:00\" ORDER BY updated ASC");

    // an empty page with no watermark stays unset
    let server = search_server(json!({"issues": []})).await;
    let p = jira(&server).pull(None).await.unwrap();
    assert!(p.done && p.items.is_empty());
    let cursor: Value = serde_json::from_str(p.next_cursor.as_deref().unwrap()).unwrap();
    assert!(cursor["since"].is_null());

    // a garbage cursor is an error, not a silent restart
    let server = search_server(json!({"issues": [], "isLast": true})).await;
    assert!(matches!(
        jira(&server).pull(Some("not json")).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
}

#[tokio::test]
async fn jira_rate_limit_and_errors() {
    let s = status_server(429, &[("retry-after", "42")], "").await;
    assert!(matches!(
        jira(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: Some(42)
        }
    ));
    let s = status_server(429, &[], "too many").await;
    assert!(matches!(
        jira(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: None
        }
    ));
    let s = status_server(403, &[], "forbidden").await;
    assert!(matches!(
        jira(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 403, .. }
    ));
    let s = status_server(500, &[], "oops").await;
    assert!(matches!(
        jira(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 500, .. }
    ));
    // 2xx but not a search result
    let s = status_server(200, &[], "<html>login</html>").await;
    assert!(matches!(
        jira(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    let s = status_server(200, &[], r#"{"nextPageToken":"x"}"#).await;
    assert!(matches!(
        jira(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    let s = status_server(
        200,
        &[],
        r#"{"issues":[{"key":"OPS-1","fields":{"updated":"yesterday"}}],"isLast":true}"#,
    )
    .await;
    assert!(matches!(
        jira(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
}

#[tokio::test]
async fn jira_secret_not_leaked() {
    let c = JiraConnector::new("http://127.0.0.1:9", EMAIL, TOKEN);
    let debug = format!("{c:?}");
    assert!(!debug.contains(TOKEN));
    assert!(!debug.contains(EMAIL));
    assert!(!debug.contains(ENCODED));
    assert!(debug.contains("127.0.0.1:9"));

    // connection refused
    let e = c.pull(None).await.unwrap_err();
    assert!(matches!(e, ConnectorError::Http(_)));
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(!e.to_string().contains(TOKEN));

    // error bodies echoing the pair, the encoded pair or the bare token
    let body = format!("bad login {EMAIL}:{TOKEN} / {ENCODED} / {TOKEN}");
    let s = status_server(401, &[], &body).await;
    let e = jira(&s).pull(None).await.unwrap_err();
    let rendered = format!("{e:?} {e}");
    assert!(!rendered.contains(TOKEN));
    assert!(!rendered.contains(ENCODED));
    assert!(!rendered.contains(&format!("{EMAIL}:{TOKEN}")));
    assert!(rendered.contains("[redacted]"));

    // invalid JSON echoing the token never reaches the error
    let s = status_server(200, &[], &format!("{TOKEN} {ENCODED} not json")).await;
    let e = jira(&s).pull(None).await.unwrap_err();
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(!e.to_string().contains(ENCODED));
}

#[tokio::test]
async fn jira_flattens_adf_description() {
    let description = json!({"type": "doc", "version": 1, "content": [
        {"type": "heading", "attrs": {"level": 2},
         "content": [{"type": "text", "text": "Steps"}]},
        {"type": "paragraph", "content": [
            {"type": "text", "text": "Do ", "marks": [{"type": "strong"}]},
            {"type": "text", "text": "this"}]},
        {"type": "bulletList", "content": [
            {"type": "listItem", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "one"}]}]},
            {"type": "listItem", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "two"}]}]}]},
        {"type": "codeBlock", "content": [{"type": "text", "text": "x = 1"}]}
    ]});
    let server = search_server(json!({
        "issues": [issue("OPS-9", "2024-05-01T10:00:00.000+0000", "Nested", description, Value::Null)],
        "isLast": true
    }))
    .await;
    let page = jira(&server).pull(None).await.unwrap();
    assert_eq!(
        page.items[0].text,
        "Nested\n\nSteps\nDo this\none\ntwo\nx = 1"
    );

    // a plain string description is used as it is
    let server = search_server(json!({
        "issues": [issue("OPS-10", "2024-05-01T10:00:00.000+0000", "Plain", json!("Just text"), Value::Null)],
        "isLast": true
    }))
    .await;
    let page = jira(&server).pull(None).await.unwrap();
    assert_eq!(page.items[0].text, "Plain\n\nJust text");
}
