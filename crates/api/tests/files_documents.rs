#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Documents written in the app and their versions over HTTP (spec 0205, ADR 0021).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::http::StatusCode;
use common::*;
use ko_kernel::{PersonId, TenantId};
use ko_vault::{Blobs, LocalKms, MemoryBlobs, Vault, VaultError};
use serde_json::{Value, json};

const BOUNDARY: &str = "----ko-test-boundary";

async fn world() -> (World, Fixture, (PersonId, String), (PersonId, String)) {
    let w = World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let bea = w.member(&f, "Bea", None, &["member"]).await;
    let cy = w.member(&f, "Cy", None, &["member"]).await;
    (w, f, bea, cy)
}

fn id_of(r: &Resp) -> String {
    r.json()["id"].as_str().unwrap().to_owned()
}

fn doc(name: &str, kind: &str, text: &str, placement: &str) -> Value {
    json!({ "name": name, "kind": kind, "text": text, "placement": placement })
}

async fn create(w: &World, token: &str, body: Value) -> Resp {
    w.post("/v1/files/documents", token, body).await
}

async fn save(w: &World, token: &str, id: &str, text: &str, base: u32) -> Resp {
    w.put(
        &format!("/v1/files/{id}/text"),
        token,
        json!({ "text": text, "base_version": base }),
    )
    .await
}

async fn upload(
    w: &World,
    token: &str,
    name: &str,
    mime: &str,
    bytes: &[u8],
    placement: &str,
) -> Resp {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\n{placement}\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n"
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

#[tokio::test]
async fn a_document_is_created_listed_read_and_returned_exactly() {
    let (w, _, (bea_id, bea), (_, cy)) = world().await;
    let csv = "region,sales\n north , 10\n\n south,20\n";
    let r = create(&w, &bea, doc("sales.csv", "table", csv, "company")).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let item = r.json();
    let id = item["id"].as_str().unwrap().to_owned();
    assert_eq!(item["name"], "sales.csv");
    assert_eq!(item["kind"], "table");
    assert_eq!(item["version"], 1);
    assert_eq!(item["editable"], true);
    assert_eq!(item["origin"], Value::Null);
    assert_eq!(item["mime"], "text/csv");
    assert_eq!(item["size"], csv.len());
    assert_eq!(item["uploader"], json!(bea_id));
    assert_eq!(item["placement"], "company");
    assert_eq!(item["extraction"]["state"], "done", "{item}");

    // GET /v1/files/{id} and /text carry kind, version, editable and origin; /text is exact.
    let got = w.get(&format!("/v1/files/{id}"), &bea).await.json();
    assert_eq!(
        (
            &got["kind"],
            &got["version"],
            &got["editable"],
            &got["origin"]
        ),
        (&json!("table"), &json!(1), &json!(true), &Value::Null)
    );
    let text = w.get(&format!("/v1/files/{id}/text"), &bea).await.json();
    assert_eq!(text["text"], csv);
    assert_eq!(
        (&text["kind"], &text["version"], &text["editable"]),
        (&json!("table"), &json!(1), &json!(true))
    );
    // Cy reads it (company) but cannot edit it.
    let theirs = w.get(&format!("/v1/files/{id}"), &cy).await.json();
    assert_eq!(
        (&theirs["kind"], &theirs["editable"]),
        (&json!("table"), &json!(false))
    );
    // The download is the text; the list and the search find it.
    let c = w.get(&format!("/v1/files/{id}/content"), &cy).await;
    assert_eq!(c.status, StatusCode::OK);
    assert_eq!(c.body, csv.as_bytes());
    let list = w.get("/v1/files", &cy).await.json();
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let found = w.get("/v1/files?q=north&in=content", &cy).await.json();
    assert_eq!(found["total"], 1, "{found}");

    // Charts must be JSON objects; kinds are checked; a chart is kept exactly.
    let chart = r#"{"type":"bar","series":[1,2,3]}"#;
    let r = create(&w, &bea, doc("c.json", "chart", chart, "personal")).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(r.json()["mime"], "application/json");
    let cid = id_of(&r);
    assert_eq!(
        w.get(&format!("/v1/files/{cid}/text"), &bea).await.json()["text"],
        chart
    );
    for bad in ["[1]", "plain", "7"] {
        let r = create(&w, &bea, doc("c.json", "chart", bad, "personal")).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert_eq!(r.json()["code"], "invalid_chart");
    }
    let r = create(&w, &bea, doc("x", "poem", "words", "personal")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = create(&w, &bea, doc("x", "markdown", "   ", "personal")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.json()["code"], "empty_file");
    let r = create(&w, &bea, doc("x", "markdown", "words", "nowhere")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Not signed in: 401, before anything is read.
    let r = create(&w, "nope", doc("x", "markdown", "words", "personal")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // Text over the limit is 413, for a create and for a save.
    let big = "x".repeat(5 * 1024 * 1024 + 1);
    let r = create(&w, &bea, doc("big.md", "markdown", &big, "personal")).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.text());
    assert_eq!(r.json()["code"], "file_too_large");
    let r = save(&w, &bea, &cid, &big, 1).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn every_save_is_a_version_with_a_guarded_base_and_restore_adds_one() {
    let (w, _, (bea_id, bea), _) = world().await;
    let id = id_of(&create(&w, &bea, doc("plan.md", "markdown", "first", "company")).await);
    let r = w
        .put(
            &format!("/v1/files/{id}/text"),
            &bea,
            json!({ "text": "second", "base_version": 1, "note": "tightened" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        (&r.json()["version"], &r.json()["size"]),
        (&json!(2), &json!(6))
    );
    assert_eq!(save(&w, &bea, &id, "third", 2).await.json()["version"], 3);

    // Versions, newest first, with who and when and how big, and no text.
    let v = w.get(&format!("/v1/files/{id}/versions"), &bea).await;
    assert_eq!(v.status, StatusCode::OK);
    let rows = v.json()["versions"].as_array().unwrap().clone();
    assert_eq!(
        rows.iter()
            .map(|r| r["n"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [3, 2, 1]
    );
    assert_eq!(rows[0]["current"], true);
    assert_eq!(rows[1]["current"], false);
    assert_eq!(rows[1]["note"], "tightened");
    assert_eq!(rows[1]["author"], json!(bea_id));
    assert_eq!(rows[1]["author_name"], "Bea");
    assert_eq!(rows[1]["size"], 6);
    assert!(rows[1]["at"].is_string());
    assert!(rows.iter().all(|r| r.get("text").is_none()));

    // One version, with its text.
    let one = w.get(&format!("/v1/files/{id}/versions/1"), &bea).await;
    assert_eq!(one.status, StatusCode::OK);
    assert_eq!(
        (
            &one.json()["text"],
            &one.json()["n"],
            &one.json()["current"]
        ),
        (&json!("first"), &json!(1), &json!(false))
    );
    assert_eq!(
        w.get(&format!("/v1/files/{id}/versions/2"), &bea)
            .await
            .json()["text"],
        "second"
    );
    assert_eq!(
        w.get(&format!("/v1/files/{id}/versions/9"), &bea)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.get(&format!("/v1/files/{id}/versions/x"), &bea)
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    // A stale base is a 409 with the current number, and stores nothing.
    let r = save(&w, &bea, &id, "stale", 1).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    assert_eq!(r.json()["code"], "version_conflict");
    assert_eq!(r.json()["current"], 3);
    assert_eq!(r.json()["details"]["current"], 3);
    assert_eq!(
        w.get(&format!("/v1/files/{id}/text"), &bea).await.json()["text"],
        "third"
    );
    assert_eq!(
        w.get(&format!("/v1/files/{id}/versions"), &bea)
            .await
            .json()["versions"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    // A missing base is a plain 400.
    let r = w
        .put(
            &format!("/v1/files/{id}/text"),
            &bea,
            json!({ "text": "no base" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Restore: version 1's text as version 4, history untouched; same guard.
    let r = w
        .post(
            &format!("/v1/files/{id}/versions/1/restore"),
            &bea,
            json!({ "base_version": 3 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["version"], 4);
    assert_eq!(
        w.get(&format!("/v1/files/{id}/text"), &bea).await.json()["text"],
        "first"
    );
    assert_eq!(
        w.get(&format!("/v1/files/{id}/versions/3"), &bea)
            .await
            .json()["text"],
        "third"
    );
    let r = w
        .post(
            &format!("/v1/files/{id}/versions/1/restore"),
            &bea,
            json!({ "base_version": 3 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["current"], 4);
    let r = w
        .post(
            &format!("/v1/files/{id}/versions/8/restore"),
            &bea,
            json!({ "base_version": 4 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // A note over 200 characters is refused.
    let r = w
        .put(
            &format!("/v1/files/{id}/text"),
            &bea,
            json!({ "text": "x", "base_version": 4, "note": "n".repeat(201) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.json()["code"], "note_too_long");
}

#[tokio::test]
async fn only_the_owner_or_an_admin_saves_and_hidden_items_are_404_on_every_route() {
    let (w, f, (_, bea), (_, cy)) = world().await;
    let shared = id_of(
        &create(
            &w,
            &bea,
            doc("co.md", "markdown", "company words", "company"),
        )
        .await,
    );
    let mine = id_of(
        &create(
            &w,
            &bea,
            doc("me.md", "markdown", "private words", "personal"),
        )
        .await,
    );

    // Cy reads the company document but is neither its owner nor an admin.
    let r = save(&w, &cy, &shared, "cy was here", 1).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(r.json()["code"], "not_uploader");
    let r = w
        .post(
            &format!("/v1/files/{shared}/versions/1/restore"),
            &cy,
            json!({ "base_version": 1 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.get(&format!("/v1/files/{shared}/versions"), &cy)
            .await
            .status,
        StatusCode::OK,
        "readers read the history"
    );
    // An admin may.
    let r = save(&w, &f.admin_token, &shared, "admin fixed it", 1).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let rows = w
        .get(&format!("/v1/files/{shared}/versions"), &cy)
        .await
        .json();
    assert_eq!(rows["versions"][0]["author"], json!(f.admin));

    // A personal document is a 404 for everyone else, whatever the route.
    for token in [&cy, &f.admin_token] {
        assert_eq!(
            w.get(&format!("/v1/files/{mine}"), token).await.status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            w.get(&format!("/v1/files/{mine}/versions"), token)
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            w.get(&format!("/v1/files/{mine}/versions/1"), token)
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            save(&w, token, &mine, "x", 1).await.status,
            StatusCode::NOT_FOUND
        );
        let r = w
            .post(
                &format!("/v1/files/{mine}/versions/1/restore"),
                token,
                json!({ "base_version": 1 }),
            )
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
    // An unknown id is the same 404.
    let none = "00000000-0000-7000-8000-000000000000";
    assert_eq!(
        save(&w, &bea, none, "x", 1).await.status,
        StatusCode::NOT_FOUND
    );
    // A label the writer does not hold is refused, as for an upload.
    let mut body = doc("l.md", "markdown", "words", "company");
    body["labels"] = json!(["confidential"]);
    let r = create(&w, &bea, body.clone()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.json()["code"], "label_not_held");
    let r = create(&w, &f.admin_token, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(r.json()["labels"], json!(["confidential"]));
}

#[tokio::test]
async fn uploaded_text_is_edited_as_version_two_and_binary_files_are_refused() {
    let (w, _, (_, bea), _) = world().await;
    let id = id_of(
        &upload(
            &w,
            &bea,
            "notes.md",
            "text/markdown",
            b"# Notes\n\nOriginal.\n",
            "company",
        )
        .await,
    );
    let before = w.get(&format!("/v1/files/{id}"), &bea).await.json();
    assert_eq!(
        (&before["kind"], &before["version"], &before["editable"]),
        (&json!("markdown"), &json!(1), &json!(true))
    );
    let rows = w
        .get(&format!("/v1/files/{id}/versions"), &bea)
        .await
        .json();
    assert_eq!(rows["versions"].as_array().unwrap().len(), 1);

    let r = save(&w, &bea, &id, "# Notes\n\nEdited.", 1).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["version"], 2);
    assert_eq!(
        w.get(&format!("/v1/files/{id}/versions/1"), &bea)
            .await
            .json()["text"],
        "# Notes\n\nOriginal."
    );
    assert_eq!(
        w.get(&format!("/v1/files/{id}/text"), &bea).await.json()["text"],
        "# Notes\n\nEdited."
    );
    assert_eq!(
        w.get(&format!("/v1/files/{id}/content"), &bea).await.body,
        b"# Notes\n\nEdited."
    );

    // A PDF, an image and JSON cannot be edited here: 422, and say so on the item.
    for (name, mime, bytes) in [
        ("a.pdf", "application/pdf", b"%PDF-1.4\n%%EOF\n".to_vec()),
        ("a.png", "image/png", b"\x89PNG\r\n\x1a\n0000".to_vec()),
        ("a.json", "application/json", br#"{"a":1}"#.to_vec()),
    ] {
        let up = upload(&w, &bea, name, mime, &bytes, "personal").await;
        assert_eq!(up.status, StatusCode::CREATED, "{name}: {}", up.text());
        let bid = id_of(&up);
        let item = w.get(&format!("/v1/files/{bid}"), &bea).await.json();
        assert_eq!(
            (&item["kind"], &item["editable"]),
            (&Value::Null, &json!(false)),
            "{name}"
        );
        let r = save(&w, &bea, &bid, "text", 1).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{name}: {}",
            r.text()
        );
        assert_eq!(r.json()["code"], "not_editable");
    }
}

#[tokio::test]
async fn a_save_reads_the_text_again_and_what_the_old_text_said_is_no_longer_asserted() {
    let (w, f, (_, bea), (_, cy)) = world().await;
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net 45",
        "Acme pays net 45 days.",
    )]));
    let r = create(
        &w,
        &bea,
        doc("terms.md", "markdown", "Acme pays net 45 days.", "company"),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = id_of(&r);
    // The worker ran inline: the statement is there.
    let page = w.get(&format!("/v1/files/{id}"), &cy).await.json();
    assert_eq!(page["knowledge"].as_array().unwrap().len(), 1, "{page}");
    let old_claim = page["knowledge"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(page["knowledge"][0]["statement"], "Acme pays net 45 days.");

    // A new version says something else: the model reads the new text.
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net 30",
        "Acme pays net 30 days.",
    )]));
    let r = save(&w, &bea, &id, "Acme pays net 30 days.", 1).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let page = w.get(&format!("/v1/files/{id}"), &cy).await.json();
    let statements: Vec<&str> = page["knowledge"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["statement"].as_str().unwrap())
        .collect();
    assert_eq!(statements, ["Acme pays net 30 days."], "{page}");
    // The old statement is retracted, and its text is not in the history in the clear.
    let node = w.get(&format!("/v1/nodes/{old_claim}"), &cy).await.json();
    assert_eq!(node["node"]["props"]["status"], "retracted", "{node}");
    assert!(!w.history_contains(&f, "net 45").await);
    // The old version is still readable as a version.
    assert_eq!(
        w.get(&format!("/v1/files/{id}/versions/1"), &bea)
            .await
            .json()["text"],
        "Acme pays net 45 days."
    );
    // A restore re-reads the restored text.
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net 45",
        "Acme pays net 45 days.",
    )]));
    let r = w
        .post(
            &format!("/v1/files/{id}/versions/1/restore"),
            &bea,
            json!({ "base_version": 2 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let page = w.get(&format!("/v1/files/{id}"), &cy).await.json();
    assert_eq!(page["knowledge"][0]["statement"], "Acme pays net 45 days.");
    assert_eq!(page["knowledge"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn personal_documents_are_never_ingested_until_shared_then_the_current_text_is() {
    let (w, _, (_, bea), (_, cy)) = world().await;
    // One scripted reply: if a personal document were ingested, the first read would use it.
    w.script_ok(extraction(vec![claim(
        "budget",
        "ten million",
        "The budget is ten million.",
    )]));
    let id = id_of(
        &create(
            &w,
            &bea,
            doc(
                "b.md",
                "markdown",
                "The budget is nine million.",
                "personal",
            ),
        )
        .await,
    );
    let r = save(&w, &bea, &id, "The budget is ten million.", 1).await;
    assert_eq!(r.status, StatusCode::OK);
    let page = w.get(&format!("/v1/files/{id}"), &bea).await.json();
    assert!(page["knowledge"].as_array().unwrap().is_empty(), "{page}");
    // Shared with the company: the current text is read, the superseded one never was.
    let r = w
        .post(
            &format!("/v1/files/{id}/share"),
            &bea,
            json!({ "placement": "company" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let page = w.get(&format!("/v1/files/{id}"), &cy).await.json();
    let statements: Vec<&str> = page["knowledge"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["statement"].as_str().unwrap())
        .collect();
    assert_eq!(statements, ["The budget is ten million."], "{page}");
}

/// Blobs that count how many version texts are read.
#[derive(Default)]
struct CountingBlobs {
    inner: MemoryBlobs,
    version_reads: AtomicUsize,
}

#[async_trait]
impl Blobs for CountingBlobs {
    async fn put(&self, t: TenantId, name: &str, bytes: &[u8]) -> Result<(), VaultError> {
        self.inner.put(t, name, bytes).await
    }
    async fn get(&self, t: TenantId, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        if name.starts_with("secret/ver:") {
            self.version_reads.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.get(t, name).await
    }
    async fn delete(&self, t: TenantId, name: &str) -> Result<bool, VaultError> {
        self.inner.delete(t, name).await
    }
    async fn list(&self, t: TenantId, prefix: &str) -> Result<Vec<String>, VaultError> {
        self.inner.list(t, prefix).await
    }
}

fn counting_world() -> (World, Arc<CountingBlobs>, Arc<Vault>) {
    let blobs = Arc::new(CountingBlobs::default());
    let vault = Arc::new(Vault::new(Arc::new(LocalKms::generate()), blobs.clone()));
    let w = World::with_options(WorldOptions {
        vault: true,
        vault_given: Some(vault.clone()),
        ..WorldOptions::default()
    });
    (w, blobs, vault)
}

#[tokio::test]
async fn the_versions_list_reads_no_version_text() {
    let (w, blobs, _) = counting_world();
    let f = w.tenant("acme").await;
    let (_, bea) = w.member(&f, "Bea", None, &["member"]).await;
    let id = id_of(&create(&w, &bea, doc("h.md", "markdown", "v1", "personal")).await);
    for n in 1..=24u32 {
        assert_eq!(
            save(&w, &bea, &id, &format!("v{}", n + 1), n).await.status,
            StatusCode::OK
        );
    }
    blobs.version_reads.store(0, Ordering::SeqCst);
    let rows = w.get(&format!("/v1/files/{id}/versions"), &bea).await;
    assert_eq!(rows.json()["versions"].as_array().unwrap().len(), 25);
    assert_eq!(
        blobs.version_reads.load(Ordering::SeqCst),
        0,
        "listing read a version's text"
    );
    // The item page reads at most the current text, never the other 24.
    w.get(&format!("/v1/files/{id}"), &bea).await;
    assert!(blobs.version_reads.load(Ordering::SeqCst) <= 1);
    blobs.version_reads.store(0, Ordering::SeqCst);
    w.get(&format!("/v1/files/{id}/versions/12"), &bea).await;
    assert_eq!(
        blobs.version_reads.load(Ordering::SeqCst),
        1,
        "one version, one read"
    );
}

#[tokio::test]
async fn erasing_the_item_erases_every_version_text_and_claim() {
    let (w, blobs, vault) = counting_world();
    let _ = blobs;
    let f = w.tenant("acme").await;
    let (_, bea) = w.member(&f, "Bea", None, &["member"]).await;
    w.script_ok(extraction(vec![claim("fruit", "kiwi", "Kiwis are green.")]));
    let r = create(
        &w,
        &bea,
        doc("fruit-list.md", "markdown", "kiwi alpha text", "company"),
    )
    .await;
    let id = id_of(&r);
    let page = w.get(&format!("/v1/files/{id}"), &bea).await.json();
    let claim_id = page["knowledge"][0]["id"].as_str().unwrap().to_owned();
    for (n, text) in [(1, "kiwi bravo text"), (2, "kiwi charlie text")] {
        let r = w
            .put(
                &format!("/v1/files/{id}/text"),
                &bea,
                json!({ "text": text, "base_version": n, "note": format!("note-{n}-kiwi") }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    let secrets = vault.list_secrets(f.tenant).await.unwrap();
    assert_eq!(
        secrets.iter().filter(|s| s.starts_with("ver:")).count(),
        3,
        "{secrets:?}"
    );

    let r = w.delete(&format!("/v1/files/{id}"), &bea).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["erased"], true);
    let secrets = vault.list_secrets(f.tenant).await.unwrap();
    assert!(
        secrets.iter().all(|s| !s.starts_with("ver:")),
        "{secrets:?}"
    );
    for tail in [
        "",
        "/text",
        "/content",
        "/versions",
        "/versions/1",
        "/versions/3",
    ] {
        let r = w.get(&format!("/v1/files/{id}{tail}"), &bea).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{tail}");
    }
    let node = w.get(&format!("/v1/nodes/{claim_id}"), &bea).await.json();
    assert_eq!(node["node"]["props"]["status"], "retracted");
    // None of the versions' text, the notes or the name is left in the history.
    for needle in [
        "kiwi alpha",
        "kiwi bravo",
        "kiwi charlie",
        "note-1-kiwi",
        "note-2-kiwi",
        "fruit-list",
    ] {
        assert!(!w.history_contains(&f, needle).await, "{needle}");
    }
    // The save and restore routes say 404 for an erased item as for an unknown one.
    assert_eq!(
        save(&w, &bea, &id, "back", 3).await.status,
        StatusCode::NOT_FOUND
    );
    // The audit entries of a document carry ids, sizes and counts, never its name or text.
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys).unwrap();
    let entries = store
        .nodes_by_type(
            &sys,
            &ko_store::Ref::main(),
            &ko_kernel::TypeName::new("AuditEntry"),
        )
        .await
        .unwrap();
    let all = serde_json::to_string(&entries).unwrap();
    for action in ["create_document", "save_document", "erase_file"] {
        assert!(all.contains(action), "{action}");
    }
    for needle in ["kiwi", "fruit-list", "note-1"] {
        assert!(!all.contains(needle), "audit mentions {needle}");
    }
}

#[tokio::test]
async fn erasing_a_person_removes_their_authorship_from_the_versions() {
    let (w, f, (_, bea), (cy_id, cy)) = world().await;
    let id = id_of(&create(&w, &bea, doc("p.md", "markdown", "from bea", "company")).await);
    // An admin edits, with a note; then the admin's person is erased.
    let r = w
        .put(
            &format!("/v1/files/{id}/text"),
            &f.admin_token,
            json!({ "text": "from admin", "base_version": 1, "note": "admin-note-zz" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let rows = w.get(&format!("/v1/files/{id}/versions"), &cy).await.json();
    assert_eq!(rows["versions"][0]["author"], json!(f.admin));
    assert_eq!(rows["versions"][0]["note"], "admin-note-zz");

    // Cy is made admin-like? No: erase Bea's co-author, the admin, by another admin. Use a
    // second admin so the erased one is not the caller.
    let second = w.member(&f, "Dee", None, &["admin"]).await;
    let r = w
        .post(
            &format!("/v1/people/{}/erase", f.admin),
            &second.1,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let rows = w.get(&format!("/v1/files/{id}/versions"), &cy).await.json();
    assert_eq!(rows["versions"][0]["author"], Value::Null, "{rows}");
    assert_eq!(rows["versions"][0]["note"], Value::Null);
    assert!(
        rows["versions"][1]["author"].as_str().is_some(),
        "others keep theirs"
    );
    let one = w
        .get(&format!("/v1/files/{id}/versions/2"), &cy)
        .await
        .json();
    assert_eq!(
        (&one["author"], &one["note"], &one["text"]),
        (&Value::Null, &Value::Null, &json!("from admin"))
    );
    // The erased person's saves are refused.
    let _ = cy_id;
    let r = save(&w, &f.admin_token, &id, "ghost", 2).await;
    assert!(
        r.status == StatusCode::FORBIDDEN || r.status == StatusCode::UNAUTHORIZED,
        "{}",
        r.status
    );
}

#[tokio::test]
async fn a_document_from_a_chat_shows_where_it_came_from_only_to_readers_of_the_thread() {
    let (w, f, (_, bea), (_, cy)) = world().await;
    let thread = w
        .post("/v1/threads", &bea, json!({ "title": "Plan chat" }))
        .await;
    let thread = id_of(&thread);
    let r = w
        .post(
            &format!("/v1/threads/{thread}/ask"),
            &bea,
            json!({ "message": "Draft a plan" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let t = w.get(&format!("/v1/threads/{thread}"), &bea).await.json();
    let turn = t["turns"][0]["id"].as_str().unwrap().to_owned();

    let mut body = doc("plan.md", "markdown", "The plan.", "company");
    body["origin"] = json!({ "thread": thread, "message": turn });
    // Cy cannot read Bea's thread, so cannot claim it as an origin; a message of another
    // thread does not match.
    let r = create(&w, &cy, body.clone()).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    assert_eq!(r.json()["code"], "unknown_origin");
    let mut wrong = body.clone();
    wrong["origin"]["message"] = json!("00000000-0000-7000-8000-000000000000");
    assert_eq!(
        create(&w, &bea, wrong).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let r = create(&w, &bea, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(
        r.json()["origin"],
        json!({ "thread": thread, "message": turn })
    );
    let id = id_of(&r);
    // Bea sees it on the item and on its text, and it survives a save.
    for tail in ["", "/text"] {
        let got = w.get(&format!("/v1/files/{id}{tail}"), &bea).await.json();
        assert_eq!(
            got["origin"],
            json!({ "thread": thread, "message": turn }),
            "{tail}"
        );
    }
    assert_eq!(
        save(&w, &bea, &id, "The plan, edited.", 1).await.json()["origin"]["thread"],
        json!(thread)
    );
    // Cy and the admin read the company document but are given no id of the private thread.
    for token in [&cy, &f.admin_token] {
        for tail in ["", "/text"] {
            let r = w.get(&format!("/v1/files/{id}{tail}"), token).await;
            assert_eq!(r.status, StatusCode::OK);
            assert_eq!(r.json()["origin"], Value::Null, "{tail}");
            assert!(
                !r.text().contains(&thread),
                "the thread id leaked in {tail}"
            );
        }
        let v = w.get(&format!("/v1/files/{id}/versions"), token).await;
        assert!(!v.text().contains(&thread));
    }
}

#[tokio::test]
async fn erasing_a_person_purges_their_version_notes_from_history() {
    let (w, f, (_, bea), _) = world().await;
    let id = id_of(&create(&w, &bea, doc("p.md", "markdown", "from bea", "company")).await);
    let r = w
        .put(
            &format!("/v1/files/{id}/text"),
            &f.admin_token,
            json!({ "text": "from admin", "base_version": 1, "note": "admin-note-zz" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(
        w.history_contains(&f, "admin-note-zz").await,
        "the note is stored"
    );
    let second = w.member(&f, "Dee", None, &["admin"]).await;
    let r = w
        .post(
            &format!("/v1/people/{}/erase", f.admin),
            &second.1,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // With the hook in `admin::erase_person` the stored versions of the item are rewritten and
    // purged: no note, and no author id on any version of the node.
    assert!(!w.history_contains(&f, "admin-note-zz").await);
}
