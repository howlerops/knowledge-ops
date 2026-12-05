#![allow(clippy::unwrap_used)]
use ko_connectors::gdrive::GDriveConnector;
use ko_connectors::{Connector, ConnectorError};
use ko_kernel::SourceKind;
use serde_json::json;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "ya29.secret_token";
const FIELDS: &str =
    "nextPageToken,files(id,name,mimeType,modifiedTime,webViewLink,trashed,owners(emailAddress))";
const DOC: &str = "application/vnd.google-apps.document";

fn file(id: &str, mime: &str, modified: &str) -> serde_json::Value {
    json!({
        "id": id,
        "name": format!("Name {id}"),
        "mimeType": mime,
        "modifiedTime": modified,
        "webViewLink": format!("https://docs.google.com/file/d/{id}/view"),
        "trashed": false,
        "owners": [{"emailAddress": "owner@example.com"}]
    })
}

fn gd(server: &MockServer) -> GDriveConnector {
    GDriveConnector::new(TOKEN).with_base_url(server.uri())
}

/// A server whose file listing answers with `status`, `headers` and `body`.
async fn listing_status(status: u16, headers: &[(&str, &str)], body: &str) -> MockServer {
    let server = MockServer::start().await;
    let mut t = ResponseTemplate::new(status).set_body_string(body);
    for (k, v) in headers {
        t = t.insert_header(*k, *v);
    }
    Mock::given(method("GET"))
        .and(path("/drive/v3/files"))
        .respond_with(t)
        .mount(&server)
        .await;
    server
}

async fn listing_json(body: serde_json::Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn gdrive_request_shape_and_mapping() {
    let server = MockServer::start().await;
    let bearer = format!("Bearer {TOKEN}");
    Mock::given(method("GET"))
        .and(path("/drive/v3/files"))
        .and(query_param("orderBy", "modifiedTime"))
        .and(query_param("pageSize", "50"))
        .and(query_param("fields", FIELDS))
        .and(query_param(
            "q",
            "modifiedTime > '2024-01-01T00:00:00.000Z'",
        ))
        .and(header("authorization", bearer.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "files": [
                file("d1", DOC, "2024-01-01T10:00:00Z"),
                {"id": "m1", "name": null, "mimeType": "text/markdown",
                 "modifiedTime": "2024-01-02T10:00:00Z", "owners": []}
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/d1/export"))
        .and(query_param("mimeType", "text/plain"))
        .and(header("authorization", bearer.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_string("Hello from the doc"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/m1"))
        .and(query_param("alt", "media"))
        .respond_with(ResponseTemplate::new(200).set_body_string("# Notes"))
        .mount(&server)
        .await;

    let c = gd(&server);
    assert_eq!(c.name(), "gdrive");
    // a watermark without milliseconds is sent in canonical form
    let page = c
        .pull(Some(
            r#"{"watermark":"2024-01-01T00:00:00Z","page":null,"max":null}"#,
        ))
        .await
        .unwrap();
    assert_eq!(page.items.len(), 2);
    let i1 = &page.items[0];
    assert_eq!(i1.external_id, "d1");
    assert_eq!(i1.kind, SourceKind::DocumentChunk);
    assert_eq!(i1.title.as_deref(), Some("Name d1"));
    assert_eq!(
        i1.uri.as_deref(),
        Some("https://docs.google.com/file/d/d1/view")
    );
    assert_eq!(i1.text, "Hello from the doc");
    assert_eq!(i1.language, "und");
    assert_eq!(i1.author_email.as_deref(), Some("owner@example.com"));
    assert_eq!(i1.container, None);
    assert!(i1.restricted && !i1.deleted);
    assert_eq!(i1.updated_at.to_rfc3339(), "2024-01-01T10:00:00+00:00");

    let i2 = &page.items[1];
    assert_eq!(i2.external_id, "m1");
    assert_eq!(i2.title, None);
    assert_eq!(i2.uri, None);
    assert_eq!(i2.author_email, None);
    assert_eq!(i2.text, "# Notes");

    // default is fail-closed; the flag can be turned off
    let page = gd(&server)
        .restricted(false)
        .pull(Some(
            r#"{"watermark":"2024-01-01T00:00:00Z","page":null,"max":null}"#,
        ))
        .await
        .unwrap();
    assert!(page.items.iter().all(|i| !i.restricted));
}

#[tokio::test]
async fn gdrive_no_cursor_sends_no_watermark() {
    let server = listing_json(json!({"files": []})).await;
    let page = gd(&server).pull(None).await.unwrap();
    assert!(page.done && page.items.is_empty());
    let req = &server.received_requests().await.unwrap()[0];
    let query = req.url.query().unwrap();
    assert!(query.contains("orderBy=modifiedTime"));
    assert!(
        !query.contains("q="),
        "no watermark on the first run: {query}"
    );
}

#[tokio::test]
async fn gdrive_pagination_and_cursor() {
    let server = MockServer::start().await;
    let q = "modifiedTime > '2024-01-01T00:00:00.000Z'";
    // second page: registered first so it wins over the generic first-page mock
    Mock::given(method("GET"))
        .and(path("/drive/v3/files"))
        .and(query_param("pageToken", "T2"))
        .and(query_param("q", q))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "files": [file("f3", "text/plain", "2024-01-03T00:00:00Z")]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files"))
        .and(query_param("q", q))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "nextPageToken": "T2",
            "files": [
                file("f2", "text/plain", "2024-01-02T00:00:00Z"),
                file("f1", "text/plain", "2024-01-01T12:00:00Z")
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/f1"))
        .respond_with(ResponseTemplate::new(200).set_body_string("one"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/f2"))
        .respond_with(ResponseTemplate::new(200).set_body_string("two"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/f3"))
        .respond_with(ResponseTemplate::new(200).set_body_string("three"))
        .mount(&server)
        .await;

    let start = r#"{"watermark":"2024-01-01T00:00:00.000Z","page":null,"max":null}"#;
    let p1 = gd(&server).pull(Some(start)).await.unwrap();
    assert!(!p1.done);
    let ids: Vec<_> = p1.items.iter().map(|i| i.external_id.as_str()).collect();
    assert_eq!(ids, ["f1", "f2"], "oldest first within a page");
    let c1: serde_json::Value = serde_json::from_str(p1.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(c1["watermark"], "2024-01-01T00:00:00.000Z");
    assert_eq!(c1["page"], "T2");
    assert_eq!(c1["max"], "2024-01-02T00:00:00.000Z");

    let p2 = gd(&server).pull(p1.next_cursor.as_deref()).await.unwrap();
    assert!(p2.done);
    assert_eq!(p2.items.len(), 1);
    assert_eq!(p2.items[0].external_id, "f3");
    let c2: serde_json::Value = serde_json::from_str(p2.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(c2["watermark"], "2024-01-03T00:00:00.000Z");
    assert!(c2["page"].is_null() && c2["max"].is_null());

    // the next pass starts from the new watermark and finds nothing: watermark is kept
    let server = listing_json(json!({"files": []})).await;
    let p3 = gd(&server).pull(p2.next_cursor.as_deref()).await.unwrap();
    assert!(p3.done && p3.items.is_empty());
    let c3: serde_json::Value = serde_json::from_str(p3.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(c3["watermark"], "2024-01-03T00:00:00.000Z");
    let req = &server.received_requests().await.unwrap()[0];
    assert!(req.url.query().unwrap().contains("modifiedTime"));
}

#[tokio::test]
async fn gdrive_rate_limit_and_errors() {
    let s = listing_status(403, &[("x-ratelimit-remaining", "0")], "slow down").await;
    assert!(matches!(
        gd(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: None
        }
    ));
    let s = listing_status(429, &[("retry-after", "42")], "").await;
    assert!(matches!(
        gd(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: Some(42)
        }
    ));
    let s = listing_status(403, &[("x-ratelimit-remaining", "10")], "forbidden").await;
    assert!(matches!(
        gd(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 403, .. }
    ));
    let s = listing_status(429, &[], "x").await;
    assert!(matches!(
        gd(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 429, .. }
    ));
    let s = listing_status(500, &[], "oops").await;
    assert!(matches!(
        gd(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 500, .. }
    ));
    // 2xx but not a file listing at all
    let s = listing_status(200, &[], "<html>oops</html>").await;
    assert!(matches!(
        gd(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    // a file with an unparseable modifiedTime
    let s = listing_json(json!({"files": [file("x", DOC, "nope")]})).await;
    assert!(matches!(
        gd(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    // a cursor that is not ours
    let s = listing_json(json!({"files": []})).await;
    assert!(matches!(
        gd(&s).pull(Some("not json")).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));

    // content fetch rate-limited: the whole pull fails so it can be retried
    let server = listing_json(json!({"files": [file("d1", DOC, "2024-01-01T00:00:00Z")]})).await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/d1/export"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "7"))
        .mount(&server)
        .await;
    assert!(matches!(
        gd(&server).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: Some(7)
        }
    ));
    // a content fetch that fails with a server error is an error
    let server = listing_json(json!({"files": [file("d1", DOC, "2024-01-01T00:00:00Z")]})).await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/d1/export"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    assert!(matches!(
        gd(&server).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 500, .. }
    ));
}

#[tokio::test]
async fn gdrive_exports_docs_downloads_text_skips_other_types() {
    let server = listing_json(json!({"files": [
        file("d1", DOC, "2024-01-01T01:00:00Z"),
        file("t1", "text/plain", "2024-01-01T02:00:00Z"),
        file("m1", "text/markdown", "2024-01-01T03:00:00Z"),
        file("p1", "application/pdf", "2024-01-01T04:00:00Z"),
        file("s1", "application/vnd.google-apps.spreadsheet", "2024-01-01T05:00:00Z"),
        file("x1", DOC, "2024-01-01T06:00:00Z"),
        file("e1", DOC, "2024-01-01T07:00:00Z"),
        file("n1", DOC, "2024-01-01T08:30:00Z"),
        {"id": "tr1", "name": "Gone", "mimeType": DOC, "modifiedTime": "2024-01-01T09:00:00Z",
         "trashed": true, "owners": []}
    ]}))
    .await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/d1/export"))
        .and(query_param("mimeType", "text/plain"))
        .respond_with(ResponseTemplate::new(200).set_body_string("Doc one body"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/t1"))
        .and(query_param("alt", "media"))
        .respond_with(ResponseTemplate::new(200).set_body_string("plain body"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/m1"))
        .and(query_param("alt", "media"))
        .respond_with(ResponseTemplate::new(200).set_body_string("# Markdown"))
        .mount(&server)
        .await;
    // forbidden and missing content are skipped, not errors
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/x1/export"))
        .respond_with(ResponseTemplate::new(403).set_body_string("exportSizeLimitExceeded"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/n1/export"))
        .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
        .mount(&server)
        .await;
    // a document with only whitespace is skipped
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/e1/export"))
        .respond_with(ResponseTemplate::new(200).set_body_string("  \n "))
        .mount(&server)
        .await;

    let page = gd(&server).pull(None).await.unwrap();
    let ids: Vec<_> = page
        .items
        .iter()
        .map(|i| (i.external_id.as_str(), i.deleted))
        .collect();
    // oldest first; the trashed document is kept as a tombstone with no text
    assert_eq!(
        ids,
        [("d1", false), ("t1", false), ("m1", false), ("tr1", true)]
    );
    let tomb = &page.items[3];
    assert!(tomb.text.is_empty());
    assert_eq!(tomb.title.as_deref(), Some("Gone"));

    // unsupported types, skipped content and trashed files never fetch content
    let requested: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.url.path().to_owned())
        .collect();
    for skipped in ["p1", "s1", "tr1"] {
        let p = format!("/drive/v3/files/{skipped}");
        assert!(
            !requested.iter().any(|r| r.starts_with(&p)),
            "{skipped} must not be fetched: {requested:?}"
        );
    }
}

#[tokio::test]
async fn gdrive_secret_not_leaked() {
    let c = GDriveConnector::new(TOKEN).with_base_url("http://127.0.0.1:9");
    assert!(!format!("{c:?}").contains(TOKEN));
    assert!(format!("{c:?}").contains("[redacted]"));

    // connection refused
    let e = c.pull(None).await.unwrap_err();
    assert!(matches!(e, ConnectorError::Http(_)));
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(!e.to_string().contains(TOKEN));

    // listing error body echoing the token
    let s = listing_status(401, &[], &format!("bad credentials: {TOKEN}")).await;
    let e = gd(&s).pull(None).await.unwrap_err();
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(!e.to_string().contains(TOKEN));

    // invalid listing JSON echoing the token never reaches the error
    let s = listing_status(200, &[], &format!("{TOKEN} not json")).await;
    let e = gd(&s).pull(None).await.unwrap_err();
    assert!(!format!("{e:?}").contains(TOKEN));

    // content error body echoing the token
    let server = listing_json(json!({"files": [file("d1", DOC, "2024-01-01T00:00:00Z")]})).await;
    Mock::given(method("GET"))
        .and(path("/drive/v3/files/d1/export"))
        .respond_with(ResponseTemplate::new(500).set_body_string(format!("token {TOKEN} rejected")))
        .mount(&server)
        .await;
    let e = gd(&server).pull(None).await.unwrap_err();
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(!e.to_string().contains(TOKEN));
    assert!(e.to_string().contains("[redacted]"));
}
