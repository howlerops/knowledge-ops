#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The tenant switch for local code mods (spec 0119): default, who may change it, the audit
//! entries, the load reports, bounds, and tenancy. It is a policy the client obeys; nothing
//! here tests enforcement because there is none.

mod common;

use axum::http::StatusCode;
use common::{Fixture, World};
use serde_json::{Value, json};

async fn audit(w: &World, f: &Fixture, action: &str) -> Vec<Value> {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys).unwrap();
    store
        .nodes_by_type(
            &sys,
            &ko_store::Ref::main(),
            &ko_kernel::TypeName::new("AuditEntry"),
        )
        .await
        .unwrap()
        .iter()
        .filter(|n| n.props["action"] == action)
        .map(|n| json!(n.props))
        .collect()
}

fn report() -> Value {
    json!({ "name": "My Tweaks", "version": "1.2.0", "capabilities": ["ui.theme", "net:example"] })
}

#[tokio::test]
async fn default_read_and_change() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, member) = w.member(&f, "Mia", None, &[]).await;

    let r = w.get("/v1/admin/local-mods", &member).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["local_mods"], "allowed");
    assert_eq!(r.json()["enforcement"], "client_policy");
    let me = w.get("/v1/me", &member).await.json();
    assert_eq!(me["local_mods"], "allowed");

    // A non-admin cannot change it, and nothing is stored.
    let r = w
        .put(
            "/v1/admin/local-mods",
            &member,
            json!({"local_mods": "off"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.get("/v1/admin/local-mods", &member).await.json()["local_mods"],
        "allowed"
    );

    // Bad values are 400.
    for b in [
        json!({"local_mods": "maybe"}),
        json!({}),
        json!({"local_mods":"off","x":1}),
    ] {
        let r = w.put("/v1/admin/local-mods", &f.admin_token, b).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    }
    assert!(audit(&w, &f, "local_mods.set").await.is_empty());

    // The admin changes it; the member sees it; an entry has old and new.
    let r = w
        .put(
            "/v1/admin/local-mods",
            &f.admin_token,
            json!({"local_mods": "off"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["local_mods"], "off");
    assert_eq!(
        w.get("/v1/admin/local-mods", &member).await.json()["local_mods"],
        "off"
    );
    assert_eq!(w.get("/v1/me", &member).await.json()["local_mods"], "off");
    let entries = audit(&w, &f, "local_mods.set").await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["detail"]["old"], "allowed");
    assert_eq!(entries[0]["detail"]["new"], "off");
    assert_eq!(entries[0]["by"], json!(f.admin));

    // The same value again writes nothing; changing back records off -> allowed.
    w.put(
        "/v1/admin/local-mods",
        &f.admin_token,
        json!({"local_mods": "off"}),
    )
    .await;
    assert_eq!(audit(&w, &f, "local_mods.set").await.len(), 1);
    w.put(
        "/v1/admin/local-mods",
        &f.admin_token,
        json!({"local_mods": "allowed"}),
    )
    .await;
    let entries = audit(&w, &f, "local_mods.set").await;
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .any(|e| e["detail"]["old"] == "off" && e["detail"]["new"] == "allowed")
    );

    // The ledger shows the change.
    let ledger = w.get("/v1/audit", &f.admin_token).await.text();
    assert!(
        ledger.contains("local_mods.set old=allowed new=off"),
        "{ledger}"
    );
}

#[tokio::test]
async fn reports_off_allowed_and_tenancy() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let g = w.tenant("globex").await;
    let (_, member) = w.member(&f, "Mia", None, &[]).await;

    // Allowed: stored, and the admin lists it; a member cannot.
    let r = w.post("/v1/me/local-mods/loaded", &member, report()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(audit(&w, &f, "local_mods.loaded").await.len(), 1);
    let r = w.get("/v1/admin/local-mods/loaded", &member).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let list = w
        .get("/v1/admin/local-mods/loaded", &f.admin_token)
        .await
        .json();
    let rows = list["loaded"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{list}");
    assert_eq!(rows[0]["name"], "My Tweaks");
    assert_eq!(rows[0]["version"], "1.2.0");
    assert_eq!(rows[0]["capabilities"], json!(["net:example", "ui.theme"]));
    // Another tenant's admin sees nothing, and its setting is its own.
    let other = w
        .get("/v1/admin/local-mods/loaded", &g.admin_token)
        .await
        .json();
    assert!(other["loaded"].as_array().unwrap().is_empty());
    w.put(
        "/v1/admin/local-mods",
        &f.admin_token,
        json!({"local_mods": "off"}),
    )
    .await;
    assert_eq!(
        w.get("/v1/admin/local-mods", &g.admin_token).await.json()["local_mods"],
        "allowed"
    );
    assert!(audit(&w, &g, "local_mods.set").await.is_empty());

    // Off: refused, audited, not stored.
    let r = w.post("/v1/me/local-mods/loaded", &member, report()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.json()["code"], "local_mods_off");
    assert_eq!(audit(&w, &f, "local_mods.load_refused").await.len(), 1);
    assert_eq!(audit(&w, &f, "local_mods.loaded").await.len(), 1);
    // The other tenant still accepts.
    let (_, gm) = w.member(&g, "Gus", None, &[]).await;
    assert_eq!(
        w.post("/v1/me/local-mods/loaded", &gm, report())
            .await
            .status,
        StatusCode::CREATED
    );
    assert_eq!(
        w.get("/v1/admin/local-mods/loaded", &f.admin_token)
            .await
            .json()["loaded"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn bad_reports_are_400_and_store_nothing() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, member) = w.member(&f, "Mia", None, &[]).await;
    let many: Vec<String> = (0..33).map(|i| format!("cap{i}")).collect();
    let bad = [
        json!({"name": "", "version": "1", "capabilities": []}),
        json!({"name": "x".repeat(65), "version": "1", "capabilities": []}),
        json!({"name": "a/b", "version": "1", "capabilities": []}),
        json!({"name": "ok", "version": "v".repeat(33), "capabilities": []}),
        json!({"name": "ok", "version": "1", "capabilities": many}),
        json!({"name": "ok", "version": "1", "capabilities": ["a".repeat(65)]}),
        json!({"name": "ok", "version": "1", "capabilities": ["a", "a"]}),
        json!({"name": "ok", "version": "1", "capabilities": ["../etc"]}),
        json!({"name": "ok", "version": "1", "capabilities": [], "code": "alert(1)"}),
        json!({"name": "ok", "version": "1"}),
        json!({"name": 5, "version": "1", "capabilities": []}),
    ];
    for b in bad {
        let r = w.post("/v1/me/local-mods/loaded", &member, b.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{b}: {}", r.text());
    }
    assert!(audit(&w, &f, "local_mods.loaded").await.is_empty());
    // The limits themselves are accepted.
    let caps: Vec<String> = (0..32)
        .map(|i| format!("{i:02}{}", "c".repeat(62)))
        .collect();
    let ok = json!({"name": "n".repeat(64), "version": "v".repeat(32), "capabilities": caps});
    assert_eq!(
        w.post("/v1/me/local-mods/loaded", &member, ok).await.status,
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn signed_out_is_401() {
    let w = World::new();
    let _f = w.tenant("acme").await;
    let r = w.get("/v1/admin/local-mods", "nope").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}
