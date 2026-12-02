#![allow(clippy::unwrap_used)]
use ko_connectors::linear::LinearConnector;
use ko_connectors::*;
use ko_kernel::SourceKind;
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "lin_api_secret_123";

fn node(id: &str, title: &str, desc: Option<&str>, updated: &str, trashed: bool) -> Value {
    json!({
        "id": format!("uuid-{id}"),
        "identifier": id,
        "title": title,
        "description": desc,
        "url": format!("https://linear.app/acme/issue/{id}"),
        "updatedAt": updated,
        "archivedAt": null,
        "trashed": trashed,
        "creator": {"email": "ada@example.com"},
        "team": {"key": "ENG"}
    })
}

fn page(nodes: Vec<Value>, has_next: bool, end: Option<&str>) -> Value {
    json!({"data": {"issues": {"nodes": nodes,
        "pageInfo": {"hasNextPage": has_next, "endCursor": end}}}})
}

async fn reply(status: u16, headers: &[(&str, &str)], body: &str) -> MockServer {
    let server = MockServer::start().await;
    let mut t = ResponseTemplate::new(status).set_body_string(body);
    for (k, v) in headers {
        t = t.insert_header(*k, *v);
    }
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(t)
        .mount(&server)
        .await;
    server
}

fn lin(server: &MockServer) -> LinearConnector {
    LinearConnector::new(KEY).with_base_url(server.uri())
}

fn cursor_of(c: &Option<String>) -> Value {
    serde_json::from_str(c.as_deref().unwrap()).unwrap()
}

#[tokio::test]
async fn linear_request_shape_and_mapping() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", KEY))
        .and(body_partial_json(
            json!({"variables": {"after": null, "since": "2024-01-01T00:00:00Z"}}),
        ))
        .and(body_string_contains(
            "filter: { updatedAt: { gt: $since } }",
        ))
        .and(body_string_contains("orderBy: updatedAt"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![
                node(
                    "ENG-2",
                    "Second",
                    Some("Body two"),
                    "2024-02-02T00:00:00.000Z",
                    false,
                ),
                node("ENG-1", "First", None, "2024-01-01T10:00:00.000Z", false),
                node(
                    "ENG-3",
                    "Trashed",
                    Some("Gone"),
                    "2024-03-03T00:00:00.000Z",
                    true,
                ),
                // empty text: skipped
                node("ENG-4", "   ", None, "2024-04-04T00:00:00.000Z", false),
            ],
            false,
            None,
        )))
        .mount(&server)
        .await;

    let c = lin(&server).restricted(true);
    assert_eq!(c.name(), "linear");
    let start = r#"{"since":"2024-01-01T00:00:00Z","after":null,"max":null}"#;
    let p = c.pull(Some(start)).await.unwrap();
    assert!(p.done);
    let ids: Vec<_> = p.items.iter().map(|i| i.external_id.as_str()).collect();
    assert_eq!(ids, ["ENG-1", "ENG-2", "ENG-3"]);

    let i1 = &p.items[0];
    assert_eq!(i1.kind, SourceKind::Issue);
    assert_eq!(i1.title.as_deref(), Some("First"));
    assert_eq!(i1.text, "First");
    assert_eq!(
        i1.uri.as_deref(),
        Some("https://linear.app/acme/issue/ENG-1")
    );
    assert_eq!(i1.author_email.as_deref(), Some("ada@example.com"));
    assert_eq!(i1.container.as_deref(), Some("ENG"));
    assert_eq!(i1.language, "und");
    assert!(i1.restricted && !i1.deleted);

    let i2 = &p.items[1];
    assert_eq!(i2.text, "Second\n\nBody two");

    let i3 = &p.items[2];
    assert!(i3.deleted);
    assert_eq!(i3.text, "Trashed\n\nGone");

    // no cursor: no filter in the query, `since` is null, and the default is unrestricted
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![node(
                "ENG-5",
                "Only",
                None,
                "2024-01-01T00:00:00.000Z",
                false,
            )],
            false,
            None,
        )))
        .mount(&server)
        .await;
    let p = lin(&server).pull(None).await.unwrap();
    assert!(!p.items[0].restricted);
    let req = &server.received_requests().await.unwrap()[0];
    let body: Value = serde_json::from_slice(&req.body).unwrap();
    assert!(!body["query"].as_str().unwrap().contains("filter"));
    assert!(body["variables"]["since"].is_null());
    assert!(body["variables"]["after"].is_null());
}

#[tokio::test]
async fn linear_pagination_and_cursor() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(
            json!({"variables": {"after": null, "since": "2024-01-01T00:00:00Z"}}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![
                node("ENG-9", "Newest", None, "2024-02-02T00:00:00.000Z", false),
                node("ENG-8", "Older", None, "2024-02-01T00:00:00.000Z", false),
            ],
            true,
            Some("c1"),
        )))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(
            json!({"variables": {"after": "c1", "since": "2024-01-01T00:00:00Z"}}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(
            vec![node(
                "ENG-7",
                "Old",
                None,
                "2024-01-15T00:00:00.000Z",
                false,
            )],
            false,
            None,
        )))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(
            json!({"variables": {"after": null, "since": "2024-02-02T00:00:00.000Z"}}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(vec![], false, None)))
        .mount(&server)
        .await;

    let c = lin(&server);
    let start = r#"{"since":"2024-01-01T00:00:00Z","after":null,"max":null}"#;

    // page 1: not done, items oldest first, cursor carries the GraphQL cursor and the max
    let p1 = c.pull(Some(start)).await.unwrap();
    assert!(!p1.done);
    let ids: Vec<_> = p1.items.iter().map(|i| i.external_id.as_str()).collect();
    assert_eq!(ids, ["ENG-8", "ENG-9"]);
    let c1 = cursor_of(&p1.next_cursor);
    assert_eq!(c1["since"], "2024-01-01T00:00:00Z");
    assert_eq!(c1["after"], "c1");
    assert_eq!(c1["max"], "2024-02-02T00:00:00.000Z");

    // page 2: the pass ends and the watermark becomes the newest timestamp seen in the pass
    let p2 = c.pull(p1.next_cursor.as_deref()).await.unwrap();
    assert!(p2.done);
    assert_eq!(p2.items.len(), 1);
    assert_eq!(p2.items[0].external_id, "ENG-7");
    let c2 = cursor_of(&p2.next_cursor);
    assert_eq!(c2["since"], "2024-02-02T00:00:00.000Z");
    assert!(c2["after"].is_null() && c2["max"].is_null());

    // next pass from the watermark finds nothing and keeps the watermark
    let p3 = c.pull(p2.next_cursor.as_deref()).await.unwrap();
    assert!(p3.done && p3.items.is_empty());
    assert_eq!(
        cursor_of(&p3.next_cursor)["since"],
        "2024-02-02T00:00:00.000Z"
    );
}

async fn status_reply(status: u16, headers: &[(&str, &str)], body: &str) -> MockServer {
    reply(status, headers, body).await
}

#[tokio::test]
async fn linear_rate_limit_and_errors() {
    let s = status_reply(429, &[("retry-after", "7")], "").await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: Some(7)
        }
    ));
    let s = status_reply(429, &[], "slow down").await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: None
        }
    ));
    let s = status_reply(500, &[], "oops").await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 500, .. }
    ));
    let s = status_reply(404, &[], "not found").await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 404, .. }
    ));
    // 2xx but not JSON
    let s = status_reply(200, &[], "<html>").await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    // 2xx JSON without data
    let s = status_reply(200, &[], r#"{"data":null}"#).await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    // a node missing required fields
    let s = status_reply(
        200,
        &[],
        r#"{"data":{"issues":{"nodes":[{"identifier":"X"}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}"#,
    )
    .await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    // a cursor this connector did not write
    let s = status_reply(
        200,
        &[],
        &serde_json::to_string(&page(vec![], false, None)).unwrap(),
    )
    .await;
    assert!(matches!(
        lin(&s).pull(Some("not json")).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
}

#[tokio::test]
async fn linear_graphql_errors_and_rate_limit() {
    // top-level errors on a 200 are a Status with the first message
    let s = status_reply(
        200,
        &[],
        r#"{"errors":[{"message":"Field 'foo' not found","extensions":{"code":"GRAPHQL_VALIDATION_FAILED"}}]}"#,
    )
    .await;
    match lin(&s).pull(None).await.unwrap_err() {
        ConnectorError::Status { status, body } => {
            assert_eq!(status, 200);
            assert_eq!(body, "Field 'foo' not found");
        }
        e => panic!("unexpected {e:?}"),
    }

    // errors alongside data are still errors
    let s = status_reply(
        200,
        &[],
        r#"{"data":{"issues":{"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}},"errors":[{"message":"partial failure"}]}"#,
    )
    .await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 200, .. }
    ));

    // a RATELIMITED code is a RateLimited, even when the HTTP status is 400
    let s = status_reply(
        400,
        &[("retry-after", "12")],
        r#"{"errors":[{"message":"Rate limit exceeded","extensions":{"code":"RATELIMITED"}}]}"#,
    )
    .await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: Some(12)
        }
    ));

    // a RATELIMITED code among other errors counts
    let s = status_reply(
        200,
        &[],
        r#"{"errors":[{"message":"x"},{"message":"Rate limit exceeded","extensions":{"code":"RATELIMITED"}}]}"#,
    )
    .await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited { .. }
    ));

    // a non-2xx with GraphQL errors keeps its status
    let s = status_reply(
        400,
        &[],
        r#"{"errors":[{"message":"bad query","extensions":{"code":"BAD"}}]}"#,
    )
    .await;
    assert!(matches!(
        lin(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 400, .. }
    ));
}

#[tokio::test]
async fn linear_secret_not_leaked() {
    let c = LinearConnector::new(KEY).with_base_url("http://127.0.0.1:9");
    assert!(!format!("{c:?}").contains(KEY));
    assert!(format!("{c:?}").contains("[redacted]"));

    // connection refused
    let e = c.pull(None).await.unwrap_err();
    assert!(matches!(e, ConnectorError::Http(_)));
    assert!(!format!("{e:?}").contains(KEY));
    assert!(!e.to_string().contains(KEY));

    // HTTP error body that echoes the key
    let s = reply(401, &[], &format!("bad key {KEY}")).await;
    let e = lin(&s).pull(None).await.unwrap_err();
    assert!(!format!("{e:?}").contains(KEY));
    assert!(!e.to_string().contains(KEY));

    // GraphQL error message that echoes the key
    let s = reply(
        200,
        &[],
        &format!(r#"{{"errors":[{{"message":"invalid key {KEY}"}}]}}"#),
    )
    .await;
    let e = lin(&s).pull(None).await.unwrap_err();
    assert!(matches!(e, ConnectorError::Status { .. }));
    assert!(!format!("{e:?}").contains(KEY));

    // 2xx body that is not JSON and echoes the key
    let s = reply(200, &[], &format!("{KEY} not json")).await;
    let e = lin(&s).pull(None).await.unwrap_err();
    assert!(!format!("{e:?}").contains(KEY));
}
