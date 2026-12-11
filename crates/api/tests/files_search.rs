#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0194: `GET /v1/files?q=&in=` matches the extracted text of files as well as their names,
//! says where it matched, never shows text of a file the caller cannot read, and never shows
//! erased text. The 0183 tests (`files_filters.rs`) keep covering the filters and paging.

mod common;

use axum::http::StatusCode;
use common::*;
use ko_kernel::PersonId;
use serde_json::Value;

const BOUNDARY: &str = "----ko-test-boundary";

async fn world() -> (World, (PersonId, String), (PersonId, String)) {
    let w = World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let bea = w.member(&f, "Bea", None, &["member"]).await;
    let cy = w.member(&f, "Cy", None, &["member"]).await;
    (w, bea, cy)
}

async fn upload(w: &World, token: &str, name: &str, text: &str, placement: &str) -> String {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\n{placement}\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/plain\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(text.as_bytes());
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    let ct = format!("multipart/form-data; boundary={BOUNDARY}");
    let r = w.post_bytes("/v1/files", token, &ct, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_owned()
}

async fn list(w: &World, token: &str, query: &str) -> Value {
    let r = w.get(&format!("/v1/files?{query}"), token).await;
    assert_eq!(r.status, StatusCode::OK, "{query}: {}", r.text());
    r.json()
}

fn names(page: &Value) -> Vec<String> {
    let mut v: Vec<String> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_owned())
        .collect();
    v.sort();
    v
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

const MINUTES: &str =
    "Minutes of March.\n\nThe zebrafish budget was approved for the sales team.\n";

#[tokio::test]
async fn a_search_matches_content_and_says_where() {
    let (w, (_, bea), _) = world().await;
    upload(&w, &bea, "minutes.txt", MINUTES, "company").await;
    upload(
        &w,
        &bea,
        "zebrafish-plan.txt",
        "Lunch menu for Friday.\n",
        "company",
    )
    .await;
    upload(&w, &bea, "lunch.txt", "Soup and bread.\n", "company").await;

    // Default: names and content.
    let page = list(&w, &bea, "q=zebrafish").await;
    assert_eq!(page["total"], 2);
    assert_eq!(names(&page), strs(&["minutes.txt", "zebrafish-plan.txt"]));
    for item in page["items"].as_array().unwrap() {
        match item["name"].as_str().unwrap() {
            "minutes.txt" => {
                assert_eq!(item["match"]["in"], "content");
                let snippet = item["match"]["snippet"].as_str().unwrap();
                assert!(
                    snippet.contains("zebrafish budget was approved"),
                    "{snippet}"
                );
                assert!(snippet.chars().count() <= 170);
            }
            _ => {
                assert_eq!(item["match"]["in"], "name");
                assert!(item["match"].get("snippet").is_none());
            }
        }
        // Every field of before is still there.
        for key in [
            "id",
            "name",
            "mime",
            "size",
            "uploader",
            "uploader_name",
            "mine",
            "placement",
            "placement_kind",
            "labels",
            "extraction",
            "uploaded_at",
        ] {
            assert!(item.get(key).is_some(), "{key} missing");
        }
    }
    // `in=` selects.
    assert_eq!(
        names(&list(&w, &bea, "q=zebrafish&in=name").await),
        strs(&["zebrafish-plan.txt"])
    );
    assert_eq!(
        names(&list(&w, &bea, "q=zebrafish&in=content").await),
        strs(&["minutes.txt"])
    );
    assert_eq!(
        names(&list(&w, &bea, "q=zebrafish&in=all").await),
        strs(&["minutes.txt", "zebrafish-plan.txt"])
    );
    // Every word, whole.
    assert_eq!(
        list(&w, &bea, "q=budget+approved&in=content").await["total"],
        1
    );
    assert_eq!(list(&w, &bea, "q=budget+soup&in=content").await["total"], 0);
    assert_eq!(list(&w, &bea, "q=zebra&in=content").await["total"], 0);
    // No `q`: no `match`.
    let plain = list(&w, &bea, "").await;
    assert!(
        plain["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i.get("match").is_none())
    );
    // Combines with filters and paging.
    let narrow = list(&w, &bea, "q=zebrafish&type=pdf").await;
    assert_eq!(narrow["total"], 0);
    let paged = list(&w, &bea, "q=zebrafish&limit=1&sort=name").await;
    assert_eq!(paged["total"], 2);
    assert_eq!(names(&paged), strs(&["minutes.txt"]));
    let cursor = paged["next_cursor"].as_str().unwrap();
    let next = list(
        &w,
        &bea,
        &format!("q=zebrafish&limit=1&sort=name&cursor={cursor}"),
    )
    .await;
    assert_eq!(names(&next), strs(&["zebrafish-plan.txt"]));
    assert!(next["next_cursor"].is_null());
    // A bad `in` is a plain 400.
    let r = w.get("/v1/files?q=x&in=everywhere", &bea).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn text_of_a_file_the_caller_cannot_read_is_never_found_or_shown() {
    let (w, (_, bea), (_, cy)) = world().await;
    upload(
        &w,
        &cy,
        "diary.txt",
        "The zebrafish secret is under the mat.\n",
        "personal",
    )
    .await;
    upload(
        &w,
        &bea,
        "open.txt",
        "The zebrafish is public.\n",
        "company",
    )
    .await;

    let mine = list(&w, &bea, "q=zebrafish").await;
    assert_eq!(names(&mine), strs(&["open.txt"]));
    assert_eq!(mine["total"], 1);
    let body = serde_json::to_string(&mine).unwrap();
    assert!(
        !body.contains("diary") && !body.contains("under the mat"),
        "{body}"
    );
    assert_eq!(list(&w, &bea, "q=mat&in=content").await["total"], 0);
    assert_eq!(list(&w, &bea, "q=secret&in=content").await["total"], 0);
    // Cy reads his own file, text and all.
    let own = list(&w, &cy, "q=secret&in=content").await;
    assert_eq!(names(&own), strs(&["diary.txt"]));
    assert!(
        own["items"][0]["match"]["snippet"]
            .as_str()
            .unwrap()
            .contains("under the mat")
    );
    // Once he shares it, Bea finds it; not before.
    let id = own["items"][0]["id"].as_str().unwrap().to_owned();
    let shared = w
        .post(
            &format!("/v1/files/{id}/share"),
            &cy,
            serde_json::json!({ "placement": "company" }),
        )
        .await;
    assert!(shared.status.is_success(), "{}", shared.text());
    assert_eq!(list(&w, &bea, "q=secret&in=content").await["total"], 1);
}

#[tokio::test]
async fn erased_text_is_never_found_or_shown() {
    let (w, (_, bea), (_, cy)) = world().await;
    let id = upload(
        &w,
        &bea,
        "gone.txt",
        "The zebrafish budget was approved.\n",
        "company",
    )
    .await;
    upload(
        &w,
        &bea,
        "kept.txt",
        "The harbour crane is red.\n",
        "company",
    )
    .await;
    for token in [&bea, &cy] {
        assert_eq!(list(&w, token, "q=zebrafish&in=content").await["total"], 1);
    }
    let r = w.delete(&format!("/v1/files/{id}"), &bea).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    for token in [&bea, &cy] {
        for q in [
            "q=zebrafish",
            "q=zebrafish&in=content",
            "q=budget&in=all",
            "q=gone",
        ] {
            let page = list(&w, token, q).await;
            assert_eq!(page["total"], 0, "{q}");
            assert_eq!(page["items"].as_array().unwrap().len(), 0, "{q}");
        }
        assert_eq!(list(&w, token, "q=harbour&in=content").await["total"], 1);
        assert_eq!(list(&w, token, "").await["total"], 1);
    }
}
