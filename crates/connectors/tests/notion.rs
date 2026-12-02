#![allow(clippy::unwrap_used)]
use chrono::{DateTime, Utc};
use ko_connectors::notion::NotionConnector;
use ko_connectors::*;
use ko_kernel::SourceKind;
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, header, method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "ntn_secret_token";

fn ts(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw)
        .unwrap()
        .with_timezone(&Utc)
}

fn hit(id: &str, title: &str, edited: &str, archived: bool) -> Value {
    json!({
        "object": "page",
        "id": id,
        "url": format!("https://www.notion.so/{id}"),
        "last_edited_time": edited,
        "archived": archived,
        "in_trash": false,
        "properties": {
            "Name": {"id": "title", "type": "title",
                     "title": [{"plain_text": title}]},
            "Tags": {"id": "t", "type": "multi_select", "multi_select": []}
        }
    })
}

fn search_reply(results: Vec<Value>, has_more: bool, next: Option<&str>) -> Value {
    json!({"object": "list", "results": results, "has_more": has_more, "next_cursor": next})
}

fn children(results: Value, has_more: bool, next: Option<&str>) -> Value {
    json!({"object": "list", "results": results, "has_more": has_more, "next_cursor": next})
}

/// A paragraph whose rich text is the given parts.
fn para_parts(parts: &[&str]) -> Value {
    let rich: Vec<Value> = parts.iter().map(|p| json!({"plain_text": p})).collect();
    json!({"object": "block", "type": "paragraph", "paragraph": {"rich_text": rich}})
}

fn para(text: &str) -> Value {
    para_parts(&[text])
}

fn divider() -> Value {
    json!({"object": "block", "type": "divider", "divider": {}})
}

fn heading(text: &str) -> Value {
    json!({"object": "block", "type": "heading_1",
           "heading_1": {"rich_text": [{"plain_text": text}]}})
}

fn connector(server: &MockServer) -> NotionConnector {
    NotionConnector::new(TOKEN).with_base_url(server.uri())
}

/// Answers every block-children request with the same body.
async fn any_children(server: &MockServer, body: Value) {
    Mock::given(method("GET"))
        .and(path_regex(r"^/v1/blocks/[^/]+/children$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn children_for(server: &MockServer, page_id: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/v1/blocks/{page_id}/children")))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn search_server(body: Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/search"))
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
    Mock::given(method("POST"))
        .respond_with(t)
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn notion_request_shape_and_mapping() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/search"))
        .and(header("authorization", "Bearer ntn_secret_token"))
        .and(header("notion-version", "2022-06-28"))
        .and(body_partial_json(json!({
            "filter": {"property": "object", "value": "page"},
            "sort": {"direction": "ascending", "timestamp": "last_edited_time"},
            "page_size": 25
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(search_reply(
            vec![
                hit("page-a", "Alpha", "2024-01-01T10:00:00.000Z", false),
                hit("page-old", "Old", "2024-01-02T00:00:00Z", true),
                hit("page-empty", "", "2024-01-03T00:00:00Z", false),
            ],
            false,
            None,
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/blocks/page-a/children"))
        .and(query_param("page_size", "100"))
        .and(header("authorization", "Bearer ntn_secret_token"))
        .and(header("notion-version", "2022-06-28"))
        .respond_with(ResponseTemplate::new(200).set_body_json(children(
            json!([
                para_parts(&["Hello ", "there"]),
                para("world"),
                divider(),
                heading("Second"),
            ]),
            false,
            None,
        )))
        .mount(&server)
        .await;
    // page-old is archived: its content is never fetched (no mock, so a fetch would fail).
    children_for(&server, "page-empty", children(json!([]), false, None)).await;

    let c = connector(&server);
    assert_eq!(c.name(), "notion");
    let page = c.pull(None).await.unwrap();

    // the empty page is skipped, the archived one is kept as a tombstone
    let ids: Vec<_> = page.items.iter().map(|i| i.external_id.as_str()).collect();
    assert_eq!(ids, ["page-a", "page-old"]);

    let a = &page.items[0];
    assert_eq!(a.kind, SourceKind::DocumentChunk);
    assert_eq!(a.title.as_deref(), Some("Alpha"));
    assert_eq!(a.uri.as_deref(), Some("https://www.notion.so/page-a"));
    assert_eq!(a.text, "Alpha\n\nHello there\nworld\nSecond");
    assert_eq!(a.updated_at, ts("2024-01-01T10:00:00Z"));
    assert_eq!(a.language, "und");
    assert_eq!(a.author_email, None);
    assert_eq!(a.container, None);
    assert!(a.restricted, "restricted defaults to fail-closed");
    assert!(!a.deleted);

    let old = &page.items[1];
    assert!(old.deleted);
    assert_eq!(old.text, "Old");

    // the listing ended: watermark is the largest last_edited_time of the pass
    assert!(page.done);
    let cursor: Value = serde_json::from_str(page.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(cursor["watermark"], "2024-01-03T00:00:00Z");
    assert!(cursor["search"].is_null());
    assert!(cursor["max"].is_null());

    // the first search carried no start_cursor
    let reqs = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert!(body.get("start_cursor").is_none());
}

#[tokio::test]
async fn notion_pagination_and_cursor() {
    // page 1: has_more, so the search cursor is carried and the watermark stays null
    let server = search_server(search_reply(
        vec![hit("p1", "One", "2024-02-01T00:00:00Z", false)],
        true,
        Some("cur-2"),
    ))
    .await;
    any_children(&server, children(json!([para("body")]), false, None)).await;
    let p1 = connector(&server).pull(None).await.unwrap();
    assert!(!p1.done);
    assert_eq!(p1.items.len(), 1);
    let c1 = p1.next_cursor.unwrap();
    let state: Value = serde_json::from_str(&c1).unwrap();
    assert_eq!(state["search"], "cur-2");
    assert!(state["watermark"].is_null());
    assert_eq!(state["max"], "2024-02-01T00:00:00Z");

    // page 2 continues from the search cursor and ends the pass
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/search"))
        .and(body_partial_json(json!({"start_cursor": "cur-2"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(search_reply(
            vec![hit("p2", "Two", "2024-03-01T00:00:00Z", false)],
            false,
            None,
        )))
        .mount(&server)
        .await;
    any_children(&server, children(json!([para("body")]), false, None)).await;
    let p2 = connector(&server).pull(Some(&c1)).await.unwrap();
    assert!(p2.done);
    let ids: Vec<_> = p2.items.iter().map(|i| i.external_id.as_str()).collect();
    assert_eq!(ids, ["p2"]);
    let state: Value = serde_json::from_str(p2.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(state["watermark"], "2024-03-01T00:00:00Z");
    assert!(state["search"].is_null());
    assert!(state["max"].is_null());

    // an empty listing ends at once and keeps a null watermark
    let server = search_server(search_reply(vec![], false, None)).await;
    let p = connector(&server).pull(None).await.unwrap();
    assert!(p.done && p.items.is_empty());
    let state: Value = serde_json::from_str(p.next_cursor.as_deref().unwrap()).unwrap();
    assert!(state["watermark"].is_null());
}

#[tokio::test]
async fn notion_reads_blocks_and_skips_pages_older_than_watermark() {
    let server = search_server(search_reply(
        vec![
            hit("old", "Old", "2023-12-31T23:59:59Z", false),
            hit("edge", "Edge", "2024-01-01T00:00:00Z", false),
            hit("new", "New", "2024-01-02T00:00:00Z", false),
        ],
        false,
        None,
    ))
    .await;
    // skipped pages must never have their blocks fetched
    Mock::given(method("GET"))
        .and(path("/v1/blocks/old/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(children(json!([]), false, None)))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/blocks/edge/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(children(json!([]), false, None)))
        .expect(0)
        .mount(&server)
        .await;
    // the new page's blocks are paginated: the second page is mounted first so it only
    // matches requests that carry start_cursor
    Mock::given(method("GET"))
        .and(path("/v1/blocks/new/children"))
        .and(query_param("start_cursor", "k2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(children(
            json!([para("second page"), divider()]),
            false,
            None,
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/blocks/new/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(children(
            json!([para("first page")]),
            true,
            Some("k2"),
        )))
        .mount(&server)
        .await;

    let cursor = json!({"watermark": "2024-01-01T00:00:00Z", "search": null, "max": null});
    let c = connector(&server).restricted(false);
    let page = c.pull(Some(&cursor.to_string())).await.unwrap();
    let ids: Vec<_> = page.items.iter().map(|i| i.external_id.as_str()).collect();
    assert_eq!(ids, ["new"]);
    assert_eq!(page.items[0].text, "New\n\nfirst page\nsecond page");
    assert!(!page.items[0].restricted);
    assert!(page.done);
    let state: Value = serde_json::from_str(page.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(state["watermark"], "2024-01-02T00:00:00Z");

    // block pagination stops after five pages even if more are advertised
    let server = search_server(search_reply(
        vec![hit("capped", "Capped", "2024-01-05T00:00:00Z", false)],
        false,
        None,
    ))
    .await;
    Mock::given(method("GET"))
        .and(path("/v1/blocks/capped/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(children(
            json!([para("chunk")]),
            true,
            Some("more"),
        )))
        .expect(5)
        .mount(&server)
        .await;
    let page = connector(&server).pull(None).await.unwrap();
    assert_eq!(
        page.items[0].text,
        "Capped\n\nchunk\nchunk\nchunk\nchunk\nchunk"
    );
}

async fn status_of(server: &MockServer) -> Result<Page, ConnectorError> {
    connector(server).pull(None).await
}

#[tokio::test]
async fn notion_rate_limit_and_errors() {
    let s = status_server(429, &[("retry-after", "42")], "").await;
    assert!(matches!(
        status_of(&s).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: Some(42)
        }
    ));
    let s = status_server(403, &[("x-ratelimit-remaining", "0")], "slow down").await;
    assert!(matches!(
        status_of(&s).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: None
        }
    ));
    let s = status_server(429, &[], "x").await;
    assert!(matches!(
        status_of(&s).await.unwrap_err(),
        ConnectorError::Status { status: 429, .. }
    ));
    let s = status_server(500, &[], "oops").await;
    assert!(matches!(
        status_of(&s).await.unwrap_err(),
        ConnectorError::Status { status: 500, .. }
    ));
    let s = status_server(401, &[], "unauthorized").await;
    assert!(matches!(
        status_of(&s).await.unwrap_err(),
        ConnectorError::Status { status: 401, .. }
    ));
    // 2xx but not a search result
    let s = status_server(200, &[], "{\"message\":\"hi\"}").await;
    assert!(matches!(
        status_of(&s).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    // a bad timestamp
    let s = search_server(search_reply(
        vec![hit("x", "X", "nope", false)],
        false,
        None,
    ))
    .await;
    assert!(matches!(
        status_of(&s).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    // has_more without a cursor cannot continue, so it is an error, not a silent end
    let s = search_server(search_reply(vec![], true, None)).await;
    assert!(matches!(
        status_of(&s).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    // a cursor that is not our JSON
    let c = connector(&search_server(search_reply(vec![], false, None)).await);
    assert!(matches!(
        c.pull(Some("not json")).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));

    // block children: rate limit, bad body and error status surface from pull
    let server = search_server(search_reply(
        vec![hit("p", "P", "2024-01-01T00:00:00Z", false)],
        false,
        None,
    ))
    .await;
    Mock::given(method("GET"))
        .and(path("/v1/blocks/p/children"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "7"))
        .mount(&server)
        .await;
    assert!(matches!(
        status_of(&server).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: Some(7)
        }
    ));

    let server = search_server(search_reply(
        vec![hit("p", "P", "2024-01-01T00:00:00Z", false)],
        false,
        None,
    ))
    .await;
    children_for(&server, "p", json!({"unexpected": true})).await;
    assert!(matches!(
        status_of(&server).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
}

#[tokio::test]
async fn notion_secret_not_leaked() {
    let c = NotionConnector::new(TOKEN).with_base_url("http://127.0.0.1:9");
    assert!(!format!("{c:?}").contains(TOKEN));
    assert!(format!("{c:?}").contains("http://127.0.0.1:9"));

    // connection refused
    let e = c.pull(None).await.unwrap_err();
    assert!(matches!(e, ConnectorError::Http(_)));
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(!e.to_string().contains(TOKEN));

    // error bodies that echo the token
    let s = status_server(401, &[], &format!("bad token: {TOKEN}")).await;
    let e = status_of(&s).await.unwrap_err();
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(!e.to_string().contains(TOKEN));

    // invalid JSON echoing the token never reaches the error
    let s = status_server(200, &[], &format!("{TOKEN} not json")).await;
    let e = status_of(&s).await.unwrap_err();
    assert!(!format!("{e:?}").contains(TOKEN));

    // a block-children error body that echoes the token
    let server = search_server(search_reply(
        vec![hit("p", "P", "2024-01-01T00:00:00Z", false)],
        false,
        None,
    ))
    .await;
    Mock::given(method("GET"))
        .and(path("/v1/blocks/p/children"))
        .respond_with(ResponseTemplate::new(403).set_body_string(format!("no access for {TOKEN}")))
        .mount(&server)
        .await;
    let e = status_of(&server).await.unwrap_err();
    assert!(matches!(e, ConnectorError::Status { status: 403, .. }));
    assert!(!format!("{e:?}").contains(TOKEN));
    assert!(e.to_string().contains("[redacted]"));
}
