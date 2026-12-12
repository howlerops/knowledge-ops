#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Play from a cited moment (spec 0214): a citation of an answer says, for each of its sources
//! cut from a file the reader may read, which file that is, its type and the start of the
//! source's text (`quotes`). For a video the text starts with the time it was said, so the app
//! can offer "Play from 0:00". A reader who may not read the file, an erased file and a source
//! that is not from a file get nothing: never a file id or text across a permission line.
//!
//! The video test needs `ffmpeg` (the server reads the video with it) and is SKIPPED without it;
//! the same rules are also checked with a text file, which needs nothing installed.

mod common;

use std::process::Command;

use axum::http::StatusCode;
use common::*;
use ko_api::Identity;
use ko_kernel::{Actor, BranchName, Cause, Person, PersonId, Record, Team, TeamId};
use serde_json::{Value, json};

const BOUNDARY: &str = "----ko-cited-boundary";
const SAID: &str = "The zebrafish budget is agreed.";
const QUESTION: &str = "What about the zebrafish budget?";

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// A four-second MP4 with a tone, made by `ffmpeg`.
fn clip() -> Vec<u8> {
    let scratch = std::env::temp_dir().join(format!("ko-cited-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&scratch).unwrap();
    let video = scratch.join("clip.mp4");
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=160x120:rate=10:duration=4",
        ])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=4"])
        .args(["-c:v", "mpeg4", "-c:a", "aac", "-shortest"])
        .arg(&video)
        .status()
        .unwrap();
    assert!(status.success());
    let bytes = std::fs::read(&video).unwrap();
    let _ = std::fs::remove_dir_all(&scratch);
    bytes
}

async fn team(w: &World, f: &Fixture, name: &str) -> TeamId {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let id = TeamId::from_uuid(uuid::Uuid::new_v4());
    let mut tx = rt
        .graph
        .tx(&rt.ctx(Actor::Person(f.admin)), &BranchName::main())
        .await
        .unwrap();
    tx.put(Record::new(Team {
        id,
        name: name.to_owned(),
    }))
    .unwrap();
    tx.commit_at(Cause::Human, "team", vec![], ts())
        .await
        .unwrap();
    id
}

/// A member in `teams`; returns (id, token).
async fn person(w: &World, f: &Fixture, name: &str, teams: &[TeamId]) -> (PersonId, String) {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let p = Person {
        id: PersonId::new(),
        display_name: name.to_owned(),
        email: None,
        manager: Some(f.admin),
        locale: None,
    };
    let id = p.id;
    rt.graph
        .add_person(&rt.ctx(Actor::Person(f.admin)), p, &["member"], teams)
        .await
        .unwrap();
    let token = format!("{}-{}", name.to_lowercase(), f.slug);
    w.tokens.insert(
        &token,
        Identity {
            tenant: f.tenant,
            person: id,
        },
    );
    (id, token)
}

async fn upload(
    w: &World,
    token: &str,
    name: &str,
    mime: &str,
    placement: &str,
    bytes: &[u8],
) -> Value {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\n{placement}\r\n--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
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
    r.json()
}

/// The `answer` event of a stream.
fn answer_of(events: &[(String, Value)]) -> Value {
    events
        .iter()
        .find(|(n, _)| n == "answer")
        .unwrap_or_else(|| panic!("no answer: {events:?}"))
        .1
        .clone()
}

/// The answer step of a stored turn (`GET /v1/threads/{id}` or the `turn` event).
fn stored_answer(turn: &Value) -> Value {
    turn["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["event"] == "answer")
        .unwrap_or_else(|| panic!("no answer step: {turn}"))["data"]
        .clone()
}

/// The citation of `answer` whose statement is `statement`.
fn citation<'a>(answer: &'a Value, statement: &str) -> &'a Value {
    answer["citations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["statement"] == statement)
        .unwrap_or_else(|| panic!("no citation of {statement:?}: {answer}"))
}

/// No citation of `answer` quotes anything.
fn no_quotes(answer: &Value) -> bool {
    answer["citations"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c.get("quotes").is_none())
}

/// Checks the citation of `statement` quotes its one source, from `file`, and returns the quote.
fn quote_of(answer: &Value, statement: &str, file: &str) -> Value {
    let c = citation(answer, statement);
    let quotes = c["quotes"]
        .as_array()
        .unwrap_or_else(|| panic!("no quotes: {c}"));
    assert_eq!(quotes.len(), 1, "{c}");
    let q = &quotes[0];
    assert_eq!(q["file"], file, "{c}");
    assert!(
        c["sources"].as_array().unwrap().contains(&q["source"]),
        "{c}"
    );
    q.clone()
}

/// Asks in a new thread of `token`'s; returns the thread, the live `answer` event and the `turn`
/// event's answer.
async fn ask_in_thread(w: &World, token: &str) -> (String, Value, Value) {
    let thread = w
        .post("/v1/threads", token, json!({ "title": "Budget" }))
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = w
        .post(
            &format!("/v1/threads/{thread}/ask"),
            token,
            json!({ "message": QUESTION }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let events = parse_sse(&r.text());
    let live = answer_of(&events);
    let turn = events
        .iter()
        .find(|(n, _)| n == "turn")
        .unwrap_or_else(|| panic!("no turn: {events:?}"))
        .1
        .clone();
    (thread, live, stored_answer(&turn))
}

async fn thread_answer(w: &World, token: &str, thread: &str) -> Value {
    let r = w.get(&format!("/v1/threads/{thread}"), token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    stored_answer(&r.json()["turns"][0])
}

/// A statement everyone may read that comes from no file.
async fn statement_from_no_file(w: &World, f: &Fixture) {
    w.tenant_claim(
        f,
        f.admin,
        "Dana owns the zebrafish budget.",
        claim(
            "budget_owner",
            "Dana",
            "The zebrafish budget owner is Dana.",
        ),
    )
    .await;
}

#[tokio::test]
async fn a_cited_video_source_says_its_file_type_and_time_to_readers_of_the_file() {
    if !have_ffmpeg() {
        println!("SKIPPED: a cited video (ffmpeg is not installed)");
        return;
    }
    let speech = FakeSpeech::start().await;
    speech.set_transcript(SAID);
    let w = World::with_options(WorldOptions {
        vault: true,
        speech: Some(speech.base_url.clone()),
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let crew = team(&w, &f, "crew").await;
    let (_, bea) = person(&w, &f, "Bea", &[crew]).await;
    let (cy_id, cy) = person(&w, &f, "Cy", &[]).await;
    statement_from_no_file(&w, &f).await;

    // A video of Bea's team: transcribed with a time on each paragraph, then read for claims.
    w.script_ok(extraction(vec![claim("budget_status", "agreed", SAID)]));
    let item = upload(
        &w,
        &bea,
        "standup.mp4",
        "video/mp4",
        &format!("team:{crew}"),
        &clip(),
    )
    .await;
    let id = item["id"].as_str().unwrap().to_owned();
    let page = w.get(&format!("/v1/files/{id}"), &bea).await.json();
    assert!(
        page["mime"].as_str().unwrap().starts_with("video/"),
        "{page}"
    );
    assert_eq!(page["knowledge"][0]["statement"], SAID, "{page}");
    let text = w.get(&format!("/v1/files/{id}/text"), &bea).await.json();
    assert!(
        text["text"].as_str().unwrap().starts_with("[0:00] "),
        "{text}"
    );

    // A one-shot question: the video's statement quotes its file and the time it was said.
    let a = answer_of(&w.ask(&bea, QUESTION).await);
    let q = quote_of(&a, SAID, &id);
    assert!(q["mime"].as_str().unwrap().starts_with("video/"), "{q}");
    let said = q["text"].as_str().unwrap();
    assert!(said.starts_with("[0:"), "{said}");
    assert!(said.contains("zebrafish"), "{said}");
    // The statement from no file quotes nothing.
    assert!(
        citation(&a, "The zebrafish budget owner is Dana.")
            .get("quotes")
            .is_none(),
        "{a}"
    );

    // In a thread: the live answer, the stored turn and the thread read all carry it.
    let (thread, live, turn) = ask_in_thread(&w, &bea).await;
    for a in [&live, &turn, &thread_answer(&w, &bea, &thread).await] {
        let q = quote_of(a, SAID, &id);
        assert!(q["mime"].as_str().unwrap().starts_with("video/"), "{q}");
        assert!(q["text"].as_str().unwrap().starts_with("[0:"), "{q}");
    }

    // Cy, outside the team, reads the thread Bea shares: the same citations, no quotes.
    let r = w
        .put(
            &format!("/v1/threads/{thread}/people/{cy_id}"),
            &bea,
            json!({ "role": "viewer" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        w.get(&format!("/v1/files/{id}"), &cy).await.status,
        StatusCode::NOT_FOUND
    );
    let theirs = thread_answer(&w, &cy, &thread).await;
    assert!(!theirs["citations"].as_array().unwrap().is_empty());
    assert!(no_quotes(&theirs), "{theirs}");
    assert!(!theirs.to_string().contains(&id), "{theirs}");
}

#[tokio::test]
async fn quotes_follow_who_may_read_the_file_and_go_when_it_is_erased() {
    let w = World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let crew = team(&w, &f, "crew").await;
    let (_, bea) = person(&w, &f, "Bea", &[crew]).await;
    let (cy_id, cy) = person(&w, &f, "Cy", &[]).await;
    statement_from_no_file(&w, &f).await;

    w.script_ok(extraction(vec![claim("budget_status", "agreed", SAID)]));
    let notes = format!("{SAID}\n\nEveryone was there.\n");
    let item = upload(
        &w,
        &bea,
        "notes.md",
        "text/markdown",
        &format!("team:{crew}"),
        notes.as_bytes(),
    )
    .await;
    let id = item["id"].as_str().unwrap().to_owned();

    // Bea may read the file: its type and the start of the text, never more than 200
    // characters; the statement from no file quotes nothing.
    let (thread, live, turn) = ask_in_thread(&w, &bea).await;
    for a in [&live, &turn, &thread_answer(&w, &bea, &thread).await] {
        let q = quote_of(a, SAID, &id);
        assert_eq!(q["mime"], "text/markdown", "{q}");
        let text = q["text"].as_str().unwrap();
        assert!(text.starts_with(SAID), "{text}");
        assert!(text.chars().count() <= 200, "{text}");
        assert!(
            citation(a, "The zebrafish budget owner is Dana.")
                .get("quotes")
                .is_none(),
            "{a}"
        );
    }

    // Cy may not read the file: no quote, no file id, no text, in the thread Bea shares.
    let r = w
        .put(
            &format!("/v1/threads/{thread}/people/{cy_id}"),
            &bea,
            json!({ "role": "viewer" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let theirs = thread_answer(&w, &cy, &thread).await;
    assert!(citation(&theirs, SAID)["sources"].as_array().unwrap().len() == 1);
    assert!(no_quotes(&theirs), "{theirs}");
    assert!(!theirs.to_string().contains(&id), "{theirs}");
    assert!(
        !theirs.to_string().contains("Everyone was there"),
        "{theirs}"
    );

    // Once the file is erased, nobody gets a quote of it.
    let r = w.delete(&format!("/v1/files/{id}"), &bea).await;
    assert!(r.status.is_success(), "{} {}", r.status, r.text());
    let after = thread_answer(&w, &bea, &thread).await;
    assert!(no_quotes(&after), "{after}");
}
