#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0183: the filters, the sort orders, `total` and the paging of `GET /v1/files`.
//!
//! Every test is offline and deterministic: the in-memory runtime, the inline worker (or none, to
//! keep files "still being read"), no sleeping. Times are never guessed: a `since` is taken from
//! the `uploaded_at` the server itself reported.

mod common;

use std::collections::BTreeSet;

use axum::http::StatusCode;
use common::*;
use ko_kernel::PersonId;
use serde_json::Value;
use tokio::sync::mpsc;

const BOUNDARY: &str = "----ko-test-boundary";

fn multipart(placement: &str, filename: &str, mime: &str, bytes: &[u8]) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\n{placement}\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n");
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
) -> String {
    let (ct, body) = multipart(placement, name, mime, bytes);
    let r = w.post_bytes("/v1/files", token, &ct, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_owned()
}

/// The bytes of a file of the given kind, made different by `n` so nothing is a duplicate.
fn pdf(n: usize) -> Vec<u8> {
    format!("%PDF-1.4\n% number {n}\n%%EOF\n").into_bytes()
}
fn png(n: usize) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.extend(format!("image {n}").bytes());
    b
}
fn wav(n: usize) -> Vec<u8> {
    let mut b = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    b.extend(format!("sound {n}").bytes());
    b
}
fn blob(n: usize) -> Vec<u8> {
    vec![0xC0, 0xC1, 0, 1, 2, n as u8]
}
fn text(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

async fn world(opts: WorldOptions) -> (World, (PersonId, String), (PersonId, String)) {
    let w = World::with_options(WorldOptions {
        vault: true,
        ..opts
    });
    let f = w.tenant("acme").await;
    let bea = w.member(&f, "Bea", None, &["member"]).await;
    let cy = w.member(&f, "Cy", None, &["member"]).await;
    (w, bea, cy)
}

/// Bea's files: one of each type, plus Cy's company file and Cy's private ones.
async fn seeded() -> (World, String, String) {
    let (w, (_, bea), (_, cy)) = world(WorldOptions::default()).await;
    upload(
        &w,
        &bea,
        "report.pdf",
        "application/pdf",
        &pdf(1),
        "personal",
    )
    .await;
    upload(
        &w,
        &bea,
        "notes.md",
        "text/markdown",
        &text("# notes one\n"),
        "personal",
    )
    .await;
    upload(
        &w,
        &bea,
        "memo.txt",
        "text/plain",
        &text("a memo about rent\n"),
        "personal",
    )
    .await;
    upload(
        &w,
        &bea,
        "budget.csv",
        "text/csv",
        &text("item,cost\nrent,10\n"),
        "personal",
    )
    .await;
    upload(&w, &bea, "photo.png", "image/png", &png(1), "personal").await;
    upload(&w, &bea, "voice.wav", "audio/wav", &wav(1), "personal").await;
    upload(
        &w,
        &bea,
        "blob.bin",
        "application/octet-stream",
        &blob(1),
        "personal",
    )
    .await;
    upload(
        &w,
        &cy,
        "policy.txt",
        "text/plain",
        &text("company policy\n"),
        "company",
    )
    .await;
    upload(
        &w,
        &cy,
        "secret-plan.pdf",
        "application/pdf",
        &pdf(2),
        "personal",
    )
    .await;
    upload(
        &w,
        &cy,
        "secret-notes.txt",
        "text/plain",
        &text("only cy\n"),
        "personal",
    )
    .await;
    (w, bea, cy)
}

async fn list(w: &World, token: &str, query: &str) -> Value {
    let r = w.get(&format!("/v1/files?{query}"), token).await;
    assert_eq!(r.status, StatusCode::OK, "{query}: {}", r.text());
    r.json()
}

fn names(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_owned())
        .collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

async fn is_400(w: &World, token: &str, query: &str) -> String {
    let r = w.get(&format!("/v1/files?{query}"), token).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{query}: {}", r.text());
    r.json()["error"].as_str().unwrap_or_default().to_owned()
}

// ------------------------------------------------------------------------------------------

#[tokio::test]
async fn each_type_group_alone_and_several_together() {
    let (w, bea, _) = seeded().await;
    let one = |q: &'static str| {
        let (w, bea) = (&w, &bea);
        async move { list(w, bea, q).await }
    };
    assert_eq!(names(&one("type=pdf").await), strs(&["report.pdf"]));
    assert_eq!(
        sorted(names(&one("type=documents").await)),
        strs(&["memo.txt", "notes.md", "policy.txt"])
    );
    assert_eq!(
        names(&one("type=spreadsheets").await),
        strs(&["budget.csv"])
    );
    assert_eq!(names(&one("type=images").await), strs(&["photo.png"]));
    assert_eq!(names(&one("type=audio").await), strs(&["voice.wav"]));
    assert_eq!(names(&one("type=other").await), strs(&["blob.bin"]));

    // Several at once: a file matching any of them.
    let two = one("type=pdf,images").await;
    assert_eq!(sorted(names(&two)), strs(&["photo.png", "report.pdf"]));
    assert_eq!(two["total"], 2);
    let three = one("type=spreadsheets,audio,other").await;
    assert_eq!(
        sorted(names(&three)),
        strs(&["blob.bin", "budget.csv", "voice.wav"])
    );

    // The older single media-type prefix still works, alone and beside a group.
    assert_eq!(names(&one("type=audio/").await), strs(&["voice.wav"]));
    assert_eq!(
        names(&one("type=application/pdf").await),
        strs(&["report.pdf"])
    );
    assert_eq!(
        sorted(names(&one("type=image/,spreadsheets").await)),
        strs(&["budget.csv", "photo.png"])
    );

    // No `type` and an empty one are no filter.
    assert_eq!(one("").await["total"], 8);
    assert_eq!(one("type=").await["total"], 8);
}

#[tokio::test]
async fn a_file_with_no_known_type_is_grouped_by_its_extension() {
    let (w, (_, bea), _) = world(WorldOptions::default()).await;
    // Old binary office files are stored as `application/octet-stream`; the name says what they are.
    upload(
        &w,
        &bea,
        "old.doc",
        "application/msword",
        &blob(1),
        "personal",
    )
    .await;
    upload(
        &w,
        &bea,
        "old.xls",
        "application/vnd.ms-excel",
        &blob(2),
        "personal",
    )
    .await;
    upload(
        &w,
        &bea,
        "mystery.dat",
        "application/octet-stream",
        &blob(3),
        "personal",
    )
    .await;
    assert_eq!(
        names(&list(&w, &bea, "type=documents").await),
        strs(&["old.doc"])
    );
    assert_eq!(
        names(&list(&w, &bea, "type=spreadsheets").await),
        strs(&["old.xls"])
    );
    assert_eq!(
        names(&list(&w, &bea, "type=other").await),
        strs(&["mystery.dat"])
    );
}

#[tokio::test]
async fn where_and_search_still_work_and_combine_with_the_new_filters() {
    let (w, bea, cy) = seeded().await;
    assert_eq!(list(&w, &bea, "owner=mine").await["total"], 7);
    assert_eq!(
        names(&list(&w, &bea, "owner=others").await),
        strs(&["policy.txt"])
    );
    assert_eq!(
        names(&list(&w, &bea, "placement=company").await),
        strs(&["policy.txt"])
    );
    assert_eq!(list(&w, &bea, "placement=personal").await["total"], 7);
    assert_eq!(names(&list(&w, &bea, "q=MEMO").await), strs(&["memo.txt"]));
    // Combined: Bea's own documents, by name.
    let page = list(&w, &bea, "owner=mine&type=documents&sort=name").await;
    assert_eq!(names(&page), strs(&["memo.txt", "notes.md"]));
    assert_eq!(page["total"], 2);
    // Search, type and where together narrow to one.
    let one = list(
        &w,
        &bea,
        "q=o&owner=mine&type=documents,pdf&status=ready&sort=oldest",
    )
    .await;
    assert_eq!(names(&one), strs(&["notes.md", "memo.txt"]));
    assert_eq!(page_total(&one), 2);
    // Cy sees his own three, and not Bea's.
    assert_eq!(list(&w, &cy, "owner=mine").await["total"], 3);
    assert_eq!(list(&w, &cy, "owner=others").await["total"], 0);
}

fn page_total(p: &Value) -> usize {
    p["total"].as_u64().unwrap() as usize
}

#[tokio::test]
async fn since_and_until_bound_the_upload_time_and_take_a_zone() {
    let (w, (_, bea), _) = world(WorldOptions::default()).await;
    for n in 0..5 {
        upload(
            &w,
            &bea,
            &format!("f{n}.txt"),
            "text/plain",
            &text(&format!("file {n}\n")),
            "personal",
        )
        .await;
    }
    let all = list(&w, &bea, "").await;
    let items = all["items"].as_array().unwrap();
    assert_eq!(items.len(), 5);
    // Newest first: f4 .. f0. Take the middle one's own time as the boundary.
    let mid = items[2]["uploaded_at"].as_str().unwrap().to_owned();
    assert_eq!(items[2]["name"], "f2.txt");

    // since is inclusive, until is exclusive.
    let since = list(&w, &bea, &format!("since={mid}")).await;
    assert_eq!(names(&since), strs(&["f4.txt", "f3.txt", "f2.txt"]));
    assert_eq!(since["total"], 3);
    let until = list(&w, &bea, &format!("until={mid}")).await;
    assert_eq!(names(&until), strs(&["f1.txt", "f0.txt"]));
    assert_eq!(until["total"], 2);
    let both = list(&w, &bea, &format!("since={mid}&until={mid}")).await;
    assert_eq!(page_total(&both), 0);

    // Far past and far future.
    assert_eq!(
        list(&w, &bea, "since=1970-01-01T00:00:00Z").await["total"],
        5
    );
    assert_eq!(
        list(&w, &bea, "since=2999-01-01T00:00:00Z").await["total"],
        0
    );
    assert_eq!(
        list(&w, &bea, "until=1970-01-01T00:00:00Z").await["total"],
        0
    );
    assert_eq!(
        list(&w, &bea, "until=2999-01-01T00:00:00Z").await["total"],
        5
    );
    // An offset instead of Z is the same instant ("+" is percent-encoded in a query).
    assert_eq!(
        list(&w, &bea, "since=1970-01-01T01:00:00%2B01:00").await["total"],
        5
    );
    assert_eq!(
        list(&w, &bea, "until=1970-01-01T01:00:00%2B01:00").await["total"],
        0
    );
}

#[tokio::test]
async fn status_follows_the_reading_state_the_chip_shows() {
    let (w, (_, bea), _) = world(WorldOptions {
        manual_worker: true,
        ..WorldOptions::default()
    })
    .await;
    // Nobody runs the queue: both files are still being read.
    upload(
        &w,
        &bea,
        "a.txt",
        "text/plain",
        &text("alpha\n"),
        "personal",
    )
    .await;
    upload(&w, &bea, "b.txt", "text/plain", &text("beta\n"), "personal").await;
    assert_eq!(list(&w, &bea, "status=reading").await["total"], 2);
    assert_eq!(list(&w, &bea, "status=ready").await["total"], 0);
    assert_eq!(list(&w, &bea, "status=failed").await["total"], 0);

    // One drain of the queue reads them.
    let (ticks, rx) = mpsc::channel(1);
    let drain = tokio::spawn(ko_api::drain_on(w.rt.clone(), rx));
    ticks.send(()).await.unwrap();
    drop(ticks);
    drain.await.unwrap();
    assert_eq!(list(&w, &bea, "status=ready").await["total"], 2);
    assert_eq!(list(&w, &bea, "status=reading").await["total"], 0);

    // A file added after that is waiting again, beside the two that are ready.
    upload(
        &w,
        &bea,
        "c.txt",
        "text/plain",
        &text("gamma\n"),
        "personal",
    )
    .await;
    assert_eq!(
        names(&list(&w, &bea, "status=reading").await),
        strs(&["c.txt"])
    );
    assert_eq!(
        sorted(names(&list(&w, &bea, "status=ready").await)),
        strs(&["a.txt", "b.txt"])
    );
    assert_eq!(list(&w, &bea, "").await["total"], 3);
}

#[tokio::test]
async fn a_file_with_no_text_is_neither_ready_nor_reading_nor_failed() {
    let (w, (_, bea), _) = world(WorldOptions::default()).await;
    upload(&w, &bea, "photo.png", "image/png", &png(1), "personal").await;
    upload(
        &w,
        &bea,
        "a.txt",
        "text/plain",
        &text("alpha\n"),
        "personal",
    )
    .await;
    let all = list(&w, &bea, "").await;
    let photo = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == "photo.png")
        .unwrap();
    assert_eq!(photo["extraction"]["state"], "none");
    assert_eq!(
        names(&list(&w, &bea, "status=ready").await),
        strs(&["a.txt"])
    );
    assert_eq!(list(&w, &bea, "status=failed").await["total"], 0);
    assert_eq!(list(&w, &bea, "status=reading").await["total"], 0);
    assert_eq!(list(&w, &bea, "").await["total"], 2);
}

// ---- sort orders and paging --------------------------------------------------------------

/// A set with equal names (also differing only in case) and equal sizes.
async fn tied() -> (World, String) {
    let (w, (_, bea), _) = world(WorldOptions::default()).await;
    let rows: &[(&str, &str)] = &[
        ("same.txt", "one one one\n"),
        ("same.txt", "two two two\n"),
        ("Same.txt", "six six six\n"),
        ("SAME.txt", "ten ten ten\n"),
        ("apple.txt", "a\n"),
        (
            "Banana.txt",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n",
        ),
        ("cherry.txt", "ccccccc\n"),
        ("delta.txt", "dd\n"),
        ("echo.txt", "eeeeeeeee\n"),
    ];
    for (name, body) in rows {
        upload(&w, &bea, name, "text/plain", &text(body), "personal").await;
    }
    (w, bea)
}

/// The whole list in one page, then walked in pages of `limit`.
async fn walk(w: &World, token: &str, query: &str, limit: usize) -> (Vec<Value>, Vec<usize>) {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    let mut totals = Vec::new();
    for _ in 0..100 {
        let mut q = format!("{query}&limit={limit}");
        if let Some(c) = &cursor {
            q.push_str(&format!("&cursor={c}"));
        }
        let page = list(w, token, &q).await;
        totals.push(page_total(&page));
        out.extend(page["items"].as_array().unwrap().iter().cloned());
        match page["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_owned()),
            None => return (out, totals),
        }
    }
    panic!("paging did not end");
}

fn ids(v: &[Value]) -> Vec<String> {
    v.iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn every_sort_orders_correctly_and_pages_without_a_repeat_or_a_gap() {
    let (w, bea) = tied().await;
    for sort in ["newest", "oldest", "name", "size"] {
        let whole = list(&w, &bea, &format!("sort={sort}&limit=200")).await;
        let whole = whole["items"].as_array().unwrap().clone();
        assert_eq!(whole.len(), 9, "{sort}");
        // The order is what the sort says.
        let key = |i: &Value| -> (String, u64, String) {
            (
                i["name"].as_str().unwrap().to_lowercase(),
                i["size"].as_u64().unwrap(),
                i["uploaded_at"].as_str().unwrap().to_owned(),
            )
        };
        for pair in whole.windows(2) {
            let (a, b) = (key(&pair[0]), key(&pair[1]));
            match sort {
                "name" => assert!(a.0 <= b.0, "{sort}: {} then {}", a.0, b.0),
                "size" => assert!(a.1 >= b.1, "{sort}: {} then {}", a.1, b.1),
                "oldest" => assert!(a.2 <= b.2, "{sort}"),
                _ => assert!(a.2 >= b.2, "{sort}"),
            }
        }
        // Paging, in pages of every size that cuts through the ties, is the same list.
        for limit in [1, 2, 3, 4, 8] {
            let (paged, totals) = walk(&w, &bea, &format!("sort={sort}"), limit).await;
            assert_eq!(ids(&paged), ids(&whole), "{sort} in pages of {limit}");
            assert_eq!(
                ids(&paged).iter().collect::<BTreeSet<_>>().len(),
                9,
                "{sort}: a repeat"
            );
            assert!(totals.iter().all(|t| *t == 9), "{sort}: total {totals:?}");
        }
    }
    // Oldest is newest reversed, and the ties really were there.
    let newest = list(&w, &bea, "sort=newest&limit=200").await;
    let oldest = list(&w, &bea, "sort=oldest&limit=200").await;
    let mut rev = ids(newest["items"].as_array().unwrap());
    rev.reverse();
    assert_eq!(rev, ids(oldest["items"].as_array().unwrap()));
    let by_name = list(&w, &bea, "sort=name&limit=200").await;
    let n = names(&by_name);
    assert_eq!(&n[0..2], &strs(&["apple.txt", "Banana.txt"])[..]);
    assert_eq!(
        n[5..9].iter().map(|s| s.to_lowercase()).collect::<Vec<_>>(),
        vec!["same.txt"; 4]
    );
    let by_size = list(&w, &bea, "sort=size&limit=200").await;
    assert_eq!(by_size["items"][0]["name"], "Banana.txt");
    let sizes: Vec<u64> = by_size["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["size"].as_u64().unwrap())
        .collect();
    assert!(
        sizes.windows(2).any(|p| p[0] == p[1]),
        "the set should hold equal sizes: {sizes:?}"
    );
}

#[tokio::test]
async fn paging_keeps_the_filters_and_total_counts_the_matches_not_the_page() {
    let (w, bea) = tied().await;
    // Only the four "same" files, by name, in pages of three.
    let first = list(&w, &bea, "q=same&sort=name&limit=3").await;
    assert_eq!(first["total"], 4);
    assert_eq!(first["items"].as_array().unwrap().len(), 3);
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = list(
        &w,
        &bea,
        &format!("q=same&sort=name&limit=3&cursor={cursor}"),
    )
    .await;
    assert_eq!(second["total"], 4);
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert!(second["next_cursor"].is_null());
    // With nothing matching: total 0, no items, no cursor.
    let none = list(&w, &bea, "q=nothing-like-this").await;
    assert_eq!(none["total"], 0);
    assert!(none["items"].as_array().unwrap().is_empty());
    assert!(none["next_cursor"].is_null());
}

#[tokio::test]
async fn an_old_format_cursor_keeps_working_with_the_default_sort() {
    let (w, bea) = tied().await;
    let first = list(&w, &bea, "limit=4").await;
    let cursor = first["next_cursor"].as_str().unwrap().to_owned();
    // The original form: `<microseconds>_<item id>`.
    let (at, id) = cursor.split_once('_').unwrap();
    assert!(at.parse::<i64>().is_ok() && !id.contains(':'), "{cursor}");
    let rest = list(&w, &bea, &format!("limit=50&cursor={cursor}")).await;
    let again = list(&w, &bea, &format!("limit=50&sort=newest&cursor={cursor}")).await;
    assert_eq!(rest["items"], again["items"]);
    let mut got = ids(first["items"].as_array().unwrap());
    got.extend(ids(rest["items"].as_array().unwrap()));
    let all = list(&w, &bea, "limit=200").await;
    assert_eq!(got, ids(all["items"].as_array().unwrap()));

    // A cursor belongs to its sort order: another order refuses it, plainly.
    let msg = is_400(&w, &bea, &format!("sort=name&cursor={cursor}")).await;
    assert!(msg.contains("sort"), "{msg}");
    let by_name = list(&w, &bea, "sort=name&limit=2").await;
    let name_cursor = by_name["next_cursor"].as_str().unwrap();
    is_400(&w, &bea, &format!("cursor={name_cursor}")).await;
    is_400(&w, &bea, &format!("sort=size&cursor={name_cursor}")).await;
}

#[tokio::test]
async fn bad_values_are_400_with_a_plain_message() {
    let (w, bea, _) = seeded().await;
    assert!(is_400(&w, &bea, "type=spreadsheet").await.contains("type"));
    assert!(is_400(&w, &bea, "type=pdf,bogus").await.contains("type"));
    assert!(is_400(&w, &bea, "since=yesterday").await.contains("since"));
    assert!(
        is_400(&w, &bea, "until=2026-13-45T00:00:00Z")
            .await
            .contains("until")
    );
    assert!(is_400(&w, &bea, "since=2026-12-01").await.contains("since"));
    assert!(is_400(&w, &bea, "status=done").await.contains("status"));
    assert!(is_400(&w, &bea, "sort=biggest").await.contains("sort"));
    assert!(is_400(&w, &bea, "owner=everyone").await.contains("owner"));
    assert!(
        is_400(&w, &bea, "cursor=not-a-cursor")
            .await
            .contains("cursor")
    );
    assert!(
        is_400(&w, &bea, "sort=name&cursor=name:zz_nothing")
            .await
            .contains("cursor")
    );
    // A value that is fine alongside a bad one does not hide it.
    is_400(&w, &bea, "type=pdf&status=nope").await;
}

#[tokio::test]
async fn what_another_person_kept_private_never_appears_and_is_never_counted() {
    let (w, bea, cy) = seeded().await;
    // Cy holds a private PDF and a private text; neither is Bea's to see, whatever the filter.
    let queries = [
        "",
        "type=pdf",
        "type=documents",
        "type=pdf,documents,other",
        "q=secret",
        "owner=others",
        "owner=others&type=pdf",
        "status=ready",
        "since=1970-01-01T00:00:00Z",
        "sort=name",
        "sort=size",
    ];
    for q in queries {
        let (all, totals) = walk(&w, &bea, q, 2).await;
        for item in &all {
            let n = item["name"].as_str().unwrap();
            assert!(!n.starts_with("secret"), "{q}: showed {n}");
        }
        assert!(
            totals.iter().all(|t| *t == all.len()),
            "{q}: total {totals:?} counted something Bea cannot see (shown {})",
            all.len()
        );
    }
    assert_eq!(list(&w, &bea, "q=secret").await["total"], 0);
    assert_eq!(
        names(&list(&w, &bea, "type=pdf").await),
        strs(&["report.pdf"])
    );

    // Cy can read his own, and so counts them.
    assert_eq!(list(&w, &cy, "q=secret").await["total"], 2);
    assert_eq!(
        names(&list(&w, &cy, "type=pdf").await),
        strs(&["secret-plan.pdf"])
    );

    // Once Cy shares one with the company, it shows and counts for Bea; not before.
    let plan = list(&w, &cy, "q=secret-plan").await["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let shared = w
        .post(
            &format!("/v1/files/{plan}/share"),
            &cy,
            serde_json::json!({ "placement": "company" }),
        )
        .await;
    assert!(shared.status.is_success(), "{}", shared.text());
    let now = list(&w, &bea, "type=pdf&sort=name").await;
    assert_eq!(names(&now), strs(&["report.pdf", "secret-plan.pdf"]));
    assert_eq!(now["total"], 2);
}

#[tokio::test]
async fn a_file_that_could_not_be_read_is_failed() {
    let (w, (_, bea), _) = world(WorldOptions::default()).await;
    // A PDF header with nothing a reader can use after it.
    upload(
        &w,
        &bea,
        "damaged.pdf",
        "application/pdf",
        b"%PDF-1.4\nnot a real document",
        "personal",
    )
    .await;
    upload(
        &w,
        &bea,
        "fine.txt",
        "text/plain",
        &text("fine\n"),
        "personal",
    )
    .await;
    let all = list(&w, &bea, "").await;
    let damaged = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == "damaged.pdf")
        .unwrap();
    assert_eq!(damaged["extraction"]["state"], "failed", "{damaged}");
    assert_eq!(
        names(&list(&w, &bea, "status=failed").await),
        strs(&["damaged.pdf"])
    );
    assert_eq!(
        names(&list(&w, &bea, "status=ready").await),
        strs(&["fine.txt"])
    );
}
