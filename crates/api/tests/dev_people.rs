#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 0223: who has the dev panel is kept in an in-app list that operators (named in the
//! server settings only) change, with an audit of every change. People in `KO_DEV_ACCESS` are
//! engineers and cannot be changed in the app.

mod common;
mod dev_kit;

use axum::http::{Method, StatusCode};
use dev_kit::{Kit, Opts, PgSchema, good_bundle, opened};
use ko_api::{DevLimits, dev_from};
use serde_json::{Value, json};

const ENG: &str = "acme:eng@example.com";
const OWNER: &str = "acme:owner@example.com";

fn opts() -> Opts {
    Opts::new(ENG).operators(OWNER).limits(DevLimits {
        max_running: 5,
        ..DevLimits::default()
    })
}

async fn me(k: &Kit, token: &str) -> Value {
    k.get("/v1/me", token).await.json()
}

#[tokio::test]
async fn a_person_added_in_the_app_gets_access_without_a_restart() {
    let k = Kit::start(opts());
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, ada) = k.person(&f, "Ada", "Ada@Example.com").await;
    assert_eq!(me(&k, &ada).await["dev_access"], json!(false));
    assert_eq!(
        k.get("/v1/dev/requests", &ada).await.status,
        StatusCode::NOT_FOUND
    );
    // The address is stored normalised; the person's own capitals do not matter.
    let e = k
        .grant(&owner, "acme", "ADA@example.com", "shaper", None)
        .await;
    assert_eq!(e["email"], json!("ada@example.com"));
    assert_eq!(e["source"], json!("app"));
    assert!(e["id"].as_str().unwrap().starts_with("da_"), "{e}");
    let m = me(&k, &ada).await;
    assert_eq!(
        (m["dev_access"].clone(), m["dev_role"].clone()),
        (json!(true), json!("shaper"))
    );
    assert_eq!(k.get("/v1/dev/requests", &ada).await.status, StatusCode::OK);
    k.file(&ada).await;
    // The same address in another workspace has nothing.
    let g = k.w.tenant("globex").await;
    let (_, ada_g) = k.person(&g, "AdaG", "ada@example.com").await;
    assert_eq!(me(&k, &ada_g).await["dev_role"], Value::Null);
}

#[tokio::test]
async fn removing_a_person_ends_access_and_their_canary_at_once() {
    let k = Kit::start(opts().canary());
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, ada) = k.person(&f, "Ada", "ada@example.com").await;
    let entry = k
        .grant(&owner, "acme", "ada@example.com", "shaper", None)
        .await;
    let (id, _) = k.file_approved(&ada).await;
    let (canary, _) = k.upload_bundle(&id, good_bundle("ada")).await;
    k.result(&id, &opened(&id, 1, Some(&canary))).await;
    let r = k
        .post("/v1/dev/canary", &ada, json!({ "canary_id": canary }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let cookie = [("cookie", format!("ko_canary={canary}"))];
    let page = k.call(Method::GET, "/", Some(&ada), None, &cookie).await;
    assert_eq!(page.text(), "<title>CANARY-ada</title>");

    let r = k
        .delete(
            &format!("/v1/dev/access/{}", entry["id"].as_str().unwrap()),
            &owner,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json(), json!({ "removed": true }));
    // The next request: no panel, the normal app, and their request is closed to them.
    let page = k.call(Method::GET, "/", Some(&ada), None, &cookie).await;
    assert_eq!(page.text(), "<title>NORMAL-UI</title>");
    assert!(page.headers.get("x-ko-canary").is_none());
    assert_eq!(me(&k, &ada).await["dev_role"], Value::Null);
    for uri in [
        "/v1/dev/requests".to_owned(),
        format!("/v1/dev/requests/{id}"),
    ] {
        assert_eq!(
            k.get(&uri, &ada).await.status,
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }
    // The request is still there, and still theirs when access comes back.
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    assert_eq!(k.request(&eng, &id).await["mine"], json!(false));
    k.grant(&owner, "acme", "ada@example.com", "shaper", None)
        .await;
    assert_eq!(k.request(&ada, &id).await["mine"], json!(true));
}

#[tokio::test]
async fn server_settings_people_are_engineers_and_cannot_be_changed_in_the_app() {
    let k = Kit::start(opts());
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    k.file_approved(&eng).await;
    let list = k.get("/v1/dev/access", &owner).await.json();
    assert_eq!(
        list["people"][0],
        json!({
            "id": "env:1",
            "tenant_slug": "acme",
            "email": "eng@example.com",
            "role": "engineer",
            "monthly_runs": null,
            "runs_this_month": 1,
            "source": "server_settings",
            "added_at": null,
            "updated_at": null,
        })
    );
    assert_eq!(list["default_monthly_runs"], json!(10));
    assert_eq!(list["everyone_monthly_runs"], json!(40));
    assert_eq!(list["everyone_used"], json!(1));
    for (m, body) in [
        (Method::PATCH, Some(json!({ "role": "shaper" }))),
        (Method::DELETE, None),
    ] {
        let r = k
            .call(
                m,
                "/v1/dev/access/env:1",
                Some(&owner),
                body.map(|b| b.to_string().into_bytes()),
                &[],
            )
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT);
        assert_eq!(r.json()["code"], json!("wrong_state"));
        assert_eq!(
            r.json()["error"],
            json!("This person is listed in the server settings. Change them there.")
        );
    }
    // Adding them to the table too is refused, and a table entry never makes them a shaper.
    let r = k
        .post(
            "/v1/dev/access",
            &owner,
            json!({ "tenant_slug": "acme", "email": "eng@example.com", "role": "shaper" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], json!("already_listed"));
    assert_eq!(me(&k, &eng).await["dev_role"], json!("engineer"));
}

#[tokio::test]
async fn only_operators_reach_the_access_routes_and_everyone_else_gets_404() {
    let k = Kit::start(opts());
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (_, plain) = k.person(&f, "Plain", "plain@example.com").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let unknown = k.get("/v1/dev/nothing", &eng).await;
    let routes = [
        (Method::GET, "/v1/dev/access"),
        (Method::POST, "/v1/dev/access"),
        (Method::GET, "/v1/dev/access/audit"),
        (Method::PATCH, "/v1/dev/access/da_x"),
        (Method::DELETE, "/v1/dev/access/da_x"),
    ];
    for token in [
        Some(eng.as_str()),
        Some(plain.as_str()),
        Some(f.admin_token.as_str()),
        Some("nope"),
        None,
    ] {
        for (m, uri) in &routes {
            let r = k
                .call(m.clone(), uri, token, Some(b"{}".to_vec()), &[])
                .await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{m} {uri} {token:?}");
            assert_eq!(r.body, unknown.body, "{m} {uri}");
        }
    }
    assert_eq!(k.get("/v1/dev/access", &owner).await.status, StatusCode::OK);
    // An operator without a role has no request routes.
    assert_eq!(
        k.get("/v1/dev/requests", &owner).await.status,
        StatusCode::NOT_FOUND
    );
    // With no operators set, nobody reaches them.
    let k = Kit::start(Opts::new(ENG));
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    assert_eq!(
        k.get("/v1/dev/access", &owner).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn an_operator_cannot_be_made_in_the_app() {
    let k = Kit::start(opts());
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, bo) = k.person(&f, "Bo", "bo@example.com").await;
    for body in [
        json!({ "tenant_slug": "acme", "email": "bo@example.com", "role": "operator" }),
        json!({ "tenant_slug": "acme", "email": "bo@example.com", "role": "engineer", "operator": true }),
    ] {
        let r = k.post("/v1/dev/access", &owner, body.clone()).await;
        assert!(
            r.status == StatusCode::UNPROCESSABLE_ENTITY || r.status == StatusCode::BAD_REQUEST,
            "{body}: {}",
            r.status
        );
    }
    let e = k
        .grant(&owner, "acme", "bo@example.com", "engineer", None)
        .await;
    let r = k
        .patch(
            &format!("/v1/dev/access/{}", e["id"].as_str().unwrap()),
            &owner,
            json!({ "role": "operator" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let m = me(&k, &bo).await;
    assert_eq!(
        (m["dev_role"].clone(), m["dev_operator"].clone()),
        (json!("engineer"), json!(false))
    );
    assert_eq!(
        k.get("/v1/dev/access", &bo).await.status,
        StatusCode::NOT_FOUND
    );
}

#[test]
fn a_malformed_operator_list_stops_the_server_naming_the_position() {
    let get =
        |value: &'static str| move |n: &str| (n == "KO_DEV_OPERATORS").then(|| value.to_owned());
    assert!(dev_from(&get("acme:a@example.com, globex:b@example.com")).is_ok());
    let e = dev_from(&get("acme:a@example.com,secret-person-value")).unwrap_err();
    assert!(e.0.contains("KO_DEV_OPERATORS") && e.0.contains('2'), "{e}");
    assert!(!e.0.contains("secret-person-value"), "{e}");
    assert!(!e.0.contains("KO_DEV_ACCESS"), "{e}");
}

#[tokio::test]
async fn unknown_workspace_bad_email_and_duplicates_are_refused() {
    let k = Kit::start(opts());
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let add = |body: Value| k.post("/v1/dev/access", &owner, body);
    let r =
        add(json!({ "tenant_slug": "nowhere", "email": "a@example.com", "role": "shaper" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.json()["code"], json!("unknown_workspace"));
    let r = add(json!({ "tenant_slug": "Not A Slug", "email": "a@example.com", "role": "shaper" }))
        .await;
    assert_eq!(r.json()["code"], json!("unknown_workspace"));
    for email in [
        "not-an-address",
        "a@",
        "@example.com",
        "a b@example.com",
        "",
    ] {
        let r = add(json!({ "tenant_slug": "acme", "email": email, "role": "shaper" })).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{email}");
        assert_eq!(r.json()["code"], json!("invalid_request"), "{email}");
        assert!(
            r.json()["error"].as_str().unwrap().contains("email"),
            "{email}"
        );
    }
    for runs in [json!(-1), json!(1001), json!(1.5), json!("ten")] {
        let r = add(json!({ "tenant_slug": "acme", "email": "a@example.com", "role": "shaper", "monthly_runs": runs })).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{runs}");
    }
    k.grant(&owner, "acme", "a@example.com", "shaper", Some(0))
        .await;
    let r =
        add(json!({ "tenant_slug": "acme", "email": "A@Example.com", "role": "engineer" })).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], json!("already_listed"));
    assert_eq!(
        k.get("/v1/dev/access", &owner).await.json()["people"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn each_change_writes_one_audit_row_and_one_ledger_event_without_an_address() {
    let k = Kit::start(opts());
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let e = k
        .grant(&owner, "acme", "unique-ada-77@example.com", "shaper", None)
        .await;
    let id = e["id"].as_str().unwrap().to_owned();
    let r = k
        .patch(
            &format!("/v1/dev/access/{id}"),
            &owner,
            json!({ "role": "engineer", "monthly_runs": 20 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        (r.json()["role"].clone(), r.json()["monthly_runs"].clone()),
        (json!("engineer"), json!(20))
    );
    let r = k
        .patch(
            &format!("/v1/dev/access/{id}"),
            &owner,
            json!({ "monthly_runs": null }),
        )
        .await;
    assert_eq!(r.json()["monthly_runs"], Value::Null);
    k.delete(&format!("/v1/dev/access/{id}"), &owner).await;
    let audit = k.get("/v1/dev/access/audit?limit=10", &owner).await.json();
    let changes = audit["changes"].as_array().unwrap();
    assert_eq!(
        changes
            .iter()
            .map(|c| c["action"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["removed", "changed", "changed", "added"]
    );
    assert_eq!(changes[3]["by"], json!("owner@example.com"));
    assert_eq!(
        (
            changes[2]["role_before"].clone(),
            changes[2]["role"].clone()
        ),
        (json!("shaper"), json!("engineer"))
    );
    assert_eq!(
        (
            changes[1]["monthly_runs_before"].clone(),
            changes[1]["monthly_runs"].clone()
        ),
        (json!(20), Value::Null)
    );
    assert_eq!(
        k.get("/v1/dev/access/audit?limit=0", &owner).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // One ledger event each, in the operator's workspace, never the address.
    let ledger = k.ledger(&f).await;
    let kinds: Vec<&str> = ledger.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "dev_access.added",
            "dev_access.changed",
            "dev_access.changed",
            "dev_access.removed"
        ]
    );
    assert!(!k.w.history_contains(&f, "unique-ada-77").await);
}

#[tokio::test]
async fn a_change_to_the_same_values_writes_nothing() {
    let k = Kit::start(opts());
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let e = k
        .grant(&owner, "acme", "ada@example.com", "shaper", Some(3))
        .await;
    let id = e["id"].as_str().unwrap().to_owned();
    for body in [
        json!({ "role": "shaper" }),
        json!({ "monthly_runs": 3 }),
        json!({}),
    ] {
        let r = k
            .patch(&format!("/v1/dev/access/{id}"), &owner, body.clone())
            .await;
        assert_eq!(r.status, StatusCode::OK, "{body}: {}", r.text());
        assert_eq!(r.json()["updated_at"], e["updated_at"]);
    }
    let audit = k.get("/v1/dev/access/audit", &owner).await.json();
    assert_eq!(audit["changes"].as_array().unwrap().len(), 1);
    assert_eq!(k.ledger_kinds(&f).await, ["dev_access.added"]);
}

#[tokio::test]
async fn a_persons_monthly_builds_override_the_default_and_zero_blocks() {
    let k = Kit::start(opts());
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, ada) = k.person(&f, "Ada", "ada@example.com").await;
    let (_, bo) = k.person(&f, "Bo", "bo@example.com").await;
    let e = k
        .grant(&owner, "acme", "ada@example.com", "shaper", Some(1))
        .await;
    k.grant(&owner, "acme", "bo@example.com", "shaper", Some(0))
        .await;
    k.file_approved(&ada).await;
    let id = k.file(&ada).await;
    let r = k.approve(&ada, &id).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.json()["details"]["scope"], json!("person"));
    // Zero: filing works, building does not.
    let b = k.file(&bo).await;
    assert_eq!(
        k.approve(&bo, &b).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        k.get("/v1/dev/requests", &bo).await.json()["budget"]["runs_limit"],
        json!(0)
    );
    // Back to the default (10).
    k.patch(
        &format!("/v1/dev/access/{}", e["id"].as_str().unwrap()),
        &owner,
        json!({ "monthly_runs": null }),
    )
    .await;
    assert_eq!(k.approve(&ada, &id).await.status, StatusCode::OK);
    let people = k.get("/v1/dev/access", &owner).await.json()["people"].clone();
    let ada_row = people
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["email"] == json!("ada@example.com"))
        .unwrap()
        .clone();
    assert_eq!(ada_row["runs_this_month"], json!(2));
}

#[tokio::test]
async fn a_shaper_cannot_widen_or_list_everyone() {
    let k = Kit::start(opts());
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (_, ada) = k.person(&f, "Ada", "ada@example.com").await;
    k.grant(&owner, "acme", "ada@example.com", "shaper", None)
        .await;
    let theirs = k.file(&eng).await;
    let mine = k.file(&ada).await;
    assert_eq!(k.request(&ada, &mine).await["lane"], json!("ui"));
    for id in [&mine, &theirs] {
        let r = k
            .post(
                &format!("/v1/dev/requests/{id}/lane"),
                &ada,
                json!({ "lane": "wide" }),
            )
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(
        k.get(&format!("/v1/dev/requests/{theirs}"), &ada)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let all = k.get("/v1/dev/requests?scope=all", &ada).await.json();
    let ids: Vec<&str> = all["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [mine.as_str()]);
    // An engineer's own requests start on the ui lane too.
    assert_eq!(k.request(&eng, &theirs).await["lane"], json!("ui"));
}

#[tokio::test]
async fn me_carries_role_and_operator() {
    let k = Kit::start(Opts::new(ENG).operators("acme:owner@example.com,acme:eng@example.com"));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, ada) = k.person(&f, "Ada", "ada@example.com").await;
    let (_, plain) = k.person(&f, "Plain", "plain@example.com").await;
    k.grant(&owner, "acme", "ada@example.com", "engineer", None)
        .await;
    let fields = |v: Value| {
        (
            v["dev_role"].clone(),
            v["dev_operator"].clone(),
            v["dev_access"].clone(),
        )
    };
    assert_eq!(
        fields(me(&k, &eng).await),
        (json!("engineer"), json!(true), json!(true))
    );
    assert_eq!(
        fields(me(&k, &owner).await),
        (Value::Null, json!(true), json!(false))
    );
    assert_eq!(
        fields(me(&k, &ada).await),
        (json!("engineer"), json!(false), json!(true))
    );
    assert_eq!(
        fields(me(&k, &plain).await),
        (Value::Null, json!(false), json!(false))
    );
}

#[tokio::test]
async fn the_access_list_survives_a_restart_on_postgres() {
    let Some(db) = PgSchema::new("the_access_list_survives_a_restart_on_postgres").await else {
        return;
    };
    let k = Kit::start(opts().store(db.store().await));
    let f = k.w.tenant("acme").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, ada) = k.person(&f, "Ada", "ada@example.com").await;
    k.grant(&owner, "acme", "ada@example.com", "shaper", Some(4))
        .await;
    let before = k.get("/v1/dev/access", &owner).await.json();
    let k = k.restart(opts().store(db.store().await));
    assert_eq!(k.get("/v1/dev/access", &owner).await.json(), before);
    assert_eq!(me(&k, &ada).await["dev_role"], json!("shaper"));
    assert_eq!(
        k.get("/v1/dev/access/audit", &owner).await.json()["changes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    drop(k);
    db.drop_all().await;
}

/// Spec 0237: the operator's lists follow an address the operator changed.
#[test]
fn the_operators_lists_follow_a_changed_address() {
    let from = |move_to: &'static str| {
        dev_from(&move |n: &str| {
            match n {
                "KO_DEV_ACCESS" | "KO_DEV_OPERATORS" => Some("acme:jo@example.com"),
                "KO_DEV_TENANT" => Some("acme"),
                "KO_WORKSPACE_ADMIN_EMAIL" => Some("jo@example.com"),
                "KO_BOOTSTRAP_ADMIN_MOVE_TO" => Some(move_to),
                _ => None,
            }
            .map(str::to_owned)
        })
        .unwrap()
    };
    let moved = from("jo+sample@example.com");
    for list in [&moved.access, &moved.operators] {
        assert!(list.allows("acme", "jo+sample@example.com"));
        assert!(!list.allows("main", "jo@example.com"));
    }
    assert!(!from("").access.allows("acme", "jo+sample@example.com"));
}
