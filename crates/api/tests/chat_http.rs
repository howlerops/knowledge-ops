#![allow(clippy::unwrap_used)]
//! Thread, memory and capture endpoints: auth, validation and error shapes. The full
//! scenario is `m3_demo`.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use serde_json::{Value, json};

const BAD_ID: &str = "00000000-0000-7000-8000-000000000000";

async fn setup() -> (World, Fixture, String, String) {
    let w = World::new();
    let acme = w.tenant("acme").await;
    let (_, ann) = w.member(&acme, "Ann", None, &["member"]).await;
    let (_, ben) = w.member(&acme, "Ben", None, &["member"]).await;
    w.tenant_claim(
        &acme,
        acme.admin,
        "Acme renews every January.",
        claim("renewal", "January", "Acme renews every January."),
    )
    .await;
    (w, acme, ann, ben)
}

async fn status(
    w: &World,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let r = w.send(method, uri, token, body).await;
    let body = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    (r.status, body)
}

#[tokio::test]
async fn chat_routes_need_a_token_and_valid_input() {
    let (w, _, ann, _) = setup().await;
    for (method, uri) in [
        (Method::GET, "/v1/threads"),
        (Method::POST, "/v1/threads"),
        (Method::GET, "/v1/memory"),
        (Method::GET, "/v1/memory/settings"),
        (Method::GET, "/v1/people"),
        (Method::PUT, "/v1/turns/x/rating"),
    ] {
        let (s, _) = status(&w, method.clone(), uri, None, Some(json!({}))).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }

    let r = w
        .post("/v1/threads", &ann, json!({ "title": "Renewals" }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json()["title"], "Renewals");
    assert_eq!(r.json()["role"], "owner");
    assert_eq!(r.json()["shared"], false);

    // Bad ids and bodies are 400; unknown ones are 404.
    let (s, _) = status(&w, Method::GET, "/v1/threads/not-an-id", Some(&ann), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = status(
        &w,
        Method::GET,
        &format!("/v1/threads/{BAD_ID}"),
        Some(&ann),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = status(
        &w,
        Method::POST,
        &format!("/v1/threads/{BAD_ID}/ask"),
        Some(&ann),
        Some(json!({ "message": "hi" })),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = status(
        &w,
        Method::POST,
        &format!("/v1/threads/{id}/ask"),
        Some(&ann),
        Some(json!({ "message": "  " })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = status(
        &w,
        Method::PATCH,
        &format!("/v1/threads/{id}"),
        Some(&ann),
        Some(json!({ "title": " " })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, body) = status(
        &w,
        Method::PATCH,
        &format!("/v1/threads/{id}"),
        Some(&ann),
        Some(json!({ "title": "Renewal chat" })),
    )
    .await;
    assert_eq!(
        (s, &body["title"]),
        (StatusCode::OK, &json!("Renewal chat"))
    );
    let (s, _) = status(
        &w,
        Method::PUT,
        &format!("/v1/threads/{id}/people/{BAD_ID}"),
        Some(&ann),
        Some(json!({ "role": "viewer" })),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "sharing with someone unknown");
    let (s, _) = status(
        &w,
        Method::PUT,
        &format!("/v1/threads/{id}/people/{BAD_ID}"),
        Some(&ann),
        Some(json!({ "role": "owner" })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = status(
        &w,
        Method::DELETE,
        &format!("/v1/threads/{id}"),
        Some(&ann),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = status(
        &w,
        Method::GET,
        &format!("/v1/threads/{id}"),
        Some(&ann),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Captures, corrections and ratings of things that do not exist.
    let (s, _) = status(
        &w,
        Method::POST,
        &format!("/v1/captures/{BAD_ID}/save"),
        Some(&ann),
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = status(
        &w,
        Method::POST,
        &format!("/v1/captures/{BAD_ID}/dismiss"),
        Some(&ann),
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = status(
        &w,
        Method::POST,
        &format!("/v1/turns/{BAD_ID}/corrections"),
        Some(&ann),
        Some(json!({ "claim": BAD_ID, "correction": "x" })),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = status(
        &w,
        Method::PUT,
        &format!("/v1/turns/{BAD_ID}/rating"),
        Some(&ann),
        Some(json!({ "rating": "helpful" })),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = status(
        &w,
        Method::PUT,
        &format!("/v1/turns/{BAD_ID}/rating"),
        Some(&ann),
        Some(json!({ "rating": "meh" })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn memory_crud_settings_and_privacy() {
    let (w, _, ann, ben) = setup().await;
    let r = w
        .post(
            "/v1/memory",
            &ann,
            json!({ "kind": "working_context", "text": "I run EMEA renewals." }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json()["kind"], "working_context");
    let r = w
        .send(
            Method::PATCH,
            &format!("/v1/memory/{id}"),
            Some(&ann),
            Some(json!({ "text": "I run APAC renewals." })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["text"], "I run APAC renewals.");
    let (s, _) = status(
        &w,
        Method::POST,
        "/v1/memory",
        Some(&ann),
        Some(json!({ "text": "  " })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = status(
        &w,
        Method::POST,
        "/v1/memory",
        Some(&ann),
        Some(json!({ "text": "x".repeat(300) })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "too long");

    // Ben sees none of it and cannot touch it.
    assert_eq!(
        w.get("/v1/memory", &ben).await.json()["memories"],
        json!([])
    );
    let (s, _) = status(
        &w,
        Method::PATCH,
        &format!("/v1/memory/{id}"),
        Some(&ben),
        Some(json!({ "text": "x" })),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(
        w.get("/v1/memory", &ann).await.json()["memories"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // The switch: on by default; off keeps what exists and stops new ones.
    assert_eq!(
        w.get("/v1/memory/settings", &ann).await.json()["enabled"],
        true
    );
    let r = w
        .send(
            Method::PUT,
            "/v1/memory/settings",
            Some(&ann),
            Some(json!({ "enabled": false })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        w.get("/v1/memory/settings", &ann).await.json()["enabled"],
        false
    );
    assert_eq!(
        w.get("/v1/memory/settings", &ben).await.json()["enabled"],
        true
    );
    assert_eq!(
        w.get("/v1/memory", &ann).await.json()["memories"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let r = w
        .send(
            Method::DELETE,
            &format!("/v1/memory/{id}"),
            Some(&ann),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let (s, _) = status(
        &w,
        Method::DELETE,
        &format!("/v1/memory/{id}"),
        Some(&ann),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn people_lists_names_only_and_never_the_caller() {
    let (w, _, ann, _) = setup().await;
    let r = w.get("/v1/people?q=", &ann).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let people = r.json()["people"].as_array().unwrap().clone();
    let names: Vec<&str> = people
        .iter()
        .map(|p| p["display_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Ada Admin", "Ben"]);
    assert!(people.iter().all(|p| p.as_object().unwrap().len() == 2));
    let r = w.get("/v1/people?q=ADA", &ann).await;
    assert_eq!(r.json()["people"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn mcp_ask_in_a_thread_returns_the_thread() {
    let (w, _, ann, _) = setup().await;
    let r = w.post("/v1/threads", &ann, json!({})).await;
    let thread = r.json()["id"].as_str().unwrap().to_owned();
    let res = w
        .tool(
            &ann,
            "ask",
            json!({ "question": "When does Acme renew?", "thread": thread }),
        )
        .await;
    assert_eq!(res["isError"], false, "{res}");
    assert_eq!(res["structuredContent"]["thread"], thread.as_str());
    assert!(res["structuredContent"]["Answered"].is_object(), "{res}");
    let r = w.get(&format!("/v1/threads/{thread}"), &ann).await;
    assert_eq!(r.json()["turns"].as_array().unwrap().len(), 1);

    // Without a thread nothing changes: no `thread` in the result.
    let res = w
        .tool(&ann, "ask", json!({ "question": "When does Acme renew?" }))
        .await;
    assert!(res["structuredContent"].get("thread").is_none());
    let res = w
        .tool(
            &ann,
            "ask",
            json!({ "question": "hello", "thread": BAD_ID }),
        )
        .await;
    assert_eq!(res["isError"], true);
    let res = w
        .tool(
            &ann,
            "ask",
            json!({ "question": "hello", "thread": "nope" }),
        )
        .await;
    assert_eq!(res["isError"], true);
}

#[tokio::test]
async fn search_returns_knowledge_only() {
    let (w, acme, ann, _) = setup().await;
    // A thread with a turn whose message shares words with the claim, and a queued
    // question (nothing matches zzquux).
    let r = w
        .post("/v1/threads", &ann, json!({ "title": "renews thread" }))
        .await;
    let thread = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .post(
            &format!("/v1/threads/{thread}/ask"),
            &ann,
            json!({ "message": "When does Acme renew? renews" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w
        .post(
            "/v1/ask",
            &ann,
            json!({ "question": "zzquux renews unknown" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let r = w
        .get("/v1/search?q=renews&limit=50", &acme.admin_token)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let nodes = r.json()["nodes"].as_array().unwrap().clone();
    assert!(
        nodes.iter().any(|n| n["type"] == "Claim"),
        "claims are found: {nodes:?}"
    );
    let allowed = [
        "Claim", "Customer", "Topic", "Document", "Person", "Company", "Contract",
    ];
    for n in &nodes {
        let ty = n["type"].as_str().unwrap();
        assert!(allowed.contains(&ty), "search returned a {ty}: {n}");
    }
    // The same through MCP.
    let out = w
        .tool(
            &acme.admin_token,
            "search",
            json!({ "query": "renews", "limit": 50 }),
        )
        .await;
    let text = out.to_string();
    for ty in ["\"Turn\"", "\"Thread\"", "\"Question\"", "\"OntologyType\""] {
        assert!(!text.contains(ty), "mcp search returned {ty}");
    }
    let r = w
        .get("/v1/search?q=zzquux&limit=50", &acme.admin_token)
        .await;
    assert!(
        r.json()["nodes"].as_array().unwrap().is_empty(),
        "{}",
        r.text()
    );
}
