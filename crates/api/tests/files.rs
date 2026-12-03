#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The upload vault over HTTP and MCP (spec 0052): access, safe downloads, limits, sharing,
//! attachments to chats, erasure, quota and audit.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::*;
use futures::stream;
use http_body_util::BodyExt;
use ko_api::Quotas;
use serde_json::{Value, json};
use tower::ServiceExt;

const BOUNDARY: &str = "----ko-test-boundary";
const UNKNOWN: &str = "00000000-0000-7000-8000-000000000000";

/// A multipart body: text fields first, then the file.
fn multipart(fields: &[(&str, &str)], file: Option<(&str, &str, &[u8])>) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    if let Some((filename, mime, bytes)) = file {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

async fn upload(
    w: &World,
    token: &str,
    name: &str,
    mime: &str,
    bytes: &[u8],
    placement: &str,
) -> Resp {
    let (ct, body) = multipart(&[("placement", placement)], Some((name, mime, bytes)));
    w.post_bytes("/v1/files", token, &ct, body).await
}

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

use ko_kernel::PersonId;

const TERMS: &[u8] = b"Payment terms are net 45 days for Acme.\n\nRenewals happen in January.\n";

fn id_of(r: &Resp) -> String {
    r.json()["id"].as_str().unwrap().to_owned()
}

/// Answers the next question by citing the first attached file.
fn cite_the_attachment(w: &World) {
    *w.hook.lock().unwrap() = Some(Box::new(|req| {
        if req.purpose != ko_models::Purpose::Answer {
            return None;
        }
        let prompt: String = req
            .messages
            .iter()
            .map(|m| m.content.clone())
            .collect::<Vec<_>>()
            .join("\n");
        if prompt.contains("[A1] file") {
            Some(Ok(json!({
                "answerable": true, "answer": "Acme pays net 45 days [A1].",
                "used": [], "used_attachments": [1], "confidence": 0.9
            })))
        } else {
            None
        }
    }));
}

async fn new_thread(w: &World, token: &str) -> String {
    let r = w
        .post("/v1/threads", token, json!({ "title": "Terms" }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    id_of(&r)
}

async fn ask_with(w: &World, token: &str, thread: &str, message: &str, items: &[&str]) -> Resp {
    w.post(
        &format!("/v1/threads/{thread}/ask"),
        token,
        json!({ "message": message, "attachments": items }),
    )
    .await
}

// ------------------------------------------------------------------------------------------

#[tokio::test]
async fn upload_list_get_text_and_download_round_trip() {
    let (w, _, (_, bea), (_, cy)) = world().await;
    let r = upload(&w, &bea, "terms.md", "text/markdown", TERMS, "personal").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let item = r.json();
    let id = item["id"].as_str().unwrap().to_owned();
    assert_eq!(item["name"], "terms.md");
    assert_eq!(item["size"], TERMS.len());
    assert_eq!(item["placement"], "personal");
    assert_eq!(item["duplicate"], false);
    assert_eq!(item["mine"], true);
    assert_eq!(item["uploader_name"], "Bea");
    // The worker ran inline: the text has been read.
    assert_eq!(item["extraction"]["state"], "done", "{item}");

    // The list shows it to Bea and to nobody else.
    let list = w.get("/v1/files", &bea).await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.json()["items"].as_array().unwrap().len(), 1);
    assert!(list.json()["next_cursor"].is_null());
    let theirs = w.get("/v1/files", &cy).await;
    assert!(theirs.json()["items"].as_array().unwrap().is_empty());

    // The item page.
    let page = w.get(&format!("/v1/files/{id}"), &bea).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text());
    let page = page.json();
    assert_eq!(page["visibility"]["summary"], "Only you");
    assert_eq!(page["can_share"], true);
    assert_eq!(page["can_erase"], true);
    assert!(page["perceptions"].as_array().unwrap().is_empty());
    assert!(page["attached_to"].as_array().unwrap().is_empty());

    // The text and the bytes.
    let text = w.get(&format!("/v1/files/{id}/text"), &bea).await.json();
    assert!(text["text"].as_str().unwrap().contains("net 45 days"));
    let bytes = w.get(&format!("/v1/files/{id}/content"), &bea).await;
    assert_eq!(bytes.status, StatusCode::OK);
    assert_eq!(bytes.body, TERMS);

    // The same bytes again, in the same place: the existing item, 200.
    let again = upload(&w, &bea, "copy.md", "text/markdown", TERMS, "personal").await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.text());
    assert_eq!(again.json()["duplicate"], true);
    assert_eq!(again.json()["id"], id.as_str());

    // Filters and paging.
    for n in 0..3 {
        let body = format!("note number {n}\n");
        let r = upload(
            &w,
            &bea,
            &format!("n{n}.txt"),
            "text/plain",
            body.as_bytes(),
            "personal",
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    }
    let page1 = w.get("/v1/files?limit=2", &bea).await.json();
    assert_eq!(page1["items"].as_array().unwrap().len(), 2);
    let cursor = page1["next_cursor"].as_str().unwrap().to_owned();
    let page2 = w
        .get(&format!("/v1/files?limit=2&cursor={cursor}"), &bea)
        .await
        .json();
    assert_eq!(page2["items"].as_array().unwrap().len(), 2);
    assert!(page2["next_cursor"].is_null());
    let seen: std::collections::BTreeSet<&str> = page1["items"]
        .as_array()
        .unwrap()
        .iter()
        .chain(page2["items"].as_array().unwrap())
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(seen.len(), 4, "paging repeated or skipped an item");
    let found = w.get("/v1/files?q=N1.T", &bea).await.json();
    assert_eq!(found["items"].as_array().unwrap().len(), 1);
    let none = w.get("/v1/files?placement=company", &bea).await.json();
    assert!(none["items"].as_array().unwrap().is_empty());
    assert_eq!(
        w.get("/v1/files?placement=nowhere", &bea).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.get("/v1/files?cursor=garbage", &bea).await.status,
        StatusCode::BAD_REQUEST
    );

    // Not a multipart form, and no token.
    let r = w
        .post_bytes("/v1/files", &bea, "application/json", b"{}".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let (ct, body) = multipart(&[("placement", "personal")], None);
    let r = w.post_bytes("/v1/files", &bea, &ct, body).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "no file field");
    let (ct, body) = multipart(
        &[("placement", "the moon")],
        Some(("a.txt", "text/plain", b"x")),
    );
    assert_eq!(
        w.post_bytes("/v1/files", &bea, &ct, body).await.status,
        StatusCode::BAD_REQUEST
    );
    let r = w.send(Method::GET, "/v1/files", None, None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn without_a_vault_files_are_501() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let r = upload(
        &w,
        &f.admin_token,
        "a.txt",
        "text/plain",
        b"hello",
        "personal",
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_IMPLEMENTED, "{}", r.text());
    assert_eq!(r.json()["code"], "files_unavailable");
    assert_eq!(
        w.get("/v1/files", &f.admin_token).await.status,
        StatusCode::NOT_IMPLEMENTED
    );
}

#[tokio::test]
async fn download_is_an_attachment_with_nosniff_sandbox_and_the_detected_type() {
    let (w, _, (_, bea), _) = world().await;
    // HTML that would run a script, called a picture by the uploader.
    let html = b"<html><body><script>fetch('/v1/me')</script>hi</body></html>";
    let r = upload(
        &w,
        &bea,
        "r\u{e9}sum\u{e9}.png",
        "image/png",
        html,
        "personal",
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = id_of(&r);
    assert_eq!(
        r.json()["mime"],
        "text/html",
        "the type comes from the bytes"
    );

    let d = w.get(&format!("/v1/files/{id}/content"), &bea).await;
    assert_eq!(d.status, StatusCode::OK);
    assert_eq!(d.body, html.as_slice());
    let h = |name: &str| d.headers.get(name).map(|v| v.to_str().unwrap().to_owned());
    assert_eq!(h("content-type").as_deref(), Some("text/html"));
    let disposition = h("content-disposition").unwrap();
    assert!(disposition.starts_with("attachment;"), "{disposition}");
    assert!(disposition.is_ascii(), "no raw non-ASCII: {disposition}");
    assert!(
        disposition.contains("filename*=UTF-8''r%C3%A9sum%C3%A9.png"),
        "{disposition}"
    );
    assert_eq!(h("x-content-type-options").as_deref(), Some("nosniff"));
    assert!(h("content-security-policy").unwrap().contains("sandbox"));
    assert_eq!(h("cache-control").as_deref(), Some("private, no-store"));

    // An SVG is the same: an attachment, never inline.
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
    let r = upload(&w, &bea, "logo.svg", "image/svg+xml", svg, "personal").await;
    let d = w
        .get(&format!("/v1/files/{}/content", id_of(&r)), &bea)
        .await;
    assert!(
        d.headers[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("attachment")
    );
    assert!(
        d.headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("sandbox")
    );
}

#[tokio::test]
async fn oversize_is_413_before_the_body_is_read() {
    let (w, _, (_, bea), _) = world().await;
    let polled = Arc::new(AtomicBool::new(false));
    let flag = polled.clone();
    let body = Body::from_stream(stream::poll_fn(move |_| {
        flag.store(true, Ordering::SeqCst);
        std::task::Poll::Ready(None::<Result<Vec<u8>, std::io::Error>>)
    }));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/v1/files")
        .header(header::AUTHORIZATION, format!("Bearer {bea}"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .header(header::CONTENT_LENGTH, (40 * 1024 * 1024).to_string())
        .body(body)
        .unwrap();
    let response = w.router.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["code"], "file_too_large");
    assert!(
        !polled.load(Ordering::SeqCst),
        "the body must not be read when its declared size is over the limit"
    );

    // A client that does not say how long the body is: refused while it streams, having read
    // no more than a little over the limit.
    let read = Arc::new(AtomicUsize::new(0));
    let counter = read.clone();
    let mut sent_head = false;
    let mut chunks = 0usize;
    let mut pending = false;
    // Like a socket: data arrives a piece at a time, with the reader waiting in between.
    let body = Body::from_stream(stream::poll_fn(move |cx| {
        pending = !pending;
        if pending {
            cx.waker().wake_by_ref();
            return std::task::Poll::Pending;
        }
        if !sent_head {
            sent_head = true;
            let head = format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"big.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            );
            counter.fetch_add(head.len(), Ordering::SeqCst);
            return std::task::Poll::Ready(Some(Ok::<_, std::io::Error>(head.into_bytes())));
        }
        chunks += 1;
        if chunks > 1024 {
            return std::task::Poll::Ready(None);
        }
        counter.fetch_add(64 * 1024, Ordering::SeqCst);
        std::task::Poll::Ready(Some(Ok(vec![b'x'; 64 * 1024])))
    }));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/v1/files")
        .header(header::AUTHORIZATION, format!("Bearer {bea}"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(body)
        .unwrap();
    let response = w.router.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let said = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{}",
        String::from_utf8_lossy(&said)
    );
    let total = read.load(Ordering::SeqCst);
    assert!(
        total < 30 * 1024 * 1024,
        "read {total} bytes of a 64 MB stream before refusing"
    );
}

#[tokio::test]
async fn unreadable_item_is_404_everywhere_including_attach() {
    let (w, _, (_, bea), (_, cy)) = world().await;
    let id = id_of(&upload(&w, &bea, "terms.md", "text/markdown", TERMS, "personal").await);
    let thread = new_thread(&w, &cy).await;
    let interview = w
        .post(
            "/v1/interviews",
            &cy,
            json!({ "topic": "Renewals", "mode": "text", "language": "en" }),
        )
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // What Cy sees for Bea's file is what Cy sees for a file that never existed.
    let probe = |method: Method, uri: String, body: Option<Value>| {
        let (w, cy) = (&w, cy.clone());
        async move { w.send(method, &uri, Some(&cy), body).await }
    };
    let real = format!("/v1/files/{id}");
    let fake = format!("/v1/files/{UNKNOWN}");
    for (method, tail, body) in [
        (Method::GET, "", None),
        (Method::GET, "/text", None),
        (Method::GET, "/content", None),
        (
            Method::POST,
            "/perceptions",
            Some(json!({ "text": "stale", "scope": "item" })),
        ),
        (
            Method::POST,
            "/share",
            Some(json!({ "placement": "company" })),
        ),
        (
            Method::PUT,
            "/labels",
            Some(json!({ "labels": ["confidential"] })),
        ),
        (Method::DELETE, "", None),
    ] {
        let a = probe(method.clone(), format!("{real}{tail}"), body.clone()).await;
        let b = probe(method.clone(), format!("{fake}{tail}"), body).await;
        assert_eq!(
            a.status,
            StatusCode::NOT_FOUND,
            "{method} {tail}: {}",
            a.text()
        );
        assert_eq!(
            a.body, b.body,
            "{method} {tail}: a hidden file looks like a missing one"
        );
    }

    // Attaching it anywhere is the same 404, and nothing is attached.
    let r = ask_with(&w, &cy, &thread, "What are the terms?", &[&id]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    let r = w
        .post(
            &format!("/v1/interviews/{interview}/attachments"),
            &cy,
            json!({ "item": id }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .post(
            &format!("/v1/conflicts/{UNKNOWN}/evidence"),
            &cy,
            json!({ "item": id }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let t = w.get(&format!("/v1/threads/{thread}"), &cy).await.json();
    assert_eq!(t["attachments"]["hidden"], 0);
    assert!(t["turns"].as_array().unwrap().is_empty());

    // Bea's own file that she can read, on a target that is not hers: also a 404.
    let r = w
        .post(
            &format!("/v1/interviews/{interview}/attachments"),
            &bea,
            json!({ "item": id }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "someone else's interview");
    let r = ask_with(&w, &bea, &thread, "What are the terms?", &[&id]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "someone else's thread");
    // A bad id is a 400, not a 404.
    let r = ask_with(&w, &cy, &thread, "Hello there", &["not-an-id"]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn perception_is_listed_with_its_author() {
    let (w, _, (_, bea), (_, cy)) = world().await;
    let id = id_of(&upload(&w, &bea, "prices.txt", "text/plain", TERMS, "personal").await);
    // An empty view is refused.
    let r = w
        .post(
            &format!("/v1/files/{id}/perceptions"),
            &bea,
            json!({ "text": "  " }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // A view takes the audience the file has when it is written: made now it would stay
    // Bea's own after sharing, so the file is shared first.
    let r = w
        .post(
            &format!("/v1/files/{id}/share"),
            &bea,
            json!({ "placement": "company" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w
        .post(
            &format!("/v1/files/{id}/perceptions"),
            &bea,
            json!({ "text": "This price list is out of date.", "scope": "item" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    // A second person adds a view of their own, for themselves only.
    let r = w
        .post(
            &format!("/v1/files/{id}/perceptions"),
            &cy,
            json!({ "text": "Section 3 was never agreed.", "scope": "personal" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());

    let bea_sees = w.get(&format!("/v1/files/{id}"), &bea).await.json();
    let views = bea_sees["perceptions"].as_array().unwrap();
    assert_eq!(
        views.len(),
        1,
        "Cy's personal view is Cy's alone: {views:?}"
    );
    assert_eq!(views[0]["author_name"], "Bea");
    assert_eq!(views[0]["text"], "This price list is out of date.");
    assert_eq!(views[0]["mine"], true);

    let cy_sees = w.get(&format!("/v1/files/{id}"), &cy).await.json();
    let views = cy_sees["perceptions"].as_array().unwrap();
    assert_eq!(views.len(), 2);
    let by: std::collections::BTreeSet<&str> = views
        .iter()
        .map(|v| v["author_name"].as_str().unwrap())
        .collect();
    assert_eq!(by, ["Bea", "Cy"].into());
    let mine: Vec<&Value> = views.iter().filter(|v| v["mine"] == true).collect();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0]["author_name"], "Cy");
}

#[tokio::test]
async fn share_widens_and_then_others_can_read_and_cite() {
    let (w, f, (_, bea), (_, cy)) = world().await;
    let id = id_of(&upload(&w, &bea, "terms.md", "text/markdown", TERMS, "personal").await);
    assert_eq!(
        w.get(&format!("/v1/files/{id}"), &cy).await.status,
        StatusCode::NOT_FOUND
    );

    // Cy cannot share Bea's file; Bea can, and only to a wider audience.
    let r = w
        .post(
            &format!("/v1/files/{id}/share"),
            &cy,
            json!({ "placement": "company" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .post(
            &format!("/v1/files/{id}/share"),
            &bea,
            json!({ "placement": "personal" }),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::CONFLICT,
        "personal is not wider than personal"
    );
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net 45",
        "Acme pays net 45 days.",
    )]));
    let r = w
        .post(
            &format!("/v1/files/{id}/share"),
            &bea,
            json!({ "placement": "company" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["placement"], "company");
    let r = w
        .post(
            &format!("/v1/files/{id}/share"),
            &bea,
            json!({ "placement": "company" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "already as wide as it gets");
    assert_eq!(r.json()["code"], "not_wider");

    // Now Cy reads it, sees who can see it, and the claims drawn from it.
    let page = w.get(&format!("/v1/files/{id}"), &cy).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text());
    let page = page.json();
    assert_eq!(page["visibility"]["summary"], "Everyone in the company");
    assert_eq!(page["can_share"], false, "Cy did not add it");
    assert_eq!(page["can_erase"], false);
    let knowledge = page["knowledge"].as_array().unwrap();
    assert_eq!(knowledge.len(), 1, "{page}");
    assert_eq!(knowledge[0]["statement"], "Acme pays net 45 days.");

    // Cy cites it in a chat of their own.
    cite_the_attachment(&w);
    let thread = new_thread(&w, &cy).await;
    let r = ask_with(&w, &cy, &thread, "What are the payment terms?", &[&id]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let events = parse_sse(&r.text());
    let answer = events.iter().find(|(n, _)| n == "answer").unwrap();
    assert!(
        answer.1["text"].as_str().unwrap().contains("[A1]"),
        "{answer:?}"
    );
    assert_eq!(answer.1["attachments_used"], json!(["terms.md"]));
    // The admin never saw it as theirs, and Bea's file is on Cy's page now.
    let t = w.get(&format!("/v1/threads/{thread}"), &cy).await.json();
    assert_eq!(t["attachments"]["items"][0]["name"], "terms.md");
    let page = w
        .get(&format!("/v1/files/{id}"), &f.admin_token)
        .await
        .json();
    assert_eq!(page["can_share"], false, "already as wide as it gets");
    assert_eq!(
        page["can_relabel"], true,
        "an admin may relabel what they can read"
    );
    let attached = page["attached_to"].as_array().unwrap();
    assert!(
        attached.is_empty(),
        "the admin cannot read Cy's chat, so it is not listed: {attached:?}"
    );
    let mine = w.get(&format!("/v1/files/{id}"), &cy).await.json();
    assert_eq!(mine["attached_to"][0]["kind"], "thread");
    assert_eq!(mine["attached_to"][0]["label"], "Terms");
}

#[tokio::test]
async fn ask_with_attachment_cites_it_and_lists_it_on_the_turn() {
    let (w, _, (_, bea), _) = world().await;
    cite_the_attachment(&w);
    let id = id_of(&upload(&w, &bea, "terms.md", "text/markdown", TERMS, "personal").await);
    let thread = new_thread(&w, &bea).await;
    let r = ask_with(&w, &bea, &thread, "What are the payment terms?", &[&id]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let events = parse_sse(&r.text());
    assert!(names(&events).contains(&"turn"), "{events:?}");
    let answer = events.iter().find(|(n, _)| n == "answer").unwrap();
    assert!(answer.1["text"].as_str().unwrap().contains("[A1]"));
    assert_eq!(answer.1["attachments_used"], json!(["terms.md"]));

    // The stored turn lists its attachment and which marker it carries.
    let t = w.get(&format!("/v1/threads/{thread}"), &bea).await.json();
    let turn = &t["turns"][0];
    assert_eq!(turn["attachments"]["items"][0]["name"], "terms.md");
    assert_eq!(turn["attachments"]["hidden"], 0);
    assert_eq!(
        turn["attachment_refs"],
        json!([{ "marker": "A1", "name": "terms.md" }])
    );
    assert_eq!(t["attachments"]["items"][0]["id"], id.as_str());

    // A later question without attachments still reads the thread's files.
    let r = ask_with(&w, &bea, &thread, "And the payment terms again?", &[]).await;
    let events = parse_sse(&r.text());
    let answer = events.iter().find(|(n, _)| n == "answer").unwrap();
    assert_eq!(answer.1["attachments_used"], json!(["terms.md"]));

    // Too many attachments is a plain refusal.
    let many: Vec<&str> = std::iter::repeat_n(id.as_str(), 11).collect();
    let r = ask_with(&w, &bea, &thread, "Anything else?", &many).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn thread_reader_without_access_sees_a_hidden_attachment_count() {
    let (w, _, (_, bea), (cy_id, cy)) = world().await;
    cite_the_attachment(&w);
    // (A file whose name matched the question would put it in the answer's focus and hide the
    // whole turn from Cy, which is also right, but is not what this test is about.)
    let id = id_of(&upload(&w, &bea, "q3-notes.md", "text/markdown", TERMS, "personal").await);
    let thread = new_thread(&w, &bea).await;
    let r = ask_with(&w, &bea, &thread, "What are the payment terms?", &[&id]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w
        .put(
            &format!("/v1/threads/{thread}/people/{cy_id}"),
            &bea,
            json!({ "role": "viewer" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let r = w.get(&format!("/v1/threads/{thread}"), &cy).await;
    assert_eq!(r.status, StatusCode::OK);
    let t = r.json();
    let turn = &t["turns"][0];
    assert_eq!(turn["attachments"]["items"], json!([]), "{t}");
    assert_eq!(turn["attachments"]["hidden"], 1);
    assert_eq!(t["attachments"]["hidden"], 1);
    // The answer used a file Cy may not read: its place is kept, its name is not sent.
    let answer = turn["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["event"] == "answer")
        .unwrap();
    assert_eq!(answer["data"]["attachments_used"], json!([null]));
    assert_eq!(
        turn["attachment_refs"],
        json!([{ "marker": null, "name": null }])
    );
    assert!(
        !r.text().contains("q3-notes.md"),
        "the name of a file the reader cannot see must not be in the response"
    );
}

#[tokio::test]
async fn erase_removes_bytes_text_and_claims() {
    let (w, f, (_, bea), (_, cy)) = world().await;
    w.script_ok(extraction(vec![claim(
        "payment_terms",
        "net 45",
        "Acme pays net 45 days.",
    )]));
    let r = upload(&w, &bea, "terms.md", "text/markdown", TERMS, "company").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = id_of(&r);
    let page = w.get(&format!("/v1/files/{id}"), &cy).await.json();
    let claim_id = page["knowledge"][0]["id"].as_str().unwrap().to_owned();

    // Cy cannot erase it (not theirs, not an admin); Bea can.
    let r = w.delete(&format!("/v1/files/{id}"), &cy).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    let r = w.delete(&format!("/v1/files/{id}"), &bea).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["erased"], true);
    assert_eq!(r.json()["retracted_claims"].as_array().unwrap().len(), 1);

    for tail in ["", "/text", "/content"] {
        for token in [&bea, &cy, &f.admin_token] {
            let r = w.get(&format!("/v1/files/{id}{tail}"), token).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{tail}");
        }
    }
    assert!(
        w.get("/v1/files", &cy).await.json()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // The claim is retracted, the bytes are gone from the vault, and the text is not in the
    // history in the clear.
    let node = w.get(&format!("/v1/nodes/{claim_id}"), &cy).await.json();
    assert_eq!(node["node"]["props"]["status"], "retracted", "{node}");
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let files = rt.files().unwrap();
    let item: ko_files::ItemId = id.parse().unwrap();
    assert!(files.download(&rt.system_ctx(), item).await.is_err());
    assert!(!w.history_contains(&f, "net 45 days for Acme").await);
    // Erasing again is not found, never an error of the server.
    assert_eq!(
        w.delete(&format!("/v1/files/{id}"), &bea).await.status,
        StatusCode::NOT_FOUND
    );
    // An admin may erase someone else's readable file.
    let r = upload(
        &w,
        &bea,
        "other.txt",
        "text/plain",
        b"other file text",
        "company",
    )
    .await;
    let other = id_of(&r);
    let r = w
        .delete(&format!("/v1/files/{other}"), &f.admin_token)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

#[tokio::test]
async fn storage_quota_is_enforced() {
    let w = World::with_options(WorldOptions {
        vault: true,
        quotas: Quotas {
            storage_bytes: Some(100),
            ..Quotas::default()
        },
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let (_, bea) = w.member(&f, "Bea", None, &["member"]).await;
    let (_, cy) = w.member(&f, "Cy", None, &["member"]).await;
    let a = vec![b'a'; 60];
    let b = vec![b'b'; 60];
    let r = upload(&w, &bea, "a.txt", "text/plain", &a, "personal").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let first = id_of(&r);
    // 60 + 60 is over 100, for anyone in the workspace.
    let r = upload(&w, &cy, "b.txt", "text/plain", &b, "personal").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.text());
    assert_eq!(r.json()["code"], "quota_exceeded");
    assert!(r.json()["error"].as_str().unwrap().contains("storage"));
    // Erasing frees the room.
    assert_eq!(
        w.delete(&format!("/v1/files/{first}"), &bea).await.status,
        StatusCode::OK
    );
    let r = upload(&w, &cy, "b.txt", "text/plain", &b, "personal").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

#[tokio::test]
async fn mcp_file_tools_follow_the_same_access() {
    let (w, _, (_, bea), (_, cy)) = world().await;
    let id = id_of(&upload(&w, &bea, "terms.md", "text/markdown", TERMS, "personal").await);
    let thread = new_thread(&w, &bea).await;
    let cy_thread = new_thread(&w, &cy).await;

    let list = w.tool(&bea, "list_files", json!({})).await;
    assert_eq!(
        list["structuredContent"]["files"].as_array().unwrap().len(),
        1
    );
    let theirs = w.tool(&cy, "list_files", json!({})).await;
    assert!(
        theirs["structuredContent"]["files"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let named = w
        .tool(&bea, "list_files", json!({ "query": "nothing like it" }))
        .await;
    assert!(
        named["structuredContent"]["files"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let read = w.tool(&bea, "read_file", json!({ "id": id })).await;
    assert_eq!(read["isError"], false, "{read}");
    assert!(
        read["structuredContent"]["text"]
            .as_str()
            .unwrap()
            .contains("net 45 days")
    );
    let denied = w.tool(&cy, "read_file", json!({ "id": id })).await;
    assert_eq!(denied["isError"], true);
    let missing = w.tool(&cy, "read_file", json!({ "id": UNKNOWN })).await;
    assert_eq!(
        denied["content"], missing["content"],
        "unreadable looks like missing"
    );

    // Attaching: the owner to her thread; not to someone else's thread; not a file she
    // cannot read.
    let ok = w
        .tool(&bea, "attach_file", json!({ "id": id, "thread": thread }))
        .await;
    assert_eq!(ok["isError"], false, "{ok}");
    let t = w.get(&format!("/v1/threads/{thread}"), &bea).await.json();
    assert_eq!(t["attachments"]["items"][0]["name"], "terms.md");
    let elsewhere = w
        .tool(
            &bea,
            "attach_file",
            json!({ "id": id, "thread": cy_thread }),
        )
        .await;
    assert_eq!(elsewhere["isError"], true);
    let unreadable = w
        .tool(&cy, "attach_file", json!({ "id": id, "thread": cy_thread }))
        .await;
    assert_eq!(unreadable["isError"], true);
    let none = w.tool(&bea, "attach_file", json!({ "id": id })).await;
    assert_eq!(none["isError"], true, "a target is required");
    let tools = w
        .rpc(
            &bea,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
        )
        .await
        .json();
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for tool in ["list_files", "read_file", "attach_file"] {
        assert!(names.contains(&tool), "{tool}");
    }
}

#[tokio::test]
async fn interview_and_conflict_attachments() {
    let (w, f, (_, bea), (_, cy)) = world().await;
    let id = id_of(&upload(&w, &bea, "terms.md", "text/markdown", TERMS, "personal").await);
    let interview = w
        .post(
            "/v1/interviews",
            &bea,
            json!({ "topic": "Renewals", "mode": "text", "language": "en" }),
        )
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = w
        .post(
            &format!("/v1/interviews/{interview}/attachments"),
            &bea,
            json!({ "item": id }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(r.json()["name"], "terms.md");
    let r = w
        .get(&format!("/v1/interviews/{interview}/attachments"), &bea)
        .await;
    assert_eq!(r.json()["items"][0]["name"], "terms.md");
    // Only the interviewee sees the interview's files.
    let r = w
        .get(&format!("/v1/interviews/{interview}/attachments"), &cy)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let page = w.get(&format!("/v1/files/{id}"), &bea).await.json();
    assert_eq!(page["attached_to"][0]["kind"], "interview");

    // A conflict between two statements, with a file as evidence for one side.
    let (c1, c2) = ("Acme pays net 30 days.", "Acme pays net 45 days.");
    w.tenant_claim(&f, f.admin, c1, claim("payment_terms", "net 30", c1))
        .await;
    w.tenant_claim(&f, f.admin, c2, claim("payment_terms", "net 45", c2))
        .await;
    let conflicts = w.get("/v1/conflicts", &f.admin_token).await.json();
    let conflict = &conflicts["conflicts"][0];
    let cid = conflict["id"].as_str().unwrap().to_owned();
    let side = conflict["claims"][0]["id"].as_str().unwrap().to_owned();
    let shared = id_of(
        &upload(
            &w,
            &bea,
            "evidence.txt",
            "text/plain",
            b"the signed contract says net 45",
            "company",
        )
        .await,
    );
    let r = w
        .post(
            &format!("/v1/conflicts/{cid}/evidence"),
            &cy,
            json!({ "item": shared, "side": side }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let r = w
        .post(
            &format!("/v1/conflicts/{cid}/evidence"),
            &cy,
            json!({ "item": shared, "side": UNKNOWN }),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::NOT_FOUND,
        "a side that is not in the conflict"
    );
    let conflicts = w.get("/v1/conflicts", &bea).await.json();
    let evidence = &conflicts["conflicts"][0]["evidence"];
    assert_eq!(
        evidence["sides"][&side]["items"][0]["name"], "evidence.txt",
        "{evidence}"
    );
    // Someone who may not read the file only learns that there is one.
    let r = w
        .post(
            &format!("/v1/files/{shared}/share"),
            &bea,
            json!({ "placement": "company" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "already company");
}

#[tokio::test]
async fn audit_entries_carry_no_content() {
    let (w, f, (_, bea), _) = world().await;
    let name = "payroll-forecast-2027.txt";
    let secret = "salary budget is nine million";
    let id = id_of(&upload(&w, &bea, name, "text/plain", secret.as_bytes(), "personal").await);
    let r = w
        .post(
            &format!("/v1/files/{id}/perceptions"),
            &bea,
            json!({ "text": "my private view about the payroll figure" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    let thread = new_thread(&w, &bea).await;
    let r = w
        .post(
            &format!("/v1/threads/{thread}/ask"),
            &bea,
            json!({ "message": "What is in the file?", "attachments": [id] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        w.post(
            &format!("/v1/files/{id}/share"),
            &bea,
            json!({ "placement": "company" })
        )
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        w.delete(&format!("/v1/files/{id}"), &bea).await.status,
        StatusCode::OK
    );
    // A label the uploader is not cleared for is refused (spec 0065): the file would be hidden
    // from them, and the clearance check on a read has no exception for the uploader.
    let other = id_of(
        &upload(
            &w,
            &bea,
            name,
            "text/plain",
            b"another file entirely",
            "personal",
        )
        .await,
    );
    let r = w
        .put(
            &format!("/v1/files/{other}/labels"),
            &bea,
            json!({ "labels": ["confidential"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(r.json()["code"], "label_not_held");
    assert!(
        r.json()["error"].as_str().unwrap().contains("not cleared"),
        "{}",
        r.text()
    );
    assert_eq!(
        w.get(&format!("/v1/files/{other}"), &bea).await.json()["labels"],
        json!([])
    );
    // Someone cleared for it can: an admin labels their own file, and still sees it.
    let mine = id_of(
        &upload(
            &w,
            &f.admin_token,
            "board-notes.txt",
            "text/plain",
            b"board notes",
            "personal",
        )
        .await,
    );
    let r = w
        .put(
            &format!("/v1/files/{mine}/labels"),
            &f.admin_token,
            json!({ "labels": ["confidential"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["labels"], json!(["confidential"]));
    assert_eq!(
        w.get(&format!("/v1/files/{mine}"), &f.admin_token)
            .await
            .status,
        StatusCode::OK
    );

    // Every audit entry of the tenant, read as the system.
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
    let actions: std::collections::BTreeSet<String> = entries
        .iter()
        .map(|n| n.props["action"].as_str().unwrap().to_owned())
        .collect();
    for action in [
        "upload_file",
        "perceive_file",
        "attach_file",
        "relabel_file",
        "share_file",
        "erase_file",
    ] {
        assert!(
            actions.contains(action),
            "{action} left no audit entry: {actions:?}"
        );
    }
    let all = serde_json::to_string(&entries).unwrap();
    for needle in [name, "payroll", secret, "nine million", "private view"] {
        assert!(
            !all.contains(needle),
            "audit entries mention `{needle}`: {all}"
        );
    }
    // They do say what and how big.
    let upload_entry = entries
        .iter()
        .find(|n| n.props["action"] == "upload_file")
        .unwrap();
    assert_eq!(upload_entry.props["detail"]["size"], secret.len());
    assert_eq!(upload_entry.props["detail"]["item"], id.as_str());
    // And the ledger the admin exports carries no names either.
    let ledger = w.get("/v1/audit", &f.admin_token).await.text();
    assert!(ledger.contains("audit: upload_file"));
    assert!(!ledger.contains("payroll"));
}

// ---- spec 0065: labels at upload, and download with a token

fn labelled_upload(labels: &str, name: &str, bytes: &[u8]) -> (String, Vec<u8>) {
    multipart(
        &[("placement", "personal"), ("labels", labels)],
        Some((name, "text/plain", bytes)),
    )
}

#[tokio::test]
async fn an_upload_with_a_label_the_uploader_lacks_is_refused_and_one_they_hold_stays_visible() {
    let (w, f, (_, bea), _) = world().await;
    let (ct, body) = labelled_upload("confidential", "hr.txt", b"hr notes");
    let r = w.post_bytes("/v1/files", &bea, &ct, body).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(r.json()["code"], "label_not_held");
    // Nothing was stored: Bea's list is empty.
    let list = w.get("/v1/files", &bea).await.json();
    assert!(list["items"].as_array().unwrap().is_empty(), "{list}");

    // An admin is cleared for it: the upload is stored and stays on their own list, with the
    // name and the bytes, and they can erase it.
    let (ct, body) = labelled_upload("confidential", "hr.txt", b"hr notes");
    let r = w.post_bytes("/v1/files", &f.admin_token, &ct, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = id_of(&r);
    let list = w.get("/v1/files", &f.admin_token).await.json();
    assert_eq!(list["items"][0]["name"], "hr.txt");
    assert_eq!(list["items"][0]["labels"], json!(["confidential"]));
    let d = w
        .get(&format!("/v1/files/{id}/content"), &f.admin_token)
        .await;
    assert_eq!(d.body, b"hr notes");
    // Bea cannot see it, and it is a plain 404.
    assert_eq!(
        w.get(&format!("/v1/files/{id}"), &bea).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.delete(&format!("/v1/files/{id}"), &f.admin_token)
            .await
            .status,
        StatusCode::OK
    );
}

/// What every download of a file carries, whoever asked and however they proved who they are.
fn assert_safe_download(d: &Resp, bytes: &[u8]) {
    assert_eq!(d.status, StatusCode::OK, "{}", d.text());
    assert_eq!(d.body, bytes);
    let h = |name: &str| d.headers.get(name).map(|v| v.to_str().unwrap().to_owned());
    assert!(h("content-disposition").unwrap().starts_with("attachment;"));
    assert_eq!(h("x-content-type-options").as_deref(), Some("nosniff"));
    assert!(h("content-security-policy").unwrap().contains("sandbox"));
    assert_eq!(h("cache-control").as_deref(), Some("private, no-store"));
    assert_eq!(
        h("cross-origin-resource-policy").as_deref(),
        Some("same-origin")
    );
}

#[tokio::test]
async fn download_with_a_bearer_token_is_checked_as_the_person_and_hides_what_they_may_not_read() {
    let (w, f, (_, bea), (_, cy)) = world().await;
    let html = b"<html><script>alert(1)</script></html>";
    let id = id_of(&upload(&w, &bea, "page.html", "text/html", html, "personal").await);
    let uri = format!("/v1/files/{id}/content");

    // The owner's token: the bytes, as an attachment that can never run in the app's origin.
    assert_safe_download(&w.get(&uri, &bea).await, html);
    // Someone who may not read the file gets what a missing file gets.
    let missing = w.get(&format!("/v1/files/{UNKNOWN}/content"), &cy).await;
    let denied = w.get(&uri, &cy).await;
    assert_eq!(denied.status, StatusCode::NOT_FOUND);
    assert_eq!(denied.body, missing.body);
    // An admin does not get a personal file either.
    assert_eq!(
        w.get(&uri, &f.admin_token).await.status,
        StatusCode::NOT_FOUND
    );
    // A token of another tenant (an admin there) and no token and a wrong token.
    let rival = w.tenant("rival").await;
    let theirs = w.get(&uri, &rival.admin_token).await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND);
    assert_eq!(theirs.body, missing.body);
    assert_eq!(
        w.send(Method::GET, &uri, None, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        w.get(&uri, "not-a-token").await.status,
        StatusCode::UNAUTHORIZED
    );

    // A file shared with the company under a label Cy is not cleared for: an admin, cleared,
    // reads it; a member does not, and it is the same 404.
    let (ct, body) = multipart(
        &[("placement", "company"), ("labels", "confidential")],
        Some(("board.txt", "text/plain", b"board minutes")),
    );
    let r = w.post_bytes("/v1/files", &f.admin_token, &ct, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let board = format!("/v1/files/{}/content", id_of(&r));
    assert_safe_download(&w.get(&board, &f.admin_token).await, b"board minutes");
    let denied = w.get(&board, &cy).await;
    assert_eq!(denied.status, StatusCode::NOT_FOUND);
    assert_eq!(denied.body, missing.body);
}

#[tokio::test]
async fn a_download_link_lets_a_browser_fetch_once_without_the_token_in_the_url() {
    let (w, f, (_, bea), (_, cy)) = world().await;
    let id = id_of(&upload(&w, &bea, "terms.md", "text/markdown", TERMS, "personal").await);
    let link = |token: &str| {
        let (w, id, token) = (&w, id.clone(), token.to_owned());
        async move {
            w.send(
                Method::POST,
                &format!("/v1/files/{id}/download-link"),
                Some(&token),
                Some(json!({})),
            )
            .await
        }
    };
    let get_plain = |uri: String| {
        let w = &w;
        async move { w.send(Method::GET, &uri, None, None).await }
    };

    // Asking needs a token, and a file the asker may read.
    let r = w
        .send(
            Method::POST,
            &format!("/v1/files/{id}/download-link"),
            None,
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        link(&cy).await.status,
        StatusCode::NOT_FOUND,
        "not Cy's file"
    );
    assert_eq!(
        link(&f.admin_token).await.status,
        StatusCode::NOT_FOUND,
        "a personal file is not the admin's either"
    );
    let rival = w.tenant("rival").await;
    assert_eq!(link(&rival.admin_token).await.status, StatusCode::NOT_FOUND);

    // Bea's link: the URL holds a ticket, not her token, and it works once, with no
    // Authorization header, and gives the same safe response as a bearer request.
    let r = link(&bea).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let url = r.json()["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with(&format!("/v1/files/{id}/content?ticket=")));
    assert!(!url.contains(&bea), "the token is not in the URL");
    assert_safe_download(&get_plain(url.clone()).await, TERMS);
    assert_eq!(
        get_plain(url.clone()).await.status,
        StatusCode::UNAUTHORIZED
    );

    // A bearer token and a ticket together: the token decides (a wrong one is a 401 and does
    // not fall back to the ticket), and a good one does not spend the ticket.
    let url = link(&bea).await.json()["url"].as_str().unwrap().to_owned();
    let bad = w
        .raw(Method::GET, &url, Some("not-a-token"), None, &[])
        .await;
    assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(w.get(&url, &cy).await.status, StatusCode::NOT_FOUND);
    assert_safe_download(&get_plain(url).await, TERMS);

    // A ticket is for its own file; a made-up one is nothing.
    let other = id_of(
        &upload(
            &w,
            &bea,
            "other.md",
            "text/markdown",
            b"other file",
            "personal",
        )
        .await,
    );
    let url = link(&bea).await;
    assert_eq!(url.status, StatusCode::OK);
    let wrong_file = url.json()["url"].as_str().unwrap().replace(&id, &other);
    assert_eq!(get_plain(wrong_file).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        get_plain(format!("/v1/files/{id}/content?ticket=guess"))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );

    // The file is read again as Bea when the ticket is used: if she may no longer read it, the
    // ticket gets what a missing file gets. (Erased here; a relabel by someone cleared is the
    // same path.)
    let url = link(&bea).await.json()["url"].as_str().unwrap().to_owned();
    assert_eq!(
        w.delete(&format!("/v1/files/{id}"), &bea).await.status,
        StatusCode::OK
    );
    assert_eq!(get_plain(url).await.status, StatusCode::NOT_FOUND);
}
