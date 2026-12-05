#![allow(clippy::unwrap_used)]
use ko_connectors::*;
use ko_kernel::SourceKind;
use serde_json::json;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn entry(n: u64, updated: &str, pr: bool) -> serde_json::Value {
    let mut v = json!({"number": n, "title": format!("Title {n}"), "body": format!("Body {n}"),
        "html_url": format!("https://github.com/acme/api/issues/{n}"), "updated_at": updated,
        "state": "open", "user": {"login": "x"}});
    if pr {
        v["pull_request"] = json!({"url": "u"});
    }
    v
}

async fn server_with(body: serde_json::Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/api/issues"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    server
}

fn gh(server: &MockServer) -> GitHubConnector {
    GitHubConnector::new("ghp_secret_token", "acme/api").with_base_url(server.uri())
}

#[tokio::test]
async fn github_request_shape_and_mapping() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/api/issues"))
        .and(query_param("state", "all"))
        .and(query_param("sort", "updated"))
        .and(query_param("direction", "asc"))
        .and(query_param("per_page", "50"))
        .and(query_param("since", "2024-01-01T00:00:00Z"))
        .and(header("authorization", "Bearer ghp_secret_token"))
        .and(header("accept", "application/vnd.github+json"))
        .and(header("x-github-api-version", "2022-11-28"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            entry(2, "2024-02-02T00:00:00Z", true),
            entry(1, "2024-01-01T10:00:00Z", false),
            {"number": 3, "title": "No body", "body": null, "html_url": null,
             "updated_at": "2024-03-03T00:00:00Z"}
        ])))
        .mount(&server)
        .await;
    let c = gh(&server).private_repo(true);
    assert_eq!(c.name(), "github");
    let page = c.pull(Some("2024-01-01T00:00:00Z")).await.unwrap();
    assert_eq!(page.items.len(), 3);
    // oldest first
    let ids: Vec<_> = page.items.iter().map(|i| i.external_id.as_str()).collect();
    assert_eq!(ids, ["acme/api#1", "acme/api#2", "acme/api#3"]);
    let i1 = &page.items[0];
    assert_eq!(i1.kind, SourceKind::Issue);
    assert_eq!(i1.title.as_deref(), Some("Title 1"));
    assert_eq!(i1.text, "Title 1\n\nBody 1");
    assert_eq!(
        i1.uri.as_deref(),
        Some("https://github.com/acme/api/issues/1")
    );
    assert_eq!(i1.container.as_deref(), Some("acme/api"));
    assert_eq!(i1.author_email, None);
    assert_eq!(i1.language, "und");
    assert!(i1.restricted && !i1.deleted);
    assert_eq!(page.items[1].kind, SourceKind::PullRequest);
    assert_eq!(page.items[2].text, "No body");

    let ua = server.received_requests().await.unwrap()[0]
        .headers
        .get("user-agent")
        .map(|v| v.to_str().unwrap().to_owned());
    assert!(ua.is_some_and(|u| !u.is_empty()));

    // public repo, no cursor: no `since`
    let server = server_with(json!([entry(1, "2024-01-01T00:00:00Z", false)])).await;
    let page = gh(&server).pull(None).await.unwrap();
    assert!(!page.items[0].restricted);
    let req = &server.received_requests().await.unwrap()[0];
    assert!(!req.url.query().unwrap().contains("since"));
}

#[tokio::test]
async fn github_cursor_and_done() {
    // short page: done, cursor = largest updated_at
    let server = server_with(json!([
        entry(1, "2024-01-01T00:00:05Z", false),
        entry(2, "2024-01-01T00:00:09Z", false),
    ]))
    .await;
    let p = gh(&server).pull(None).await.unwrap();
    assert!(p.done);
    assert_eq!(p.next_cursor.as_deref(), Some("2024-01-01T00:00:09Z"));

    // empty page: done, no cursor
    let server = server_with(json!([])).await;
    let p = gh(&server)
        .pull(Some("2024-01-01T00:00:09Z"))
        .await
        .unwrap();
    assert!(p.done && p.items.is_empty() && p.next_cursor.is_none());

    // full page with later items: not done, cursor = max
    let full: Vec<_> = (0..50)
        .map(|n| entry(n, &format!("2024-01-01T00:{:02}:00Z", n % 60), false))
        .collect();
    let server = server_with(json!(full)).await;
    let p = gh(&server)
        .pull(Some("2024-01-01T00:00:00Z"))
        .await
        .unwrap();
    assert!(!p.done);
    assert_eq!(p.items.len(), 50);
    assert_eq!(p.next_cursor.as_deref(), Some("2024-01-01T00:49:00Z"));

    // full page entirely at the cursor timestamp: advance one second
    let same: Vec<_> = (0..50)
        .map(|n| entry(n, "2024-01-01T00:00:00Z", false))
        .collect();
    let server = server_with(json!(same)).await;
    let p = gh(&server)
        .pull(Some("2024-01-01T00:00:00Z"))
        .await
        .unwrap();
    assert!(!p.done);
    assert_eq!(p.next_cursor.as_deref(), Some("2024-01-01T00:00:01Z"));

    // a short page at the cursor timestamp is just done
    let server = server_with(json!([entry(1, "2024-01-01T00:00:00Z", false)])).await;
    let p = gh(&server)
        .pull(Some("2024-01-01T00:00:00Z"))
        .await
        .unwrap();
    assert!(p.done);
    assert_eq!(p.next_cursor.as_deref(), Some("2024-01-01T00:00:00Z"));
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
async fn github_rate_limit_and_errors() {
    let s = status_server(403, &[("x-ratelimit-remaining", "0")], "slow down").await;
    assert!(matches!(
        gh(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: None
        }
    ));
    let s = status_server(429, &[("retry-after", "42")], "").await;
    assert!(matches!(
        gh(&s).pull(None).await.unwrap_err(),
        ConnectorError::RateLimited {
            retry_after_secs: Some(42)
        }
    ));
    let s = status_server(
        403,
        &[("x-ratelimit-remaining", "10")],
        "forbidden, your token ghp_secret_token is bad",
    )
    .await;
    match gh(&s).pull(None).await.unwrap_err() {
        ConnectorError::Status { status, body } => {
            assert_eq!(status, 403);
            assert!(!body.contains("ghp_secret_token"));
            assert!(body.contains("[redacted]"));
        }
        e => panic!("unexpected {e:?}"),
    }
    let s = status_server(429, &[], "x").await;
    assert!(matches!(
        gh(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 429, .. }
    ));
    let s = status_server(500, &[], "oops").await;
    assert!(matches!(
        gh(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 500, .. }
    ));
    let s = status_server(404, &[], "not found").await;
    assert!(matches!(
        gh(&s).pull(None).await.unwrap_err(),
        ConnectorError::Status { status: 404, .. }
    ));
    // 2xx but not an issue list
    let s = status_server(200, &[], "{\"message\":\"hi\"}").await;
    assert!(matches!(
        gh(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
    let s = status_server(
        200,
        &[],
        "[{\"number\":1,\"title\":\"t\",\"updated_at\":\"nope\"}]",
    )
    .await;
    assert!(matches!(
        gh(&s).pull(None).await.unwrap_err(),
        ConnectorError::InvalidResponse(_)
    ));
}

#[tokio::test]
async fn github_token_not_leaked() {
    let token = "ghp_secret_token";
    let c = GitHubConnector::new(token, "acme/api").with_base_url("http://127.0.0.1:9");
    assert!(!format!("{c:?}").contains(token));
    assert!(format!("{c:?}").contains("acme/api"));

    // connection refused
    let e = c.pull(None).await.unwrap_err();
    assert!(matches!(e, ConnectorError::Http(_)));
    assert!(!format!("{e:?}").contains(token));
    assert!(!e.to_string().contains(token));

    // error bodies that echo the token
    let s = status_server(401, &[], &format!("bad credentials: {token}")).await;
    let e = gh(&s).pull(None).await.unwrap_err();
    assert!(!format!("{e:?}").contains(token));
    assert!(!e.to_string().contains(token));

    // invalid JSON echoing the token never reaches the error
    let s = status_server(200, &[], &format!("{token} not json")).await;
    let e = gh(&s).pull(None).await.unwrap_err();
    assert!(!format!("{e:?}").contains(token));
}
