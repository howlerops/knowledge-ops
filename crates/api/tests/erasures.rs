#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0068: the state of the purge in the erase responses and in `GET /v1/admin/erasures`.

mod common;

use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use common::*;
use serde_json::Value;

const BOUNDARY: &str = "----ko-test-boundary";
const FILE_NAME: &str = "payroll-ZQX-API-FILENAME-1.md";
const FILE_TEXT: &[u8] = b"Acme pays net 45 days ZQX-API-FILETEXT-2.\n";
const CLAIM: &str = "Acme pays net 45 days ZQX-API-CLAIM-3.";
const MEMO: &str = "Memo: Acme pays net 30 ZQX-API-MEMO-4.";
const MEMO_CLAIM: &str = "Acme pays net 30 ZQX-API-STATEMENT-5.";

fn world(manual_worker: bool) -> World {
    World::with_options(WorldOptions {
        vault: true,
        manual_worker,
        ..WorldOptions::default()
    })
}

fn at(v: &Value) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(v.as_str().unwrap())
        .unwrap()
        .with_timezone(&Utc)
}

async fn run_queue(w: &World) {
    ko_worker::Worker::new(w.rt.clone())
        .run_until_idle(Utc::now())
        .await;
}

async fn upload_file(w: &World, token: &str) -> String {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\ncompany\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{FILE_NAME}\"\r\nContent-Type: text/markdown\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(FILE_TEXT);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let r = w
        .post_bytes(
            "/v1/files",
            token,
            &format!("multipart/form-data; boundary={BOUNDARY}"),
            body,
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn an_erase_response_carries_the_purge_state_and_the_list_shows_it() {
    // Nobody runs the queue until the test does: the purge is pending first.
    let w = world(true);
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let (_, cy_t) = w.member(&f, "Cy", None, &["member"]).await;
    w.tenant_claim(&f, bea, MEMO, claim("payment_terms", "net30", MEMO_CLAIM))
        .await;
    run_queue(&w).await;
    let sources = w.sources(&f).await;
    let source = sources.iter().find(|(_, a)| *a == Some(bea)).unwrap().0;

    // Nothing is listed before any erasure; members cannot ask; nobody unauthenticated can.
    let r = w.get("/v1/admin/erasures", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["erasures"], serde_json::json!([]));
    assert_eq!(r.json()["purge_days"], 30);
    assert_eq!(
        w.get("/v1/admin/erasures", &cy_t).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(axum::http::Method::GET, "/v1/admin/erasures", None, None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );

    let r = w.delete(&format!("/v1/sources/{source}"), &bea_t).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let body = r.json();
    // Fields are added, the old ones stay.
    assert_eq!(body["already_erased"], false);
    assert_eq!(body["retracted_claims"].as_array().unwrap().len(), 1);
    assert_eq!(body["source"], source.to_string());
    let purge = &body["purge"];
    assert_eq!(purge["state"], "pending", "{body}");
    assert_eq!(purge["purged_at"], Value::Null);
    assert!(purge.get("reason").is_none(), "{purge}");
    let erased_at = at(&purge["erased_at"]);
    assert_eq!(at(&purge["due_at"]), erased_at + Duration::days(30));
    assert!(Utc::now() - erased_at < Duration::minutes(5));
    assert_eq!(body["purge_days"], 30);

    // The list says the same, newest first, ids and times only, for admins.
    let r = w.get("/v1/admin/erasures", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK);
    let list = r.json();
    let rows = list["erasures"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["kind"], "source");
    assert_eq!(rows[0]["sources"][0], source.to_string());
    assert_eq!(rows[0]["purge"]["state"], "pending");
    assert_eq!(rows[0]["purge"]["erased_at"], purge["erased_at"]);
    // No text of the erased item, of the claim or of anyone's words.
    let text = r.text();
    for secret in ["ZQX-API", "Acme pays", "Memo"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
    // Another tenant's admin sees none of it.
    let rival = w.tenant("rival").await;
    assert_eq!(
        w.get("/v1/admin/erasures", &rival.admin_token).await.json()["erasures"],
        serde_json::json!([])
    );

    // The queue runs: the purge is done, with the time, and it is the same erasure.
    run_queue(&w).await;
    let r = w.get("/v1/admin/erasures", &f.admin_token).await;
    let rows = r.json();
    let row = &rows["erasures"][0];
    assert_eq!(row["purge"]["state"], "done");
    assert!(row["purge"]["purged_at"].is_string());
    assert_eq!(row["purge"]["erased_at"], purge["erased_at"]);
    assert!(!w.history_contains(&f, "ZQX-API-STATEMENT-5").await);

    // Erasing again: nothing new, and the answer still says the purge is done.
    let r = w.delete(&format!("/v1/sources/{source}"), &bea_t).await;
    assert_eq!(r.json()["already_erased"], true);
    assert_eq!(r.json()["purge"]["state"], "done");
}

#[tokio::test]
async fn erasing_a_person_or_a_file_reports_the_purge_and_leaves_no_text() {
    let w = world(false);
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    w.tenant_claim(&f, bea, MEMO, claim("payment_terms", "net30", MEMO_CLAIM))
        .await;
    w.script_ok(extraction(vec![claim("payment_terms", "net 45", CLAIM)]));
    let file = upload_file(&w, &bea_t).await;
    assert!(w.history_contains(&f, "ZQX-API-FILENAME-1").await);
    assert!(w.history_contains(&f, "ZQX-API-CLAIM-3").await);

    // The file: the server runs its queue inline, so the purge is done by the answer.
    let r = w.delete(&format!("/v1/files/{file}"), &bea_t).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let body = r.json();
    assert_eq!(body["erased"], true);
    assert_eq!(body["retracted_claims"].as_array().unwrap().len(), 1);
    assert_eq!(body["purge"]["state"], "done", "{body}");
    assert!(body["purge"]["purged_at"].is_string());
    for secret in [
        "ZQX-API-FILENAME-1",
        "ZQX-API-CLAIM-3",
        "ZQX-API-FILETEXT-2",
    ] {
        assert!(!w.history_contains(&f, secret).await, "{secret} remains");
    }

    // The person: every source they wrote.
    let r = w
        .post(
            &format!("/v1/people/{bea}/erase"),
            &f.admin_token,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let body = r.json();
    assert_eq!(body["sources_erased"].as_array().unwrap().len(), 1);
    assert_eq!(body["purge"]["state"], "done", "{body}");
    assert!(!w.history_contains(&f, "ZQX-API-STATEMENT-5").await);
    assert!(!w.history_contains(&f, "ZQX-API-MEMO-4").await);

    // The list: a file (own commit and its sources) and a person, newest first.
    let r = w.get("/v1/admin/erasures", &f.admin_token).await;
    let list = r.json();
    let kinds: Vec<&str> = list["erasures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.first(), Some(&"person"), "{kinds:?}");
    assert!(kinds.contains(&"file"));
    assert!(
        list["erasures"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["purge"]["state"] == "done")
    );
    let file_rows: Vec<&Value> = list["erasures"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "file")
        .collect();
    assert!(file_rows.iter().all(|e| e["subject"] == file));
    let text = r.text();
    for secret in ["ZQX-API", "payroll", "Acme pays"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

#[tokio::test]
async fn the_erase_response_and_the_listing_say_blocked_over_http() {
    use common::refusing::Refusing;
    use std::sync::atomic::Ordering;

    let store = Refusing::new(true);
    let w = World::with_options(WorldOptions {
        vault: true,
        store: Some(store.clone()),
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let (cy, _) = w.member(&f, "Cy", None, &["member"]).await;
    w.tenant_claim(&f, bea, MEMO, claim("payment_terms", "net30", MEMO_CLAIM))
        .await;
    w.tenant_claim(&f, cy, MEMO, claim("payment_terms", "net30", MEMO_CLAIM))
        .await;
    run_queue(&w).await;
    let sources = w.sources(&f).await;
    let bea_source = sources.iter().find(|(_, a)| *a == Some(bea)).unwrap().0;
    let cy_source = sources.iter().find(|(_, a)| *a == Some(cy)).unwrap().0;

    // Cy's source was erased long ago (through the runtime, with an old clock), so its
    // purge is overdue by the time the listing is asked.
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let long_ago = Utc::now() - Duration::days(40);
    rt.erase_source(
        &rt.ctx(ko_kernel::Actor::Person(f.admin)),
        cy_source,
        long_ago,
    )
    .await
    .unwrap();

    // Bea's erasure, over HTTP: the server runs its queue inline and the purge is refused.
    let r = w.delete(&format!("/v1/sources/{bea_source}"), &bea_t).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let body = r.json();
    assert_eq!(body["purge"]["state"], "pending", "{body}");
    assert_eq!(body["purge"]["blocked"], "storage_cannot_purge_safely");
    assert!(body["purge"].get("reason").is_none(), "{body}");
    assert_eq!(body["purge"]["purged_at"], Value::Null);

    let r = w.get("/v1/admin/erasures", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let list = r.json();
    let rows = list["erasures"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let state_of = |source: ko_kernel::SourceId| {
        rows.iter()
            .find(|e| e["sources"][0] == source.to_string())
            .map(|e| e["purge"].clone())
            .unwrap()
    };
    let bea_purge = state_of(bea_source);
    let cy_purge = state_of(cy_source);
    assert_eq!(bea_purge["state"], "pending");
    assert_eq!(cy_purge["state"], "overdue");
    for p in [&bea_purge, &cy_purge] {
        assert_eq!(p["blocked"], "storage_cannot_purge_safely", "{p}");
    }
    // Nothing about the storage leaks: no path, bucket or text.
    let text = r.text();
    for leak in ["ZQX-API", "Acme pays", "path", "bucket", "s3://", "/tmp"] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }
    assert_eq!(store.purge_attempts.load(Ordering::SeqCst), 0);

    // The storage stops refusing: the next tick queues the purge and it runs.
    store.blocked.store(false, Ordering::SeqCst);
    assert_eq!(
        rt.purge_tick(Utc::now() + Duration::hours(2))
            .await
            .unwrap(),
        ko_worker::PurgeTick::Queued
    );
    run_queue(&w).await;
    let r = w.get("/v1/admin/erasures", &f.admin_token).await;
    let list = r.json();
    for row in list["erasures"].as_array().unwrap() {
        assert_eq!(row["purge"]["state"], "done", "{row}");
        assert!(row["purge"].get("blocked").is_none(), "{row}");
    }
    assert!(!w.history_contains(&f, "ZQX-API-STATEMENT-5").await);
}
