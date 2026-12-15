#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Video in the vault over HTTP (spec 0214): byte ranges for every file, uploads in parts that
//! resume after a dropped request, and the workspace's video cap.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::*;
use futures::stream;
use http_body_util::BodyExt;
use ko_kernel::PersonId;
use serde_json::{Value, json};
use tower::ServiceExt;

const BOUNDARY: &str = "----ko-video-boundary";
const PART: usize = 16 * 1024 * 1024;
const CHUNK: usize = 4 * 1024 * 1024;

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

async fn upload_small(w: &World, token: &str, name: &str, bytes: &[u8]) -> Resp {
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

/// Bytes that read as an MP4 (an `ftyp` box) followed by noise: stored as a video, though
/// `ffmpeg` cannot read it (the job marks it failed; nothing here waits for that).
fn fake_mp4(len: usize, seed: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2");
    let mut x = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

async fn get_range(w: &World, uri: &str, token: &str, range: Option<&str>) -> Resp {
    let extra: Vec<(&str, &str)> = range.map(|r| ("range", r)).into_iter().collect();
    let response = w.raw(Method::GET, uri, Some(token), None, &extra).await;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Resp {
        status,
        headers,
        body: body.to_vec(),
    }
}

async fn put_part(w: &World, token: &str, upload: &str, n: u32, body: Body) -> Resp {
    let req = Request::builder()
        .method(Method::PUT)
        .uri(format!("/v1/files/uploads/{upload}/parts/{n}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(body)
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

/// Uploads `bytes` in parts and returns the item.
async fn upload_in_parts(w: &World, token: &str, name: &str, bytes: &[u8]) -> Value {
    let r = w
        .post(
            "/v1/files/uploads",
            token,
            json!({ "name": name, "size": bytes.len(), "placement": "personal" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_owned();
    for (n, part) in bytes.chunks(PART).enumerate() {
        let r = put_part(w, token, &id, n as u32, Body::from(part.to_vec())).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    let r = w
        .post(
            &format!("/v1/files/uploads/{id}/complete"),
            token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()
}

#[tokio::test]
async fn content_serves_ranges() {
    let (w, _f, (_, bea), (_, cy)) = world().await;

    // A small file, read whole in memory.
    let text = b"0123456789abcdefghij";
    let r = upload_small(&w, &bea, "digits.txt", text).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let uri = format!("/v1/files/{id}/content");

    let whole = get_range(&w, &uri, &bea, None).await;
    assert_eq!(whole.status, StatusCode::OK);
    assert_eq!(whole.headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(whole.headers[header::CONTENT_LENGTH], "20");
    assert_eq!(whole.body, text);

    let part = get_range(&w, &uri, &bea, Some("bytes=2-5")).await;
    assert_eq!(part.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.headers[header::CONTENT_RANGE], "bytes 2-5/20");
    assert_eq!(part.headers[header::CONTENT_LENGTH], "4");
    assert_eq!(part.body, b"2345");
    // The download stays a safe attachment when it is a range.
    assert_eq!(part.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(
        part.headers[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("attachment")
    );

    let tail = get_range(&w, &uri, &bea, Some("bytes=-3")).await;
    assert_eq!(tail.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(tail.headers[header::CONTENT_RANGE], "bytes 17-19/20");
    assert_eq!(tail.body, b"hij");

    let open = get_range(&w, &uri, &bea, Some("bytes=15-")).await;
    assert_eq!(open.body, b"fghij");

    let past = get_range(&w, &uri, &bea, Some("bytes=20-")).await;
    assert_eq!(past.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(past.headers[header::CONTENT_RANGE], "bytes */20");
    assert!(past.body.is_empty());

    // Several ranges, or one that does not parse: the whole file.
    let many = get_range(&w, &uri, &bea, Some("bytes=0-1,4-5")).await;
    assert_eq!(
        (many.status, many.body.as_slice()),
        (StatusCode::OK, &text[..])
    );
    let bad = get_range(&w, &uri, &bea, Some("bytes=9-2")).await;
    assert_eq!(bad.status, StatusCode::OK);

    // A range of a file the caller cannot read is the same 404 as ever.
    let hidden = get_range(&w, &uri, &cy, Some("bytes=0-1")).await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);

    // A video kept in chunks: ranges across a chunk boundary, the end, and the whole.
    let bytes = fake_mp4(2 * CHUNK + 12_345, 7);
    let item = upload_in_parts(&w, &bea, "talk.mp4", &bytes).await;
    assert_eq!(item["mime"], "video/mp4");
    let vid = item["id"].as_str().unwrap().to_owned();
    let uri = format!("/v1/files/{vid}/content");
    let len = bytes.len();
    let across = get_range(
        &w,
        &uri,
        &bea,
        Some(&format!("bytes={}-{}", CHUNK - 10, CHUNK + 9)),
    )
    .await;
    assert_eq!(across.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        across.headers[header::CONTENT_RANGE],
        format!("bytes {}-{}/{len}", CHUNK - 10, CHUNK + 9).as_str()
    );
    assert_eq!(across.headers[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(across.body, bytes[CHUNK - 10..CHUNK + 10]);
    let end = get_range(&w, &uri, &bea, Some("bytes=-100")).await;
    assert_eq!(end.body, bytes[len - 100..]);
    let whole = get_range(&w, &uri, &bea, None).await;
    assert_eq!(whole.status, StatusCode::OK);
    assert_eq!(
        whole.headers[header::CONTENT_LENGTH],
        len.to_string().as_str()
    );
    assert!(
        whole.body == bytes,
        "the whole video comes back as it went in"
    );

    let r = w.delete(&format!("/v1/files/{vid}"), &bea).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        get_range(&w, &uri, &bea, Some("bytes=0-1")).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn chunked_upload_resumes_after_a_dropped_part() {
    let (w, _f, (_, bea), (_, cy)) = world().await;
    let bytes = fake_mp4(2 * PART + 1_000, 11);
    let r = w
        .post(
            "/v1/files/uploads",
            &bea,
            json!({ "name": "all-hands.mp4", "size": bytes.len(), "placement": "personal" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let state = r.json();
    assert_eq!(state["parts"], 3);
    assert_eq!(state["part_bytes"], PART as u64);
    assert_eq!(state["missing"], json!([0, 1, 2]));
    let id = state["id"].as_str().unwrap().to_owned();
    let parts: Vec<&[u8]> = bytes.chunks(PART).collect();

    assert_eq!(
        put_part(&w, &bea, &id, 0, Body::from(parts[0].to_vec()))
            .await
            .status,
        StatusCode::OK
    );
    // The connection drops halfway through part 1: nothing of it is kept.
    let half = parts[1][..PART / 2].to_vec();
    let dropped = Body::from_stream(stream::iter(vec![
        Ok::<_, std::io::Error>(half),
        Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "reset",
        )),
    ]));
    let r = put_part(&w, &bea, &id, 1, dropped).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let r = put_part(&w, &bea, &id, 2, Body::from(parts[2].to_vec())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["missing"], json!([1]));

    // Finishing now says what is missing.
    let r = w
        .post(&format!("/v1/files/uploads/{id}/complete"), &bea, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    assert_eq!(r.json()["code"], "upload_incomplete");
    assert_eq!(r.json()["details"]["missing"], json!([1]));

    // Wrong sizes and parts that do not exist are refused; another person sees no upload.
    let r = put_part(&w, &bea, &id, 1, Body::from(vec![0u8; 10])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.json()["code"], "wrong_part_size");
    let r = put_part(&w, &bea, &id, 3, Body::from(vec![0u8; 10])).await;
    assert_eq!(r.json()["code"], "no_such_part");
    assert_eq!(
        w.get(&format!("/v1/files/uploads/{id}"), &cy).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        put_part(&w, &cy, &id, 1, Body::from(parts[1].to_vec()))
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    // The client asks where it stands and sends what is missing.
    let r = w.get(&format!("/v1/files/uploads/{id}"), &bea).await;
    assert_eq!(r.json()["received"], json!([0, 2]));
    assert_eq!(r.json()["missing"], json!([1]));
    let r = put_part(&w, &bea, &id, 1, Body::from(parts[1].to_vec())).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["missing"], json!([]));

    let r = w
        .post(&format!("/v1/files/uploads/{id}/complete"), &bea, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let item = r.json();
    assert_eq!(item["mime"], "video/mp4");
    assert_eq!(item["size"], bytes.len() as u64);
    assert_eq!(item["name"], "all-hands.mp4");
    let vid = item["id"].as_str().unwrap().to_owned();

    // The parts became the file, byte for byte.
    let uri = format!("/v1/files/{vid}/content");
    let mid = get_range(
        &w,
        &uri,
        &bea,
        Some(&format!("bytes={}-{}", PART - 5, PART + 4)),
    )
    .await;
    assert_eq!(mid.body, bytes[PART - 5..PART + 5]);
    let whole = get_range(&w, &uri, &bea, None).await;
    assert!(whole.body == bytes);
    // The upload is gone once finished, and the same bytes again are the same file.
    assert_eq!(
        w.get(&format!("/v1/files/uploads/{id}"), &bea).await.status,
        StatusCode::NOT_FOUND
    );
    let r = w
        .post(
            "/v1/files/uploads",
            &bea,
            json!({ "name": "again.mp4", "size": bytes.len() }),
        )
        .await;
    let again = r.json()["id"].as_str().unwrap().to_owned();
    for (n, p) in parts.iter().enumerate() {
        put_part(&w, &bea, &again, n as u32, Body::from(p.to_vec())).await;
    }
    let r = w
        .post(
            &format!("/v1/files/uploads/{again}/complete"),
            &bea,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["duplicate"], true);
    assert_eq!(r.json()["id"].as_str().unwrap(), vid);

    // Given up: an abandoned upload's parts go.
    let r = w
        .post(
            "/v1/files/uploads",
            &bea,
            json!({ "name": "never.mp4", "size": 1_000 }),
        )
        .await;
    let gone = r.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(
        w.delete(&format!("/v1/files/uploads/{gone}"), &bea)
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.get(&format!("/v1/files/uploads/{gone}"), &bea)
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    let r = w.delete(&format!("/v1/files/{vid}"), &bea).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

#[tokio::test]
async fn the_video_cap_is_a_workspace_setting() {
    let (w, f, (_, bea), _) = world().await;
    let r = w.get("/v1/files/media-settings", &bea).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let s = r.json();
    assert_eq!(s["max_video_bytes"], 500u64 * 1024 * 1024);
    assert_eq!(s["describe_frames"], false);
    assert_eq!(s["part_bytes"], PART as u64);

    // Only an admin changes it.
    let r = w
        .put(
            "/v1/files/media-settings",
            &bea,
            json!({ "max_video_mb": 20 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    let r = w
        .put(
            "/v1/files/media-settings",
            &f.admin_token,
            json!({ "max_video_mb": 20 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["max_video_bytes"], 20u64 * 1024 * 1024);
    assert_eq!(r.json()["describe_frames"], false, "left as it was");

    // A video over the cap is refused before a part is sent.
    let r = w
        .post(
            "/v1/files/uploads",
            &bea,
            json!({ "name": "long.mp4", "size": 21u64 * 1024 * 1024 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.text());
    assert_eq!(r.json()["code"], "file_too_large");

    // Back to the server's default.
    let r = w
        .put(
            "/v1/files/media-settings",
            &f.admin_token,
            json!({ "max_video_mb": null }),
        )
        .await;
    assert_eq!(r.json()["max_video_bytes"], 500u64 * 1024 * 1024);
}
