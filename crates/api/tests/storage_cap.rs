#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The storage cap and the free-space floor over HTTP (spec 0216): unfinished uploads in parts
//! count against the workspace's storage limit, a finished one is not counted twice, and a data
//! volume too full for a file answers 507 with plain words.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::*;
use ko_api::Quotas;
use ko_files::MediaConfig;
use serde_json::json;

const BOUNDARY: &str = "----ko-cap-boundary";

async fn upload(w: &World, token: &str, name: &str, bytes: &[u8]) -> Resp {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\npersonal\r\n--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/plain\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    w.post_bytes(
        "/v1/files",
        token,
        &format!("multipart/form-data; boundary={BOUNDARY}"),
        body,
    )
    .await
}

async fn begin(w: &World, token: &str, name: &str, size: usize) -> Resp {
    w.post(
        "/v1/files/uploads",
        token,
        json!({ "name": name, "size": size, "placement": "personal" }),
    )
    .await
}

fn capped(bytes: u64) -> World {
    World::with_options(WorldOptions {
        vault: true,
        quotas: Quotas {
            storage_bytes: Some(bytes),
            ..Quotas::default()
        },
        ..WorldOptions::default()
    })
}

#[tokio::test]
async fn a_full_disk_is_a_507_with_a_plain_message() {
    let w = World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let mut media = MediaConfig::in_dir(dir.path().join("media"));
    media.min_free_bytes = 100_000;
    w.rt.set_media_config(media);
    // The volume says 150 kB are free: 100 kB are always kept.
    w.rt.set_free_space_probe(Arc::new(|_| Some(150_000)));
    let f = w.tenant("acme").await;
    let (_, bea) = w.member(&f, "Bea", None, &["member"]).await;

    let r = upload(&w, &bea, "big.txt", &vec![b'a'; 60_000]).await;
    assert_eq!(r.status, StatusCode::INSUFFICIENT_STORAGE, "{}", r.text());
    assert_eq!(r.json()["code"], "insufficient_storage");
    assert_eq!(
        r.json()["error"],
        "There isn't enough space for this file. Delete some files or ask an admin for more space."
    );
    // Nothing was stored.
    let list = w.get("/v1/files", &bea).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.text());
    assert!(!list.text().contains("big.txt"));

    // A start of an upload in parts that would not fit is refused the same way.
    let r = begin(&w, &bea, "talk.mp4", 80_000).await;
    assert_eq!(r.status, StatusCode::INSUFFICIENT_STORAGE, "{}", r.text());
    assert_eq!(r.json()["code"], "insufficient_storage");

    // A file that leaves the floor free goes in.
    let r = upload(&w, &bea, "small.txt", &vec![b'a'; 10_000]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

#[tokio::test]
async fn open_uploads_count_against_the_storage_cap() {
    let w = capped(100_000);
    let f = w.tenant("acme").await;
    let (_, bea) = w.member(&f, "Bea", None, &["member"]).await;
    let (_, cy) = w.member(&f, "Cy", None, &["member"]).await;

    // Bea begins an upload of 60 kB: it counts at once, though no byte has arrived.
    let r = begin(&w, &bea, "talk.mp4", 60_000).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_owned();

    // So 50 kB more is over the limit, by a file or by another upload in parts.
    let r = upload(&w, &cy, "notes.txt", &vec![b'n'; 50_000]).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.text());
    assert_eq!(r.json()["code"], "quota_exceeded");
    let msg = r.json()["error"].as_str().unwrap().to_owned();
    assert!(msg.contains("storage space"), "{msg}");
    assert!(!msg.contains('-'), "plain words: {msg}");
    let r = begin(&w, &cy, "other.mp4", 50_000).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.text());

    // Given up, it counts no more.
    let r = w.delete(&format!("/v1/files/uploads/{id}"), &bea).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    let r = upload(&w, &cy, "notes.txt", &vec![b'n'; 50_000]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

#[tokio::test]
async fn finishing_an_upload_does_not_count_it_twice() {
    let w = capped(100_000);
    let f = w.tenant("acme").await;
    let (_, bea) = w.member(&f, "Bea", None, &["member"]).await;
    let bytes = vec![b'z'; 70_000];
    let r = begin(&w, &bea, "notes.txt", bytes.len()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .raw(
            axum::http::Method::PUT,
            &format!("/v1/files/uploads/{id}/parts/0"),
            Some(&bea),
            None,
            &[],
        )
        .await;
    // An empty part is the wrong size: the upload stays open and still counts.
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let r = put_part(&w, &bea, &id, bytes).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // 70 kB open, finished as 70 kB stored: within 100 kB, not 140 kB over it.
    let r = w
        .post(&format!("/v1/files/uploads/{id}/complete"), &bea, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    // Stored now, and no longer open: 30 kB more fits, 31 kB does not.
    let r = upload(&w, &bea, "more.txt", &vec![b'm'; 31_000]).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.text());
    let r = upload(&w, &bea, "more.txt", &vec![b'm'; 30_000]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

async fn put_part(w: &World, token: &str, upload: &str, bytes: Vec<u8>) -> Resp {
    use axum::body::Body;
    use axum::http::{Method, Request, header};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let req = Request::builder()
        .method(Method::PUT)
        .uri(format!("/v1/files/uploads/{upload}/parts/0"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(bytes))
        .unwrap();
    let response = w.router.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Resp {
        status,
        headers,
        body: body.to_vec(),
    }
}
