#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 0143: a save followed by a search through the HTTP routes finds it, with the text
//! index on disk and in memory, and a tenant never finds another tenant's text.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::*;
use ko_index::TantivyTextIndex;

async fn save_then_search(w: &World) {
    let f = w.tenant("acme").await;
    let other = w.tenant("rival").await;
    w.tenant_claim(
        &f,
        f.admin,
        "Memo: Acme ships to Zanzibar.",
        claim("ships_to", "zanzibar", "Acme ships to Zanzibar."),
    )
    .await;
    let r = w.get("/v1/search?q=zanzibar", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK);
    let nodes = r.json()["nodes"].as_array().unwrap().clone();
    assert!(
        nodes
            .iter()
            .any(|n| n["type"] == "Claim" && n["props"]["statement"] == "Acme ships to Zanzibar."),
        "{nodes:?}"
    );
    // The other tenant has the same kind of index and none of the text.
    let r = w.get("/v1/search?q=zanzibar", &other.admin_token).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json()["nodes"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_save_is_found_by_search_with_the_index_in_memory() {
    save_then_search(&World::with_options(WorldOptions {
        text_index: Some(Arc::new(TantivyTextIndex::in_memory())),
        ..WorldOptions::default()
    }))
    .await;
}

#[tokio::test]
async fn a_save_is_found_by_search_with_the_index_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    save_then_search(&World::with_options(WorldOptions {
        text_index: Some(Arc::new(TantivyTextIndex::open(dir.path()).unwrap())),
        ..WorldOptions::default()
    }))
    .await;
    // Something was written under the directory, one subdirectory per tenant.
    assert!(std::fs::read_dir(dir.path()).unwrap().count() >= 1);
}
