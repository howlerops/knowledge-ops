//! Spec 0233: MCP saves a document or an image to the caller's own Vault.
#![allow(clippy::unwrap_used)]
mod common;

use axum::http::StatusCode;
use base64::Engine as _;
use common::*;
use ko_api::Quotas;
use serde_json::{Value, json};

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// A PNG signature followed by `n` filler bytes (the bytes differ per `n`, so no duplicates).
fn png(n: usize) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.extend(std::iter::repeat_n(b'p', n));
    b
}

fn jpeg(n: usize) -> Vec<u8> {
    let mut b = vec![0xFF, 0xD8, 0xFF, 0xE0];
    b.extend(std::iter::repeat_n(b'j', n));
    b
}

fn first_text(result: &Value) -> String {
    result["content"][0]["text"].as_str().unwrap().to_owned()
}

fn is_error(result: &Value) -> bool {
    result["isError"] == json!(true)
}

fn id_in(result: &Value) -> String {
    assert!(!is_error(result), "{result}");
    result["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn vault_world(quotas: Quotas) -> World {
    World::with_options(WorldOptions {
        vault: true,
        quotas,
        ..WorldOptions::default()
    })
}

/// A tenant with two members, Bea and Cy.
async fn two_members(w: &World) -> (Fixture, String, String) {
    let f = w.tenant("acme").await;
    let (_, bea) = w.member(&f, "Bea", None, &["member"]).await;
    let (_, cy) = w.member(&f, "Cy", None, &["member"]).await;
    (f, bea, cy)
}

/// The names of the files `token` may list over HTTP.
async fn listed(w: &World, token: &str) -> Vec<String> {
    let r = w.get("/v1/files", token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

async fn save_doc(w: &World, token: &str, args: Value) -> Value {
    w.tool(token, "save_document", args).await
}

#[tokio::test]
async fn mcp_save_document_lands_in_personal_placement() {
    let w = vault_world(Quotas::default());
    let (_, bea, _) = two_members(&w).await;
    let text = "# Pricing screen\n\nThe Gold plan costs 40 per seat.\n";
    let r = save_doc(
        &w,
        &bea,
        json!({ "name": "Pricing screen", "text": text, "source": "Screen of Billing, 2026-12-16" }),
    )
    .await;
    let id = id_in(&r);
    assert_eq!(r["structuredContent"]["name"], "Pricing screen");
    assert_eq!(r["structuredContent"]["placement"], "personal");
    assert!(first_text(&r).contains("private to you"), "{r}");

    // In the Vault: Bea's own, personal, a Markdown document whose text is what was sent.
    let item = w.get(&format!("/v1/files/{id}"), &bea).await;
    assert_eq!(item.status, StatusCode::OK, "{}", item.text());
    let item = item.json();
    assert_eq!(item["placement"], "personal");
    assert_eq!(item["mine"], true);
    assert_eq!(item["kind"], "markdown");
    assert_eq!(item["mime"], "text/markdown");
    let v = w.get(&format!("/v1/files/{id}/versions/1"), &bea).await;
    assert_eq!(v.status, StatusCode::OK, "{}", v.text());
    assert_eq!(v.json()["text"], text);
    // `source` is the document's note: where it came from.
    assert_eq!(v.json()["note"], "Screen of Billing, 2026-12-16");

    // Labels go through the Vault's own rules: one the caller is not cleared for is refused
    // with the route's words, and nothing is saved.
    let before = listed(&w, &bea).await.len();
    let r = save_doc(
        &w,
        &bea,
        json!({ "name": "Secret", "text": "x", "labels": ["confidential"] }),
    )
    .await;
    assert!(is_error(&r), "{r}");
    assert!(first_text(&r).contains("not cleared"), "{r}");
    assert_eq!(listed(&w, &bea).await.len(), before);

    // Limits: a name, text and source within bounds.
    let r = save_doc(&w, &bea, json!({ "name": " ", "text": "x" })).await;
    assert!(is_error(&r), "{r}");
    let long = "a".repeat(256 * 1024 + 1);
    let r = save_doc(&w, &bea, json!({ "name": "big", "text": long })).await;
    assert!(is_error(&r), "{r}");
    assert!(first_text(&r).contains("256 KiB"), "{r}");
    let r = save_doc(
        &w,
        &bea,
        json!({ "name": "n", "text": "x", "source": "s".repeat(201) }),
    )
    .await;
    assert!(is_error(&r), "{r}");
    assert_eq!(listed(&w, &bea).await.len(), before);
}

#[tokio::test]
async fn mcp_save_document_refuses_a_placement_argument() {
    let w = vault_world(Quotas::default());
    let (_, bea, _) = two_members(&w).await;
    for (extra, value) in [
        ("placement", json!("company")),
        ("scope", json!("company")),
        ("share", json!(true)),
    ] {
        let mut args = json!({ "name": "Shared?", "text": "Should not be shared." });
        args[extra] = value.clone();
        let r = save_doc(&w, &bea, args).await;
        assert!(is_error(&r), "{extra}: {r}");
        assert!(first_text(&r).contains("unknown field"), "{r}");
        let mut args = json!({ "name": "pic", "mime": "image/png", "data": b64(&png(4)) });
        args[extra] = value;
        let r = w.tool(&bea, "save_image", args).await;
        assert!(is_error(&r), "{extra}: {r}");
    }
    assert!(listed(&w, &bea).await.is_empty());
    // The schemas say so too.
    let r = w
        .rpc(
            &bea,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
        )
        .await;
    for tool in r.json()["result"]["tools"].as_array().unwrap() {
        if tool["name"] == "save_document" || tool["name"] == "save_image" {
            let schema = &tool["inputSchema"];
            assert_eq!(schema["additionalProperties"], false);
            for word in ["placement", "scope", "share"] {
                assert!(schema["properties"].get(word).is_none(), "{schema}");
            }
        }
    }
}

#[tokio::test]
async fn mcp_save_respects_storage_quota() {
    let w = vault_world(Quotas {
        storage_bytes: Some(100),
        ..Quotas::default()
    });
    let (_, bea, cy) = two_members(&w).await;
    let r = save_doc(&w, &bea, json!({ "name": "a", "text": "a".repeat(60) })).await;
    let _ = id_in(&r);
    // 60 + 60 is over 100, for anyone in the workspace: the HTTP route's words.
    let http = w
        .post(
            "/v1/files/documents",
            &cy,
            json!({ "name": "b", "kind": "markdown", "text": "b".repeat(60) }),
        )
        .await;
    assert_eq!(http.status, StatusCode::TOO_MANY_REQUESTS);
    let words = http.json()["error"].as_str().unwrap().to_owned();
    let r = save_doc(&w, &cy, json!({ "name": "b", "text": "b".repeat(60) })).await;
    assert!(is_error(&r), "{r}");
    assert_eq!(first_text(&r), words);
    let r = w
        .tool(
            &cy,
            "save_image",
            json!({ "name": "pic", "mime": "image/png", "data": b64(&png(60)) }),
        )
        .await;
    assert!(is_error(&r), "{r}");
    assert_eq!(first_text(&r), words);
    assert!(listed(&w, &cy).await.is_empty());
}

#[tokio::test]
async fn mcp_save_refused_for_an_erased_person() {
    let w = vault_world(Quotas::default());
    let f = w.tenant("acme").await;
    let (bea_id, bea) = w.member(&f, "Bea", None, &["member"]).await;
    // Erased in the graph while her token is still known (the erase route also ends her
    // credentials, which would make this a 401 before any check).
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    rt.graph
        .erase_person(
            &rt.ctx(ko_kernel::Actor::System),
            bea_id,
            chrono::Utc::now(),
        )
        .await
        .unwrap();
    for (tool, args) in [
        (
            "save_document",
            json!({ "name": "n", "text": "after erasure" }),
        ),
        (
            "save_image",
            json!({ "name": "pic", "mime": "image/png", "data": b64(&png(8)) }),
        ),
    ] {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": args }
        });
        let r = w.rpc(&bea, body).await;
        // The same refusal as the Vault's routes: an erased person saves nothing.
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
        assert_eq!(r.json()["code"], "person_erased");
    }
    // Nothing was stored, for anyone.
    let all = rt
        .files()
        .unwrap()
        .list(&rt.system_ctx(), &ko_files::ItemFilter::default())
        .await
        .unwrap();
    assert!(all.is_empty(), "{} items", all.len());
}

#[tokio::test]
async fn mcp_save_image_checks_mime_and_size() {
    let w = vault_world(Quotas::default());
    let (_, bea, _) = two_members(&w).await;
    let call = |args: Value| w.tool(&bea, "save_image", args);

    // A PNG and a JPEG, each what it says.
    let r = call(json!({ "name": "shot.png", "mime": "image/png", "data": b64(&png(32)) })).await;
    let png_id = id_in(&r);
    assert_eq!(r["structuredContent"]["placement"], "personal");
    let r = call(json!({ "name": "shot.jpg", "mime": "image/jpeg", "data": b64(&jpeg(32)) })).await;
    let jpg_id = id_in(&r);
    for (id, mime) in [(&png_id, "image/png"), (&jpg_id, "image/jpeg")] {
        let item = w.get(&format!("/v1/files/{id}"), &bea).await.json();
        assert_eq!(item["mime"], mime, "{item}");
        assert_eq!(item["placement"], "personal");
    }
    // It went through the upload path: perception ran on it, as on any upload.
    let item = w.get(&format!("/v1/files/{png_id}"), &bea).await.json();
    assert_ne!(item["extraction"]["state"], "pending", "{item}");

    // Refused: the magic number of the other type, HTML called a PNG, another type, bad base64,
    // empty, and over 700 KiB.
    for (args, words) in [
        (
            json!({ "name": "x", "mime": "image/png", "data": b64(&jpeg(8)) }),
            "not a PNG",
        ),
        (
            json!({ "name": "x", "mime": "image/jpeg", "data": b64(&png(8)) }),
            "not a JPEG",
        ),
        (
            json!({ "name": "x", "mime": "image/png", "data": b64(b"<html><script>1</script></html>") }),
            "not a PNG",
        ),
        (
            json!({ "name": "x", "mime": "image/gif", "data": b64(b"GIF89a....") }),
            "image/png or image/jpeg",
        ),
        (
            json!({ "name": "x", "mime": "image/png", "data": "not base64!!" }),
            "base64",
        ),
        (
            json!({ "name": "x", "mime": "image/png", "data": "" }),
            "empty",
        ),
        (
            json!({ "name": "x", "mime": "image/png", "data": b64(&png(700 * 1024)) }),
            "700 KiB",
        ),
    ] {
        let r = call(args).await;
        assert!(is_error(&r), "{r}");
        assert!(first_text(&r).contains(words), "{words}: {r}");
    }
    // Exactly 700 KiB is taken.
    let r = call(json!({ "name": "max", "mime": "image/png", "data": b64(&png(700 * 1024 - 8)) }))
        .await;
    let _ = id_in(&r);
    assert_eq!(listed(&w, &bea).await.len(), 3);
}

#[tokio::test]
async fn mcp_save_image_links_to_own_document_only() {
    let w = vault_world(Quotas::default());
    let (_, bea, cy) = two_members(&w).await;
    let doc = id_in(
        &save_doc(
            &w,
            &bea,
            json!({ "name": "Notes", "text": "# Notes\n\nSeen today." }),
        )
        .await,
    );

    // Linked from her own document: a new version that ends with the image reference.
    let r = w
        .tool(
            &bea,
            "save_image",
            json!({ "name": "Billing screen", "mime": "image/png", "data": b64(&png(16)), "document": doc }),
        )
        .await;
    let img = id_in(&r);
    let item = w.get(&format!("/v1/files/{doc}"), &bea).await.json();
    assert_eq!(item["version"], 2, "{item}");
    let v2 = w
        .get(&format!("/v1/files/{doc}/versions/2"), &bea)
        .await
        .json();
    let text = v2["text"].as_str().unwrap();
    assert!(text.starts_with("# Notes\n\nSeen today."), "{text}");
    assert!(
        text.trim_end()
            .ends_with(&format!("![Billing screen](/vault/{img})")),
        "{text}"
    );

    // Someone else's document, a missing one, a shared one of hers, and an image: refused,
    // and no image is saved.
    let cy_doc = id_in(&save_doc(&w, &cy, json!({ "name": "Cy's", "text": "mine" })).await);
    let shared = id_in(&save_doc(&w, &bea, json!({ "name": "Shared", "text": "for all" })).await);
    let r = w
        .post(
            &format!("/v1/files/{shared}/share"),
            &bea,
            json!({ "placement": "company" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let before = listed(&w, &bea).await.len();
    for (n, target) in [
        cy_doc.clone(),
        "00000000-0000-0000-0000-000000000000".to_owned(),
        "not-a-uuid".to_owned(),
        shared.clone(),
        img.clone(),
    ]
    .into_iter()
    .enumerate()
    {
        let r = w
            .tool(
                &bea,
                "save_image",
                json!({ "name": "x", "mime": "image/png", "data": b64(&png(100 + n)), "document": target }),
            )
            .await;
        assert!(is_error(&r), "{target}: {r}");
    }
    assert_eq!(listed(&w, &bea).await.len(), before);
    // Cy's document is untouched (still version 1) and says nothing to Bea.
    let item = w.get(&format!("/v1/files/{cy_doc}"), &cy).await.json();
    assert_eq!(item["version"], 1);
    let item = w.get(&format!("/v1/files/{shared}"), &bea).await.json();
    assert_eq!(item["version"], 1);
}

#[tokio::test]
async fn mcp_saved_items_are_unreadable_by_other_members() {
    let w = vault_world(Quotas::default());
    let (_, bea, cy) = two_members(&w).await;
    let doc = id_in(
        &save_doc(
            &w,
            &bea,
            json!({ "name": "Private notes", "text": "ZQX private words" }),
        )
        .await,
    );
    let img = id_in(
        &w.tool(
            &bea,
            "save_image",
            json!({ "name": "private.png", "mime": "image/png", "data": b64(&png(12)), "document": doc }),
        )
        .await,
    );
    // Bea sees both.
    let mine = listed(&w, &bea).await;
    assert!(mine.contains(&doc) && mine.contains(&img), "{mine:?}");
    // Cy, in the same workspace, sees neither: not listed, 404 on read, and MCP is the same.
    assert!(listed(&w, &cy).await.is_empty());
    for id in [&doc, &img] {
        for path in ["", "/text", "/content", "/versions"] {
            let r = w.get(&format!("/v1/files/{id}{path}"), &cy).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}: {}", r.text());
        }
        let r = w.tool(&cy, "read_file", json!({ "id": id })).await;
        assert!(is_error(&r), "{r}");
    }
    let r = w.tool(&cy, "list_files", json!({})).await;
    assert_eq!(r["structuredContent"]["files"], json!([]));
    let r = w
        .tool(&cy, "search", json!({ "query": "ZQX private words" }))
        .await;
    assert!(!r.to_string().contains("ZQX"), "{r}");
}

#[tokio::test]
async fn mcp_tools_list_includes_save_tools() {
    let w = vault_world(Quotas::default());
    let (_, bea, _) = two_members(&w).await;
    let r = w
        .rpc(
            &bea,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
        )
        .await;
    let tools = r.json()["result"]["tools"].as_array().unwrap().clone();
    let get = |name: &str| {
        tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing"))
            .clone()
    };
    let doc = get("save_document");
    let img = get("save_image");
    for t in [&doc, &img] {
        let d = t["description"].as_str().unwrap();
        assert!(
            d.contains("private to you until you share it in the app"),
            "{d}"
        );
        assert_eq!(t["inputSchema"]["type"], "object");
        assert_eq!(t["inputSchema"]["additionalProperties"], false);
    }
    assert_eq!(doc["inputSchema"]["required"], json!(["name", "text"]));
    assert_eq!(
        img["inputSchema"]["required"],
        json!(["name", "mime", "data"])
    );
    assert_eq!(
        img["inputSchema"]["properties"]["mime"]["enum"],
        json!(["image/png", "image/jpeg"])
    );
    let props = |t: &Value| {
        let mut k: Vec<String> = t["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        k.sort();
        k
    };
    assert_eq!(props(&doc), ["labels", "name", "source", "text"]);
    assert_eq!(props(&img), ["data", "document", "labels", "mime", "name"]);
}

#[tokio::test]
async fn mcp_save_is_audited_without_content() {
    let w = vault_world(Quotas::default());
    let (f, bea, _) = two_members(&w).await;
    let words = "ZQXAUDIT salary of the finance lead";
    let doc = id_in(
        &save_doc(
            &w,
            &bea,
            json!({ "name": "ZQXNAME payroll", "text": words, "source": "ZQXSOURCE screen" }),
        )
        .await,
    );
    let bytes = png(20);
    let encoded = b64(&bytes);
    let img = id_in(
        &w.tool(
            &bea,
            "save_image",
            json!({ "name": "ZQXIMG.png", "mime": "image/png", "data": encoded, "document": doc }),
        )
        .await,
    );
    let ledger = w.get("/v1/audit?limit=1000", &f.admin_token).await;
    assert_eq!(ledger.status, StatusCode::OK, "{}", ledger.text());
    let ledger = ledger.text();
    let lines: Vec<Value> = ledger
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let with = |tool: &str, item: &str| {
        lines.iter().any(|l| {
            let s = l.to_string();
            s.contains(tool) && s.contains(item) && s.contains("mcp")
        })
    };
    assert!(with("save_document", &doc), "{ledger}");
    assert!(with("save_image", &img), "{ledger}");
    // The link is a new version of the document, audited too.
    assert!(
        lines
            .iter()
            .filter(|l| l.to_string().contains(&doc))
            .count()
            >= 2,
        "{ledger}"
    );
    for secret in [
        "ZQXAUDIT",
        "ZQXNAME",
        "ZQXSOURCE",
        "ZQXIMG",
        encoded.as_str(),
    ] {
        assert!(!ledger.contains(secret), "{secret} in the audit log");
    }
}
