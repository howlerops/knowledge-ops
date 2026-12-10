#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 0185: an admin renames the tenant (`PATCH /v1/tenant`).
//!
//! The Postgres registry case needs `KO_TEST_DATABASE_URL` (skipped, saying so, without it).
//! The start-up rename (`KO_DEV_TENANT_NAME` on an existing dev tenant) is a unit test in
//! `src/serve.rs`, because it needs no router.

mod common;

use std::str::FromStr;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::{Fixture, World, WorldOptions};
use ko_api::Identity;
use ko_control::{MemoryRegistry, TenantRegistry};
use ko_store::MemoryStore;
use serde_json::{Value, json};

const PATH: &str = "/v1/tenant";

async fn patch(w: &World, token: &str, body: Value) -> common::Resp {
    w.send(Method::PATCH, PATH, Some(token), Some(body)).await
}

async fn me_tenant(w: &World, token: &str) -> Value {
    let r = w.get("/v1/me", token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()["tenant"].clone()
}

#[tokio::test]
async fn an_admin_renames_the_tenant_and_me_shows_it_at_once() {
    let w = World::new();
    let f = w.tenant("acme").await;
    assert_eq!(me_tenant(&w, &f.admin_token).await["name"], "acme");

    let r = patch(&w, &f.admin_token, json!({ "name": "  Acme Inc.  " })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json(), json!({ "slug": "acme", "name": "Acme Inc." }));

    let t = me_tenant(&w, &f.admin_token).await;
    assert_eq!(t, json!({ "slug": "acme", "name": "Acme Inc." }));
    // The registry holds it; the id and slug are what they were.
    let stored = w.rt.registry().get(f.tenant).await.unwrap().unwrap();
    assert_eq!(
        (stored.name.as_str(), stored.slug.as_str()),
        ("Acme Inc.", "acme")
    );

    // Renaming again, even to the same name, is fine.
    let r = patch(&w, &f.admin_token, json!({ "name": "Acme Inc." })).await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn only_an_admin_may_rename() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, member) = w.member(&f, "Mia", None, &[]).await;

    let r = patch(&w, &member, json!({ "name": "Hijacked" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(r.json()["code"], "forbidden");
    let r = w
        .send(Method::PATCH, PATH, None, Some(json!({ "name": "Nope" })))
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(me_tenant(&w, &f.admin_token).await["name"], "acme");
}

#[tokio::test]
async fn a_bad_name_is_refused_and_changes_nothing() {
    let w = World::new();
    let f = w.tenant("acme").await;
    for body in [
        json!({ "name": "" }),
        json!({ "name": "   " }),
        json!({}),
        json!({ "name": "Acme\nInc" }),
        json!({ "name": "Acme\u{7}" }),
        json!({ "name": "x".repeat(101) }),
    ] {
        let r = patch(&w, &f.admin_token, body.clone()).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(r.json()["code"], "invalid_name", "{body}");
    }
    // Not a string: the usual malformed-body answer.
    let r = patch(&w, &f.admin_token, json!({ "name": 7 })).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // The longest allowed name is accepted.
    let r = patch(&w, &f.admin_token, json!({ "name": "x".repeat(100) })).await;
    assert_eq!(r.status, StatusCode::OK);
    patch(&w, &f.admin_token, json!({ "name": "Acme" })).await;
    assert_eq!(me_tenant(&w, &f.admin_token).await["name"], "Acme");
}

#[tokio::test]
async fn a_rename_is_one_audit_entry_with_no_name_in_it() {
    let w = World::new();
    let f = w.tenant("acme").await;
    patch(&w, &f.admin_token, json!({ "name": "Secretive Name" })).await;
    let r = w.get("/v1/audit", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK);
    let text = r.text();
    assert_eq!(text.matches("audit: tenant_rename").count(), 1, "{text}");
    assert!(!text.contains("Secretive Name"));
}

/// Two worlds over one registry and one store stand for two server processes.
async fn second_process(
    w: &World,
    f: &Fixture,
    registry: Arc<dyn TenantRegistry>,
    store: Arc<MemoryStore>,
) -> World {
    let w2 = World::with_options(WorldOptions {
        registry: Some(registry),
        store: Some(store),
        ..WorldOptions::default()
    });
    let admin = f.admin;
    w2.tokens.insert(
        &f.admin_token,
        Identity {
            tenant: f.tenant,
            person: admin,
        },
    );
    let _ = w;
    w2
}

async fn two_processes_agree(registry: Arc<dyn TenantRegistry>) {
    let store = Arc::new(MemoryStore::new());
    let a = World::with_options(WorldOptions {
        registry: Some(registry.clone()),
        store: Some(store.clone()),
        ..WorldOptions::default()
    });
    let f = a.tenant("acme").await;
    let b = second_process(&a, &f, registry, store).await;
    assert_eq!(me_tenant(&b, &f.admin_token).await["name"], "acme");

    let r = patch(&a, &f.admin_token, json!({ "name": "Acme Inc." })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // The other process sees it on its next request: nothing is cached between requests.
    assert_eq!(me_tenant(&b, &f.admin_token).await["name"], "Acme Inc.");
    let r = patch(&b, &f.admin_token, json!({ "name": "Acme Corp" })).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(me_tenant(&a, &f.admin_token).await["name"], "Acme Corp");
}

#[tokio::test]
async fn another_process_over_the_registry_sees_a_rename_at_once_memory() {
    two_processes_agree(Arc::new(MemoryRegistry::new())).await;
}

#[tokio::test]
async fn another_process_over_the_registry_sees_a_rename_at_once_postgres() {
    let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!(
            "SKIPPED another_process_over_the_registry_sees_a_rename_at_once_postgres: \
             KO_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let schema = format!("ko_rename_{}", uuid::Uuid::new_v4().simple());
    let admin = sqlx::PgPool::connect(&base).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let opts = sqlx::postgres::PgConnectOptions::from_str(&base)
        .unwrap()
        .options([("search_path", schema.as_str())]);
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .connect_with(opts)
        .await
        .unwrap();

    let outcome = tokio::spawn({
        let pool = pool.clone();
        async move {
            ko_control_pg::migrate(&pool).await.unwrap();
            two_processes_agree(Arc::new(ko_control_pg::PgRegistry::new(pool))).await;
        }
    })
    .await;
    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}
