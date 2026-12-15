#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 0222: trying a build, asking for a change, handing it to an engineer, the bundle and
//! picture uploads from CI, notifications and their mail, and the story of a request.

mod common;
mod dev_kit;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::Duration;
use dev_kit::{Kit, Opts, SECRET, failed, good_bundle, opened, outcome, png, sign_upload, zip_of};
use ko_api::{DevLimits, DispatchAction, DispatchError, READY_FAILED};
use ko_auth::RecordingMailer;
use serde_json::{Value, json};

const ENG: &str = "acme:eng@example.com";
const OWNER: &str = "acme:owner@example.com";

fn roomy() -> DevLimits {
    DevLimits {
        max_running: 5,
        runs_per_person: 100,
        runs_per_month: 100,
        ..DevLimits::default()
    }
}

fn kinds(v: &Value) -> Vec<String> {
    v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_owned())
        .collect()
}

/// A request of `token`'s built and opened (try 1), without a preview.
async fn built(k: &Kit, token: &str) -> String {
    let (id, _) = k.file_approved(token).await;
    let r = k.result(&id, &opened(&id, 1, None)).await;
    assert_eq!(r.json()["status"], json!("opened"), "{}", r.text());
    id
}

async fn revise(k: &Kit, token: &str, id: &str, message: &str) -> common::Resp {
    k.post(
        &format!("/v1/dev/requests/{id}/revise"),
        token,
        json!({ "message": message }),
    )
    .await
}

#[tokio::test]
async fn ask_for_a_change_counts_a_build_and_dispatches_revise_on_the_same_branch() {
    let k = Kit::start(Opts::new(ENG).canary().limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let id = built(&k, &eng).await;
    // With a preview stored.
    let (canary, r) = k.upload_bundle(&id, good_bundle("one")).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let mut body = opened(&id, 1, Some(&canary));
    body["canary_id"] = json!(canary);
    assert_eq!(k.result(&id, &body).await.status, StatusCode::OK);

    for bad in [
        String::new(),
        "  ".to_owned(),
        "x".repeat(4001),
        "a\u{0}b".to_owned(),
    ] {
        let r = revise(&k, &eng, &id, &bad).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    }
    let r = revise(&k, &eng, &id, "Make it blue\nand bigger").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["status"], json!("dispatched"));
    assert_eq!(r.json()["dispatch"], json!("dispatched"));
    let v = &r.json()["request"];
    assert_eq!(v["iteration"], json!(2));
    assert_eq!(v["canary_id"], Value::Null);
    assert_eq!(
        v["branch"],
        json!(format!("dev/{id}")),
        "the branch is kept"
    );
    let d = k.rec.seen().pop().unwrap();
    assert_eq!(d.action, DispatchAction::Revise);
    assert_eq!(d.iteration, 2);
    assert_eq!(d.follow_up, "Make it blue\nand bigger");
    assert!(
        d.plan.starts_with("Summary: "),
        "the approved plan goes along"
    );
    assert_eq!(
        k.get("/v1/dev/requests", &eng).await.json()["budget"]["runs_used"],
        json!(2)
    );
    // Not while it is building.
    let r = revise(&k, &eng, &id, "More").await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], json!("wrong_state"));
    // The ledger has the id and the try, never the message.
    assert!(
        k.ledger_kinds(&f)
            .await
            .contains(&"dev_request.revised".to_owned())
    );
    assert!(!k.w.history_contains(&f, "Make it blue").await);
}

#[tokio::test]
async fn ask_for_a_change_without_a_branch_builds_again() {
    let k = Kit::start(Opts::new(ENG).limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (id, _) = k.file_approved(&eng).await;
    k.result(&id, &failed(&id, 1, "agent_failed")).await;
    let r = revise(&k, &eng, &id, "Try the vault page").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let d = k.rec.seen().pop().unwrap();
    assert_eq!((d.action, d.iteration), (DispatchAction::Build, 2));
    assert_eq!(d.follow_up, "Try the vault page");
    assert_eq!(
        r.json()["request"]["reason"],
        Value::Null,
        "the old reason is cleared"
    );
    // Over the monthly builds: refused, the text kept by the caller.
    let k = Kit::start(Opts::new(ENG).limits(DevLimits {
        runs_per_person: 1,
        ..roomy()
    }));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let id = built(&k, &eng).await;
    let r = revise(&k, &eng, &id, "Again").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.json()["code"], json!("run_budget_spent"));
    assert_eq!(k.status(&eng, &id).await, "opened");
}

#[tokio::test]
async fn a_result_for_the_previous_try_is_stale() {
    let k = Kit::start(Opts::new(ENG).limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let id = built(&k, &eng).await;
    revise(&k, &eng, &id, "Blue").await;
    let before = k.request(&eng, &id).await;
    let r = k.result(&id, &opened(&id, 1, None)).await;
    assert_eq!(r.json()["stale"], json!(true));
    assert_eq!(r.json()["changed"], json!(false));
    let path = format!("/v1/dev/requests/{id}/iterations/1/screenshots/after");
    let r = k.upload(&path, png(64)).await;
    assert_eq!(r.json(), json!({ "stored": false, "stale": true }));
    assert_eq!(k.request(&eng, &id).await, before);
    let r = k.result(&id, &opened(&id, 2, None)).await;
    assert_eq!(r.json()["status"], json!("opened"));
}

#[tokio::test]
async fn looks_good_dispatches_ready_and_the_callback_puts_it_in_review() {
    let k = Kit::start(Opts::new(ENG).limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let id = built(&k, &eng).await;
    let r = k
        .post(
            &format!("/v1/dev/requests/{id}/looks-good"),
            &eng,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["handoff"], json!("asked"));
    assert_eq!(r.json()["status"], json!("opened"));
    let d = k.rec.seen().pop().unwrap();
    assert_eq!((d.action, d.iteration), (DispatchAction::Ready, 1));
    assert_eq!(d.follow_up, "");
    assert_eq!(
        k.get("/v1/dev/requests", &eng).await.json()["budget"]["runs_used"],
        json!(1),
        "handing over is not a build"
    );
    // Asked once.
    let again = k
        .post(
            &format!("/v1/dev/requests/{id}/looks-good"),
            &eng,
            json!({}),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    // Nor can a change be asked for meanwhile.
    assert_eq!(
        revise(&k, &eng, &id, "x").await.status,
        StatusCode::CONFLICT
    );
    let r = k.result(&id, &outcome(&id, "ready_for_review", None)).await;
    assert_eq!(r.json()["status"], json!("in_review"), "{}", r.text());
    let v = k.request(&eng, &id).await;
    assert_eq!(v["handoff"], Value::Null);
    assert!(
        k.ledger_kinds(&f)
            .await
            .iter()
            .any(|k| k == "dev_request.looks_good")
    );
    assert!(
        k.ledger_kinds(&f)
            .await
            .iter()
            .any(|k| k == "dev_request.in_review")
    );
}

#[tokio::test]
async fn looks_good_without_a_dispatcher_is_409_not_configured() {
    let k = Kit::start(Opts::new(ENG).no_ci());
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (id, r) = k.file_approved(&eng).await;
    assert_eq!(r.json()["request"]["waiting"], json!("not_configured"));
    // A result reached it anyway (CI run by hand).
    assert_eq!(
        k.result(&id, &opened(&id, 1, None)).await.json()["status"],
        json!("opened")
    );
    let r = k
        .post(
            &format!("/v1/dev/requests/{id}/looks-good"),
            &eng,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], json!("not_configured"));
    assert_eq!(k.request(&eng, &id).await["handoff"], Value::Null);
}

#[tokio::test]
async fn ready_failed_gives_it_back_with_a_plain_reason() {
    let k = Kit::start(Opts::new(ENG).limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    // CI could not hand it over.
    let id = built(&k, &eng).await;
    k.post(
        &format!("/v1/dev/requests/{id}/looks-good"),
        &eng,
        json!({}),
    )
    .await;
    let r = k
        .result(&id, &outcome(&id, "ready_failed", Some("ready_failed")))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let v = k.request(&eng, &id).await;
    assert_eq!(
        (
            v["status"].clone(),
            v["handoff"].clone(),
            v["reason"].clone()
        ),
        (json!("opened"), Value::Null, json!(READY_FAILED))
    );
    let n = k.get("/v1/dev/notifications", &eng).await.json();
    assert_eq!(n["items"][0]["kind"], json!("needs_you"));
    // It can be asked again.
    let r = k
        .post(
            &format!("/v1/dev/requests/{id}/looks-good"),
            &eng,
            json!({}),
        )
        .await;
    assert_eq!(r.json()["handoff"], json!("asked"));

    // The dispatch itself failed: answered 200 with the request given back.
    let other = built(&k, &eng).await;
    k.rec.fail_with(Some(DispatchError::Unreachable));
    let r = k
        .post(
            &format!("/v1/dev/requests/{other}/looks-good"),
            &eng,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        (r.json()["handoff"].clone(), r.json()["reason"].clone()),
        (Value::Null, json!(READY_FAILED))
    );
}

#[tokio::test]
async fn merged_shows_shipped_and_removes_the_bundle() {
    let k = Kit::start(Opts::new(ENG).canary().limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (id, _) = k.file_approved(&eng).await;
    let (canary, r) = k.upload_bundle(&id, good_bundle("m")).await;
    assert_eq!(r.status, StatusCode::CREATED);
    k.upload(
        &format!("/v1/dev/requests/{id}/iterations/1/screenshots/after"),
        png(32),
    )
    .await;
    let r = k.result(&id, &opened(&id, 1, Some(&canary))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let dir = k.canaries.as_ref().unwrap();
    assert!(dir.path().join(&canary).join("index.html").is_file());
    // The person can try it.
    let r = k
        .post("/v1/dev/canary", &eng, json!({ "canary_id": canary }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let r = k.result(&id, &outcome(&id, "merged", None)).await;
    assert_eq!(r.json()["status"], json!("merged"));
    assert!(!dir.path().join(&canary).exists(), "the bundle is removed");
    assert_eq!(
        k.get(&format!("/v1/dev/requests/{id}/screenshots/after"), &eng)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let n = k.get("/v1/dev/notifications", &eng).await.json();
    assert_eq!(n["items"][0]["kind"], json!("shipped"));
    // Merged is final: a later result is a conflict, a replay is not.
    assert_eq!(
        k.result(&id, &outcome(&id, "merged", None)).await.json()["changed"],
        json!(false)
    );
    assert_eq!(
        k.result(&id, &outcome(&id, "closed", None)).await.status,
        StatusCode::CONFLICT
    );
    // And no more uploads.
    let (_, r) = k.upload_bundle(&id, good_bundle("late")).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_bundle_upload_is_signed_with_its_path_and_content_addressed() {
    let k = Kit::start(Opts::new(ENG).canary().limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (id, _) = k.file_approved(&eng).await;
    let zip = good_bundle("a");
    let canary = dev_kit::canary_id_of(&zip);
    let path = format!("/v1/dev/requests/{id}/canary/{canary}");

    // Signed for another path, or as JSON is signed: refused alike.
    let t = k.now().timestamp();
    let other = format!("/v1/dev/requests/{id}/canary/{}", "0".repeat(32));
    for sig in [
        sign_upload(SECRET, t, &other, &zip),
        dev_kit::sign(SECRET, t, &zip),
        sign_upload("x".repeat(40).as_str(), t, &path, &zip),
    ] {
        let r = k
            .call(
                Method::PUT,
                &path,
                None,
                Some(zip.clone()),
                &[
                    ("x-ko-signature", sig),
                    ("content-type", "application/zip".to_owned()),
                ],
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text());
    }
    // The id must be the bundle's own.
    let wrong = format!("/v1/dev/requests/{id}/canary/{}", "a".repeat(32));
    assert_eq!(
        k.upload(&wrong, zip.clone()).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let short = format!("/v1/dev/requests/{id}/canary/{}", &canary[..16]);
    assert_ne!(
        k.upload(&short, zip.clone()).await.status,
        StatusCode::CREATED
    );
    // Stored once; the same again writes nothing.
    let r = k.upload(&path, zip.clone()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(r.json(), json!({ "canary_id": canary }));
    let r = k.upload(&path, zip.clone()).await;
    assert_eq!(r.status, StatusCode::OK);
    let dir = k.canaries.as_ref().unwrap();
    assert_eq!(dir.names(), std::slice::from_ref(&canary));
    assert_eq!(
        std::fs::read_to_string(dir.path().join(&canary).join("assets/app.js")).unwrap(),
        "canary-js-a"
    );
    // An unknown request.
    let r = k
        .upload(
            &format!("/v1/dev/requests/cr_AAAAAAAAAAAAAAAAAAAAAA/canary/{canary}"),
            zip.clone(),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Without a canary directory the route does not exist.
    let plain = Kit::start(Opts::new(ENG));
    let r = plain.upload(&path, zip).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

/// The zip with `entry`'s declared size made smaller than it is (a lying archive).
fn lying_sizes(mut zip: Vec<u8>, declared: u32) -> Vec<u8> {
    let find = |zip: &[u8], sig: &[u8]| zip.windows(4).position(|w| w == sig).unwrap();
    let local = find(&zip, b"PK\x03\x04");
    zip[local + 22..local + 26].copy_from_slice(&declared.to_le_bytes());
    let central = find(&zip, b"PK\x01\x02");
    zip[central + 24..central + 28].copy_from_slice(&declared.to_le_bytes());
    zip
}

#[tokio::test]
async fn a_hostile_zip_is_refused_and_leaves_nothing() {
    let k = Kit::start(Opts::new(ENG).canary().limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (id, _) = k.file_approved(&eng).await;
    let index: (&str, &[u8]) = ("index.html", b"<title>x</title>");

    let mut hostile: Vec<(&str, Vec<u8>)> = vec![
        ("traversal", zip_of(&[index, ("../escape.txt", b"x")])),
        ("absolute", zip_of(&[index, ("/etc/escape.txt", b"x")])),
        ("backslash", zip_of(&[index, ("a\\b.txt", b"x")])),
        ("too deep", zip_of(&[index, ("a/b/c/d/e/f/g.txt", b"x")])),
        ("odd name", zip_of(&[index, ("a b.txt", b"x")])),
        ("no index", zip_of(&[("assets/app.js", b"x")])),
        ("index not at the top", zip_of(&[("site/index.html", b"x")])),
        ("not a zip", b"PK this is not a zip".to_vec()),
    ];
    // A symbolic link.
    {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        w.start_file("index.html", opts).unwrap();
        w.write_all(b"x").unwrap();
        w.add_symlink("leak", "/etc/passwd", opts).unwrap();
        hostile.push(("link", w.finish().unwrap().into_inner()));
    }
    // Too many entries.
    {
        let names: Vec<String> = (0..501).map(|i| format!("f{i}.txt")).collect();
        let mut entries: Vec<(&str, &[u8])> = vec![index];
        entries.extend(names.iter().map(|n| (n.as_str(), &b"x"[..])));
        hostile.push(("too many", zip_of(&entries)));
    }
    // One file over 32 MiB (it compresses to almost nothing), and the same with its size lied
    // about, so only counting while unpacking finds it.
    {
        use std::io::Write;
        let big = vec![0u8; 33 * 1024 * 1024];
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        w.start_file("index.html", opts).unwrap();
        w.write_all(&big).unwrap();
        let zip = w.finish().unwrap().into_inner();
        hostile.push(("too big", zip.clone()));
        hostile.push(("too big while unpacking", lying_sizes(zip, 100)));
    }
    let dir = k.canaries.as_ref().unwrap();
    for (what, zip) in hostile {
        let (_, r) = k.upload_bundle(&id, zip).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{what}: {}",
            r.text()
        );
        assert_eq!(r.json()["code"], json!("invalid_result"), "{what}");
        assert!(dir.names().is_empty(), "{what} left {:?}", dir.names());
    }
    assert!(!std::env::temp_dir().join("escape.txt").exists());
    // A good one still goes in afterwards.
    let (_, r) = k.upload_bundle(&id, good_bundle("ok")).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

#[tokio::test]
async fn a_bundle_that_would_fill_the_disk_is_507() {
    let free = Arc::new(std::sync::atomic::AtomicU64::new(200 * 1024 * 1024));
    let probe_free = free.clone();
    let k = Kit::start(Opts::new(ENG).canary().limits(roomy()).free_space(Arc::new(
        move |_: &std::path::Path| Some(probe_free.load(std::sync::atomic::Ordering::SeqCst)),
    )));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (id, _) = k.file_approved(&eng).await;
    let (_, r) = k.upload_bundle(&id, good_bundle("full")).await;
    assert_eq!(r.status, StatusCode::INSUFFICIENT_STORAGE, "{}", r.text());
    assert_eq!(r.json()["code"], json!("no_room"));
    assert!(k.canaries.as_ref().unwrap().names().is_empty());
    free.store(2 * 1024 * 1024 * 1024, std::sync::atomic::Ordering::SeqCst);
    let (_, r) = k.upload_bundle(&id, good_bundle("full")).await;
    assert_eq!(r.status, StatusCode::CREATED);
}

#[tokio::test]
async fn only_the_newest_bundles_are_kept() {
    let k = Kit::start(Opts::new(ENG).canary().limits(DevLimits {
        canary_keep: 2,
        ..roomy()
    }));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let dir = k.canaries.as_ref().unwrap();
    // A cancelled request's bundle goes first, whatever its age.
    let (gone, _) = k.file_approved(&eng).await;
    let mut ids = Vec::new();
    for tag in ["a", "b", "c"] {
        let (id, _) = k.file_approved(&eng).await;
        k.advance(Duration::minutes(1));
        let (canary, r) = k.upload_bundle(&id, good_bundle(tag)).await;
        assert_eq!(r.status, StatusCode::CREATED);
        ids.push(canary);
    }
    let mut want = vec![ids[1].clone(), ids[2].clone()];
    want.sort();
    assert_eq!(dir.names(), want, "the oldest beyond two is removed");

    let (old, r) = k.upload_bundle(&gone, good_bundle("gone")).await;
    assert_eq!(r.status, StatusCode::CREATED);
    k.post(&format!("/v1/dev/requests/{gone}/cancel"), &eng, json!({}))
        .await;
    k.advance(Duration::minutes(1));
    let (last, _) = k.file_approved(&eng).await;
    let (newest, _) = k.upload_bundle(&last, good_bundle("d")).await;
    let names = dir.names();
    assert!(!names.contains(&old), "the cancelled request's bundle went");
    assert!(names.contains(&newest));
    assert_eq!(names.len(), 2);
}

#[tokio::test]
async fn a_result_naming_a_bundle_never_uploaded_is_refused() {
    let k = Kit::start(Opts::new(ENG).canary().limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (id, _) = k.file_approved(&eng).await;
    let r = k.result(&id, &opened(&id, 1, Some(&"b".repeat(32)))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.json()["code"], json!("invalid_result"));
    assert_eq!(k.status(&eng, &id).await, "dispatched");
    // Without a canary directory nothing can be named either.
    let k = Kit::start(Opts::new(ENG).limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (id, _) = k.file_approved(&eng).await;
    let r = k.result(&id, &opened(&id, 1, Some(&"b".repeat(32)))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn screenshots_of_the_current_try_are_stored_and_served_to_the_owner_only() {
    let k = Kit::start(Opts::new(ENG).operators(OWNER).limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, shaper) = k.person(&f, "Shaper", "shaper@example.com").await;
    let (_, shaper2) = k.person(&f, "Shaper2", "shaper2@example.com").await;
    for e in ["shaper@example.com", "shaper2@example.com"] {
        k.grant(&owner, "acme", e, "shaper", None).await;
    }
    let (id, _) = k.file_approved(&shaper).await;
    let base = format!("/v1/dev/requests/{id}/iterations/1/screenshots");
    let before = png(100);
    let after = png(200);
    assert_eq!(
        k.upload(&format!("{base}/before"), before.clone())
            .await
            .json(),
        json!({ "stored": true })
    );
    assert_eq!(
        k.upload(&format!("{base}/after"), after.clone())
            .await
            .json(),
        json!({ "stored": true })
    );
    // Not a PNG, too big, a name that is not a picture.
    assert_eq!(
        k.upload(&format!("{base}/after"), b"GIF89a".to_vec())
            .await
            .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        k.upload(&format!("{base}/after"), png(1024 * 1024 + 1))
            .await
            .status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        k.upload(&format!("{base}/middle"), png(10)).await.status,
        StatusCode::NOT_FOUND
    );
    // The owner and an engineer see them; another shaper does not.
    let get = format!("/v1/dev/requests/{id}/screenshots/after");
    for t in [&shaper, &eng] {
        let r = k.get(&get, t).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.body, after);
        assert_eq!(r.headers["content-type"], "image/png");
        assert_eq!(r.headers["cache-control"], "private, no-store");
    }
    assert_eq!(k.get(&get, &shaper2).await.status, StatusCode::NOT_FOUND);
    assert_eq!(k.get(&get, &owner).await.status, StatusCode::NOT_FOUND);
    let v = k.request(&shaper, &id).await;
    assert_eq!(
        v["screenshots"],
        json!({ "iteration": 1, "before": true, "after": true })
    );
    // None yet for a request without them.
    let other = k.file(&shaper).await;
    assert_eq!(
        k.get(
            &format!("/v1/dev/requests/{other}/screenshots/before"),
            &shaper
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn notifications_go_to_the_requester_and_review_ones_to_engineers() {
    let k = Kit::start(
        Opts::new("acme:eng@example.com,acme:eng2@example.com")
            .operators(OWNER)
            .limits(roomy()),
    );
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (_, eng2) = k.person(&f, "Eng2", "eng2@example.com").await;
    let (_, eng3) = k.person(&f, "Eng3", "eng3@example.com").await;
    let (_, owner) = k.person(&f, "Owner", "owner@example.com").await;
    let (_, shaper) = k.person(&f, "Shaper", "shaper@example.com").await;
    k.grant(&owner, "acme", "shaper@example.com", "shaper", None)
        .await;
    k.grant(&owner, "acme", "eng3@example.com", "engineer", None)
        .await;
    let unread = |t: String| {
        let k = &k;
        async move { k.get("/v1/me", &t).await.json()["dev_unread"].clone() }
    };

    let id = built(&k, &shaper).await;
    assert_eq!(unread(shaper.clone()).await, json!(1));
    let n = k.get("/v1/dev/notifications", &shaper).await.json();
    let item = &n["items"][0];
    assert_eq!(
        (
            item["kind"].clone(),
            item["request_id"].clone(),
            item["title"].clone(),
            item["read"].clone()
        ),
        (
            json!("ready_to_try"),
            json!(id),
            json!("Rename a button"),
            json!(false)
        )
    );
    k.post(
        &format!("/v1/dev/requests/{id}/looks-good"),
        &shaper,
        json!({}),
    )
    .await;
    k.result(&id, &outcome(&id, "ready_for_review", None)).await;
    // Every engineer but the requester, wherever they are listed.
    for t in [&eng, &eng2, &eng3] {
        let n = k.get("/v1/dev/notifications", t).await.json();
        assert_eq!(n["unread"], json!(1), "{t}");
        assert_eq!(n["items"][0]["kind"], json!("ready_for_review"));
    }
    assert_eq!(unread(shaper.clone()).await, json!(1));
    assert_eq!(unread(owner.clone()).await, json!(0));
    // Read by id, then all.
    let first = n_items(&k, &eng).await[0]["id"].clone();
    let r = k
        .post(
            "/v1/dev/notifications/read",
            &eng,
            json!({ "ids": [first] }),
        )
        .await;
    assert_eq!(r.json(), json!({ "unread": 0 }));
    let r = k
        .post(
            "/v1/dev/notifications/read",
            &shaper,
            json!({ "all": true }),
        )
        .await;
    assert_eq!(r.json(), json!({ "unread": 0 }));
    assert_eq!(unread(shaper.clone()).await, json!(0));
    assert_eq!(
        k.post("/v1/dev/notifications/read", &shaper, json!({}))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    // Shipped and not shipped go to the requester.
    k.result(&id, &outcome(&id, "merged", None)).await;
    assert_eq!(n_items(&k, &shaper).await[0]["kind"], json!("shipped"));
    let other = built(&k, &shaper).await;
    k.result(&other, &outcome(&other, "closed", None)).await;
    assert_eq!(n_items(&k, &shaper).await[0]["kind"], json!("not_shipped"));
    // Nobody without access reads them.
    assert_eq!(
        k.get("/v1/dev/notifications", &owner).await.status,
        StatusCode::NOT_FOUND
    );
}

async fn n_items(k: &Kit, token: &str) -> Vec<Value> {
    k.get("/v1/dev/notifications", token).await.json()["items"]
        .as_array()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn mail_carries_the_title_but_never_the_description_and_a_failure_is_quiet() {
    let mailer = Arc::new(RecordingMailer::new());
    let k = Kit::start(Opts::new(ENG).limits(roomy()).mailer(mailer.clone()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let r = k
        .file_with(
            &eng,
            json!({ "title": "Fix <b>the</b> \"button\"", "description": "SECRET-DESCRIPTION-44" }),
        )
        .await;
    let id = r.json()["id"].as_str().unwrap().to_owned();
    k.approve(&eng, &id).await;
    k.result(&id, &opened(&id, 1, None)).await;
    let sent = mailer.sent();
    assert_eq!(sent.len(), 1);
    let m = &sent[0];
    assert_eq!(m.to, "eng@example.com");
    assert_eq!(m.subject, "Your change is ready to try");
    assert_eq!(
        m.text,
        "Your change request \"Fix <b>the</b> \"button\"\" is ready. Open the app, choose Dev \
         panel, and try it.\n\nhttps://app.example.com"
    );
    assert!(m.html.contains("Fix &lt;b&gt;the&lt;/b&gt;"), "{}", m.html);
    for part in [&m.text, &m.html, &m.subject] {
        assert!(!part.contains("SECRET-DESCRIPTION-44"));
        assert!(!part.contains("Summary:"), "no plan");
    }
    // A mailer that fails does not fail the callback.
    let k = Kit::start(
        Opts::new(ENG)
            .limits(roomy())
            .mailer(Arc::new(RecordingMailer::failing())),
    );
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (id, _) = k.file_approved(&eng).await;
    let r = k.result(&id, &opened(&id, 1, None)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(k.status(&eng, &id).await, "opened");
}

#[tokio::test]
async fn events_tell_the_story_in_order() {
    let k = Kit::start(Opts::new(ENG).canary().limits(roomy()));
    let f = k.w.tenant("acme").await;
    let (_, eng) = k.person(&f, "Eng", "eng@example.com").await;
    let (id, _) = k.file_approved(&eng).await;
    let (canary, _) = k.upload_bundle(&id, good_bundle("s")).await;
    k.result(&id, &opened(&id, 1, Some(&canary))).await;
    revise(&k, &eng, &id, "Make it blue").await;
    let mut body = opened(&id, 2, None);
    body["check"] = json!("failed");
    k.result(&id, &body).await;
    k.post(
        &format!("/v1/dev/requests/{id}/looks-good"),
        &eng,
        json!({}),
    )
    .await;
    // The ready job knows the try it was dispatched for; without one it would be the first.
    let mut ready = outcome(&id, "ready_for_review", None);
    let r = k.result(&id, &ready).await;
    assert_eq!(r.json()["stale"], json!(true));
    ready["iteration"] = json!(2);
    let r = k.result(&id, &ready).await;
    assert_eq!(r.json()["status"], json!("in_review"), "{}", r.text());
    k.result(&id, &outcome(&id, "merged", None)).await;
    let v = k.request(&eng, &id).await;
    assert_eq!(
        kinds(&v),
        [
            "filed",
            "plan_ready",
            "approved",
            "build_started",
            "built",
            "preview_ready",
            "change_asked",
            "build_started",
            "built_with_problems",
            "looks_good",
            "ready_for_review",
            "shipped",
        ]
    );
    let events = v["events"].as_array().unwrap();
    let asked = events
        .iter()
        .find(|e| e["kind"] == json!("change_asked"))
        .unwrap();
    assert_eq!(asked["text"], json!("Make it blue"));
    assert_eq!(asked["iteration"], json!(2));
    assert!(
        events
            .iter()
            .filter(|e| e["kind"] != json!("change_asked"))
            .all(|e| e["text"].is_null())
    );
    // The list leaves them out.
    let list = k.get("/v1/dev/requests", &eng).await.json();
    assert!(list["requests"][0].get("events").is_none());
}
