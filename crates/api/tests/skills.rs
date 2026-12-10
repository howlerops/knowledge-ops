#![allow(clippy::unwrap_used)]
//! Connector and skill endpoints (spec 0026): auth, validation, secrets, MCP tools.

mod common;

use axum::http::StatusCode;
use common::*;
use ko_connectors::Page;
use ko_kernel::{Role, RoleId};
use ko_store::Ref;
use serde_json::{Value, json};

async fn role_id(w: &World, f: &Fixture, name: &str) -> RoleId {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let view = rt.graph.view(&rt.system_ctx(), &Ref::main()).await.unwrap();
    view.records::<Role>()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.get().value.name == name)
        .unwrap()
        .get()
        .value
        .id
}

fn tracker() -> std::sync::Arc<PagedConnector> {
    PagedConnector::new(
        "tracker",
        vec![Page {
            items: vec![issue("t#1", "Acme pays net 30.", false, false)],
            next_cursor: Some("1".to_owned()),
            done: true,
        }],
    )
}

fn skill_body(role: RoleId, name: &str) -> Value {
    json!({
        "name": name,
        "instructions": "Summarise the open disagreements.",
        "tools": ["list_conflicts"],
        "triggers": ["on_demand"],
        "delivery": ["app"],
        "audience_roles": [role],
    })
}

#[tokio::test]
async fn connectors_admin_only_and_no_secrets() {
    let c = tracker();
    let w = World::with_connectors(vec![c.clone()]);
    let acme = w.tenant("acme").await;
    let (_, ann) = w.member(&acme, "Ann", None, &["member"]).await;
    let admin = acme.admin_token.clone();

    // Members cannot see or trigger connectors; nothing says whether one exists.
    assert_eq!(
        w.get("/v1/connectors", &ann).await.status,
        StatusCode::FORBIDDEN
    );
    let r = w.post("/v1/connectors/tracker/sync", &ann, json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.post("/v1/connectors/other/sync", &ann, json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.get("/v1/connectors", "nope").await.status,
        StatusCode::UNAUTHORIZED
    );

    let r = w.get("/v1/connectors", &admin).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let list = r.json()["connectors"].as_array().unwrap().clone();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["name"], "tracker");
    assert!(list[0]["cursor"].is_null() && list[0]["last_sync"].is_null());

    let r = w.post("/v1/connectors/other/sync", &admin, json!({})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    w.script_ok(extraction(vec![]));
    let r = w
        .post("/v1/connectors/tracker/sync", &admin, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());

    let r = w.get("/v1/connectors", &admin).await;
    let body = r.text();
    let last = &r.json()["connectors"][0]["last_sync"];
    assert_eq!(last["documents_created"], 1, "{body}");
    assert_eq!(last["new_sources"], 1);
    assert_eq!(last["done"], true);
    assert_eq!(last["failed"], false);
    // The cursor is an opaque string; no token or connector internals appear anywhere.
    assert_eq!(r.json()["connectors"][0]["cursor"], "1");
    for text in [body, w.get("/v1/ledger?limit=100", &admin).await.text()] {
        assert!(!text.contains(c.secret), "{text}");
    }
}

#[tokio::test]
async fn skills_crud_run_and_inbox_over_http() {
    let w = World::new();
    let acme = w.tenant("acme").await;
    let admin = acme.admin_token.clone();
    let (ann_id, ann) = w.member(&acme, "Ann", None, &["member"]).await;
    let (_, lena) = w.member(&acme, "Lena", None, &["lead"]).await;
    let member = role_id(&w, &acme, "member").await;
    let id = ko_kernel::SkillId::new();
    let uri = format!("/v1/skills/{id}");

    // Only people who may manage skills can write them.
    let r = w
        .send(
            axum::http::Method::PUT,
            &uri,
            Some(&ann),
            Some(skill_body(member, "Digest")),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Validation: a bad cron and an unknown tool are reported together.
    let mut bad = skill_body(member, "Bad");
    bad["triggers"] = json!([{ "schedule": { "cron": "nonsense" } }]);
    bad["tools"] = json!(["teleport"]);
    let r = w
        .send(axum::http::Method::PUT, &uri, Some(&lena), Some(bad))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    assert_eq!(r.json()["code"], "invalid_skill");
    assert_eq!(r.json()["details"]["issues"].as_array().unwrap().len(), 2);
    // An outbound action nobody allowed is refused too.
    let mut acts = skill_body(member, "Acts");
    acts["actions"] = json!(["slack.post"]);
    let r = w
        .send(axum::http::Method::PUT, &uri, Some(&lena), Some(acts))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    let r = w
        .send(
            axum::http::Method::PUT,
            &uri,
            Some(&lena),
            Some(skill_body(member, "Digest")),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["name"], "Digest");

    // Reading and running.
    let r = w.get("/v1/skills", &ann).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let skills = r.json()["skills"].as_array().unwrap().clone();
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0]["id"], json!(id));

    let r = w.post(&format!("{uri}/run"), &ann, json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(
        r.json()["output"]
            .as_str()
            .unwrap()
            .contains("Open conflicts: 0")
    );
    assert_eq!(r.json()["delivered"], json!(["app"]));
    // The admin is not in the audience (role member only).
    let r = w.post(&format!("{uri}/run"), &admin, json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(r.json()["code"], "not_in_audience");
    let r = w
        .post(
            &format!("/v1/skills/{}/run", ko_kernel::SkillId::new()),
            &ann,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.post("/v1/skills/not-an-id/run", &ann, json!({})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // The inbox is the caller's own, newest first, and honours the limit.
    let r = w.post(&format!("{uri}/run"), &ann, json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w.get("/v1/inbox", &ann).await;
    assert_eq!(
        r.json()["inbox"].as_array().unwrap().len(),
        2,
        "{}",
        r.text()
    );
    let r = w.get("/v1/inbox?limit=1", &ann).await;
    assert_eq!(r.json()["inbox"].as_array().unwrap().len(), 1);
    assert!(!r.text().contains(&ann_id.to_string()), "{}", r.text());
    for token in [&admin, &lena] {
        let r = w.get("/v1/inbox", token).await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(r.json()["inbox"].as_array().unwrap().is_empty());
    }

    // Briefs: ready-made, validated, ManageSkill only.
    let brief = json!({ "name": "Weekly", "cron": "0 9 * * 1", "roles": ["member"] });
    let r = w.post("/v1/briefs", &ann, brief.clone()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .post(
            "/v1/briefs",
            &lena,
            json!({ "name": "W", "cron": "bad", "roles": ["member"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .post(
            "/v1/briefs",
            &lena,
            json!({ "name": "W", "cron": "0 9 * * 1", "roles": ["ghost"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w.post("/v1/briefs", &lena, brief).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let r = w.get("/v1/skills", &ann).await;
    assert_eq!(r.json()["skills"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn mcp_skill_tools() {
    let w = World::new();
    let acme = w.tenant("acme").await;
    let (_, ann) = w.member(&acme, "Ann", None, &["member"]).await;
    let (_, lena) = w.member(&acme, "Lena", None, &["lead"]).await;
    let member = role_id(&w, &acme, "member").await;
    let id = ko_kernel::SkillId::new();
    let r = w
        .send(
            axum::http::Method::PUT,
            &format!("/v1/skills/{id}"),
            Some(&lena),
            Some(skill_body(member, "Digest")),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let r = w
        .rpc(
            &ann,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
        )
        .await;
    let names: Vec<String> = r.json()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for tool in ["list_skills", "run_skill", "inbox"] {
        assert!(names.iter().any(|n| n == tool), "{names:?}");
    }

    let listed = w.tool(&ann, "list_skills", json!({})).await;
    assert_eq!(listed["isError"], false);
    assert_eq!(listed["structuredContent"]["skills"][0]["id"], json!(id));

    let empty = w.tool(&ann, "inbox", json!({})).await;
    assert!(
        empty["structuredContent"]["inbox"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let run = w.tool(&ann, "run_skill", json!({ "id": id })).await;
    assert_eq!(run["isError"], false, "{run}");
    assert!(
        run["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Open conflicts")
    );
    let inbox = w.tool(&ann, "inbox", json!({ "limit": 5 })).await;
    assert_eq!(
        inbox["structuredContent"]["inbox"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Same rules as HTTP: not in the audience, unknown skill, someone else's inbox.
    let denied = w
        .tool(&acme.admin_token, "run_skill", json!({ "id": id }))
        .await;
    assert_eq!(denied["isError"], true);
    let unknown = w
        .tool(
            &ann,
            "run_skill",
            json!({ "id": ko_kernel::SkillId::new() }),
        )
        .await;
    assert_eq!(unknown["isError"], true);
    let bad = w.tool(&ann, "run_skill", json!({ "id": "x" })).await;
    assert_eq!(bad["isError"], true);
    let other = w.tool(&lena, "inbox", json!({})).await;
    assert!(
        other["structuredContent"]["inbox"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
