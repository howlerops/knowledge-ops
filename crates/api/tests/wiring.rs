#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 0048: erasure, voice, admin and Postgres wiring over HTTP.
//!
//! Postgres paths (`KO_DATABASE_URL`) are not exercised here: they need `KO_TEST_DATABASE_URL`,
//! as in `ko-control-pg`. The job-queue adapter is tested against an in-memory `JsonJobQueue`
//! in `src/config.rs`.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use base64::Engine as _;
use common::*;
use ko_api::{Backend, Quotas, assemble};
use serde_json::{Value, json};

fn lines(r: &Resp) -> Vec<Value> {
    r.text()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON ({e}): {l}")))
        .collect()
}

fn vault_world() -> World {
    World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    })
}

// ---------------------------------------------------------------- erasure

#[tokio::test]
async fn erase_source_as_author_and_as_admin_and_refused_for_others() {
    let w = vault_world();
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let (_, cy_t) = w.member(&f, "Cy", None, &["member"]).await;
    let other = w.tenant("rival").await;

    w.tenant_claim(
        &f,
        bea,
        "Memo alpha: the Acme contract was signed in March.",
        claim("signed", "march", "Acme signed in March."),
    )
    .await;
    w.tenant_claim(
        &f,
        bea,
        "Memo beta: Acme pays net 30.",
        claim("payment_terms", "net30", "Acme pays net 30."),
    )
    .await;
    let sources = w.sources(&f).await;
    let mine: Vec<_> = sources.iter().filter(|(_, a)| *a == Some(bea)).collect();
    assert_eq!(mine.len(), 2, "{sources:?}");
    let (first, second) = (mine[0].0, mine[1].0);

    // No credentials: 401. Someone who is not the author and holds no erase right: 403.
    let r = w
        .send(
            axum::http::Method::DELETE,
            &format!("/v1/sources/{first}"),
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = w.delete(&format!("/v1/sources/{first}"), &cy_t).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    // Another tenant's admin cannot tell the source exists.
    let r = w
        .delete(&format!("/v1/sources/{first}"), &other.admin_token)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Not an id, and an id that is nothing.
    let r = w.delete("/v1/sources/not-an-id", &bea_t).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .delete(
            &format!("/v1/sources/{}", ko_kernel::SourceId::new()),
            &bea_t,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // The author erases their own source: the claim that stood on it is retracted.
    let r = w.delete(&format!("/v1/sources/{first}"), &bea_t).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let body = r.json();
    assert_eq!(body["already_erased"], false);
    assert_eq!(body["retracted_claims"].as_array().unwrap().len(), 1);
    // Again: idempotent, nothing more retracted.
    let r = w.delete(&format!("/v1/sources/{first}"), &bea_t).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["already_erased"], true);
    assert!(r.json()["retracted_claims"].as_array().unwrap().is_empty());

    // An admin erases someone else's source.
    let r = w
        .delete(&format!("/v1/sources/{second}"), &f.admin_token)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["already_erased"], false);

    // The ledger names the erasures without their text, and records the repeat request.
    let r = w.get("/v1/ledger?limit=100", &f.admin_token).await;
    let messages: Vec<String> = r.json()["commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["message"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        messages.iter().filter(|m| m.contains("erase")).count() >= 2,
        "{messages:?}"
    );
    assert!(messages.iter().any(|m| m == "audit: erase_source"));
    assert!(!messages.iter().any(|m| m.contains("Memo")));
}

#[tokio::test]
async fn diff_of_an_erased_claim_shows_no_text() {
    let w = vault_world();
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    w.tenant_claim(
        &f,
        bea,
        "Memo gamma: Acme pays net 30 on every invoice.",
        claim(
            "payment_terms",
            "net30",
            "Acme pays net 30 on every invoice.",
        ),
    )
    .await;
    // A review branch taken while the claim was still readable, then the source is erased on
    // main: the diff between them must not bring the statement back.
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    rt.graph
        .create_branch(
            &sys,
            &ko_kernel::BranchName::new("review/old").unwrap(),
            &ko_store::Ref::main(),
        )
        .await
        .unwrap();
    let source = w
        .sources(&f)
        .await
        .iter()
        .find(|(_, a)| *a == Some(bea))
        .unwrap()
        .0;
    let r = w.delete(&format!("/v1/sources/{source}"), &bea_t).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let r = w.get("/v1/branches/review/old/diff", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let entries = r.json()["entries"].as_array().unwrap().clone();
    assert!(
        entries.iter().any(|e| e["type"] == "Claim"),
        "the claim is part of the diff: {entries:?}"
    );
    let text = r.text();
    assert!(
        !text.contains("net 30"),
        "an erased claim's text is in the diff: {text}"
    );
    assert!(
        !text.contains("net30"),
        "an erased claim's value is in the diff: {text}"
    );
}

#[tokio::test]
async fn erase_person_erases_every_source_they_authored_and_only_for_admins() {
    let w = vault_world();
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    w.tenant_claim(
        &f,
        bea,
        "Bea memo one.",
        claim("signed", "march", "Acme signed in March."),
    )
    .await;
    w.tenant_claim(
        &f,
        bea,
        "Bea memo two.",
        claim("payment_terms", "net30", "Acme pays net 30."),
    )
    .await;
    let r = w
        .post(&format!("/v1/people/{bea}/erase"), &bea_t, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    let r = w
        .post(
            &format!("/v1/people/{}/erase", ko_kernel::PersonId::new()),
            &f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .post(
            &format!("/v1/people/{bea}/erase"),
            &f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["sources_erased"].as_array().unwrap().len(), 2);
    assert_eq!(r.json()["retracted_claims"].as_array().unwrap().len(), 2);
    let r = w
        .post(
            &format!("/v1/people/{bea}/erase"),
            &f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json()["sources_erased"].as_array().unwrap().is_empty());
    assert_eq!(r.json()["already_erased"], 2);
}

#[tokio::test]
async fn erased_text_is_gone_from_answers_and_history() {
    let w = vault_world();
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let marker = "ZORBLAX-7731 internal pricing memo";
    w.tenant_claim(
        &f,
        bea,
        marker,
        claim("payment_terms", "net30", "Acme pays net 30."),
    )
    .await;
    let source = w.sources(&f).await[0].0;

    // Before: the source reads back through the API and the answer cites the claim.
    let r = w.get(&format!("/v1/nodes/{source}"), &bea_t).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains(marker), "{}", r.text());
    let events = w.ask(&bea_t, "What are Acme's payment terms?").await;
    assert_eq!(*names(&events).last().unwrap(), "answer");
    assert!(
        events.last().unwrap().1["text"]
            .as_str()
            .unwrap()
            .contains("net 30")
    );
    // The plaintext is never in the raw store: it is sealed.
    assert!(!w.history_contains(&f, marker).await);

    let r = w.delete(&format!("/v1/sources/{source}"), &bea_t).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // After: the API no longer shows the text, the same question has no answer, and the
    // history (the ledger and every stored node) never held it.
    let r = w.get(&format!("/v1/nodes/{source}"), &bea_t).await;
    assert!(!r.text().contains(marker), "{}", r.text());
    let events = w.ask(&bea_t, "What are Acme's payment terms?").await;
    assert_eq!(*names(&events).last().unwrap(), "unanswered", "{events:?}");
    let all = events
        .iter()
        .map(|(_, d)| d.to_string())
        .collect::<String>();
    assert!(!all.contains("net 30"), "{all}");
    assert!(!w.history_contains(&f, marker).await);
    let r = w.get("/v1/audit?limit=1000", &f.admin_token).await;
    assert!(!r.text().contains(marker));
}

// ---------------------------------------------------------------- voice

async fn start_voice_interview(w: &World, token: &str) -> String {
    let r = w
        .post(
            "/v1/interviews",
            token,
            json!({ "topic": "Acme onboarding", "mode": "voice", "language": "en" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .post(
            &format!("/v1/interviews/{id}/start"),
            token,
            json!({ "consent": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    id
}

async fn speech_world() -> (World, FakeSpeech) {
    let speech = FakeSpeech::start().await;
    let w = World::with_options(WorldOptions {
        vault: true,
        speech: Some(speech.base_url.clone()),
        ..WorldOptions::default()
    });
    (w, speech)
}

#[tokio::test]
async fn voice_refuses_a_stranger_before_transcribing() {
    let (w, speech) = speech_world().await;
    let f = w.tenant("acme").await;
    let (_, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let (_, cy_t) = w.member(&f, "Cy", None, &["member"]).await;
    let id = start_voice_interview(&w, &bea_t).await;
    let uri = format!("/v1/interviews/{id}/voice");

    // Another member, an admin and another tenant's admin: all see no such interview.
    let rival = w.tenant("rival").await;
    for token in [&cy_t, &f.admin_token, &rival.admin_token] {
        let r = w
            .post_bytes(&uri, token, "audio/webm", b"audio".to_vec())
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    }
    // No credentials at all.
    let r = w.send(axum::http::Method::POST, &uri, None, None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // An interview that is not open (never started) is refused too.
    let r = w
        .post(
            "/v1/interviews",
            &bea_t,
            json!({ "topic": "later", "mode": "voice", "language": "en" }),
        )
        .await;
    let idle = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .post_bytes(
            &format!("/v1/interviews/{idle}/voice"),
            &bea_t,
            "audio/webm",
            b"audio".to_vec(),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    // Nothing reached the provider.
    assert_eq!(speech.transcription_calls(), 0);
    assert_eq!(speech.synthesis_calls(), 0);
}

#[tokio::test]
async fn voice_turn_round_trip() {
    let (w, speech) = speech_world().await;
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let id = start_voice_interview(&w, &bea_t).await;
    let marker = "AUDIOMARKER-5c1e";
    let mut audio = marker.as_bytes().to_vec();
    audio.extend(std::iter::repeat_n(7u8, 2048));

    let r = w
        .post_bytes(
            &format!("/v1/interviews/{id}/voice?confidential=false&wait=25"),
            &bea_t,
            "audio/webm;codecs=opus",
            audio.clone(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let body = r.json();
    assert_eq!(
        body["transcript"]["text"],
        "I ran the Acme onboarding in 2019."
    );
    assert_eq!(body["transcript"]["language"], "en");
    assert_eq!(body["interviewer"], "Tell me more.");
    assert_eq!(body["done"], false);
    assert_eq!(body["audio_mime"], "audio/mpeg");
    assert_eq!(body["work"]["state"], "done");
    assert_eq!(body["status"], "active");
    let back = base64::engine::general_purpose::STANDARD
        .decode(body["audio"].as_str().unwrap())
        .unwrap();
    assert_eq!(back, b"FAKE-MP3-REPLY");
    assert_eq!(speech.transcription_calls(), 1);
    assert_eq!(speech.synthesis_calls(), 1);
    assert!(speech.last_upload_len() >= audio.len());

    // The transcript is the reply source; the audio is nowhere in the store.
    let sources = w.sources(&f).await;
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].1, Some(bea));
    let r = w.get(&format!("/v1/nodes/{}", sources[0].0), &bea_t).await;
    assert!(r.text().contains("I ran the Acme onboarding in 2019."));
    assert!(!w.history_contains(&f, marker).await);
    assert!(!w.history_contains(&f, "FAKE-MP3-REPLY").await);

    // The interview list shows the session with its state and last interviewer message.
    let r = w.get("/v1/interviews", &bea_t).await;
    let row = &r.json()["interviews"][0];
    assert_eq!(row["status"], "active");
    assert_eq!(row["replies"], 1);
    assert_eq!(row["last_interviewer"], "Tell me more.");

    // With no text-to-speech provider the turn still works, as text.
    speech.set_reply_audio(b"");
    let r = w
        .post_bytes(
            &format!("/v1/interviews/{id}/voice?wait=25"),
            &bea_t,
            "audio/mp4",
            audio,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

#[tokio::test]
async fn voice_refuses_oversize_and_unsupported_audio() {
    let (w, speech) = speech_world().await;
    let f = w.tenant("acme").await;
    let (_, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let id = start_voice_interview(&w, &bea_t).await;
    let uri = format!("/v1/interviews/{id}/voice");

    // Not audio, or audio of a kind the providers do not take.
    for ct in [
        "application/json",
        "text/plain",
        "audio/x-unknown",
        "video/mp4",
        "",
    ] {
        let r = w.post_bytes(&uri, &bea_t, ct, b"abc".to_vec()).await;
        assert_eq!(
            r.status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{ct}: {}",
            r.text()
        );
        assert_eq!(r.json()["code"], "unsupported_audio");
    }
    // One byte over the limit, however it is declared.
    let big = vec![0u8; ko_voice::MAX_AUDIO_BYTES + 1];
    let r = w.post_bytes(&uri, &bea_t, "audio/webm", big).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.text());
    assert_eq!(r.json()["code"], "audio_too_large");
    // An empty recording is nothing heard, and also never sent.
    let r = w.post_bytes(&uri, &bea_t, "audio/webm", Vec::new()).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    assert_eq!(speech.transcription_calls(), 0);

    // Silence from the provider: nothing is stored, and the interview is still open.
    speech.set_transcript("   ");
    let r = w
        .post_bytes(&uri, &bea_t, "audio/webm", b"abc".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    assert_eq!(r.json()["code"], "nothing_heard");
    assert_eq!(speech.transcription_calls(), 1);
    assert!(w.sources(&f).await.is_empty());

    // A server with no speech provider says so.
    let plain = World::new();
    let pf = plain.tenant("acme").await;
    let (_, pt) = plain.member(&pf, "Bea", None, &["member"]).await;
    let pid = start_voice_interview(&plain, &pt).await;
    let r = plain
        .post_bytes(
            &format!("/v1/interviews/{pid}/voice"),
            &pt,
            "audio/webm",
            b"abc".to_vec(),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_IMPLEMENTED, "{}", r.text());
    assert_eq!(r.json()["code"], "voice_unavailable");
}

// ---------------------------------------------------------------- interviews

#[tokio::test]
async fn interviews_list_is_scoped() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let (_, cy_t) = w.member(&f, "Cy", None, &["member"]).await;
    let rival = w.tenant("rival").await;

    let create = |token: String, topic: &'static str| {
        let w = &w;
        async move {
            let r = w
                .post(
                    "/v1/interviews",
                    &token,
                    json!({ "topic": topic, "mode": "text", "language": "en" }),
                )
                .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
            r.json()["id"].as_str().unwrap().to_owned()
        }
    };
    let b1 = create(bea_t.clone(), "Bea one").await;
    let _b2 = create(bea_t.clone(), "Bea two").await;
    let c1 = create(cy_t.clone(), "Cy one").await;
    // Bea's first interview is started, so it can be resumed.
    let r = w
        .post(&format!("/v1/interviews/{b1}/start"), &bea_t, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w
        .post(
            &format!("/v1/interviews/{b1}/reply?wait=25"),
            &bea_t,
            json!({ "text": "hello" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);

    let list = |token: String| {
        let w = &w;
        async move { w.get("/v1/interviews", &token).await }
    };
    let r = list(bea_t.clone()).await;
    assert_eq!(r.status, StatusCode::OK);
    let rows = r.json()["interviews"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.iter().all(|row| row["own"] == true));
    let started = rows.iter().find(|row| row["id"] == b1.as_str()).unwrap();
    assert_eq!(started["status"], "active");
    assert_eq!(started["resumable"], true);
    assert_eq!(started["replies"], 1);
    assert_eq!(started["last_interviewer"], "Tell me more.");
    assert!(!r.text().contains("Cy one"));

    let r = list(cy_t.clone()).await;
    let rows = r.json()["interviews"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], c1.as_str());
    assert_eq!(rows[0]["status"], "scheduled");

    // An admin sees everyone's, without what was said.
    let r = list(f.admin_token.clone()).await;
    let rows = r.json()["interviews"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 3, "{rows:?}");
    let theirs = rows.iter().find(|row| row["id"] == b1.as_str()).unwrap();
    assert_eq!(theirs["own"], false);
    assert_eq!(theirs["resumable"], false);
    assert!(theirs.get("last_interviewer").is_none());
    assert!(theirs.get("replies").is_none());
    assert_eq!(theirs["interviewee_name"], "Bea");

    // Another tenant sees nothing of it; no credentials is a 401.
    let r = list(rival.admin_token.clone()).await;
    assert!(r.json()["interviews"].as_array().unwrap().is_empty());
    let r = w
        .send(axum::http::Method::GET, "/v1/interviews", None, None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

// ---------------------------------------------------------------- roles

#[tokio::test]
async fn role_clearances_change_what_a_member_can_read() {
    use ko_kernel::{
        Actor, BranchName, Cause, Label, LabelSet, Record, ScopeKind, Source, SourceContent,
        SourceId, SourceKind,
    };
    use ko_store::Ref;

    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, bea_t) = w.member(&f, "Bea", None, &["member"]).await;

    // A tenant-wide source labelled confidential.
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.ctx(Actor::System);
    let view = rt.graph.view(&sys, &Ref::main()).await.unwrap();
    let scope = view.scope_for(&ScopeKind::Tenant).unwrap();
    let mut tx = rt.graph.tx(&sys, &BranchName::main()).await.unwrap();
    let mut record = Record::new(Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: "Board only.".to_owned(),
            language: "en".to_owned(),
        },
        author: Some(f.admin),
        captured_at: ts(),
    })
    .with_scope(scope);
    record.labels = LabelSet::from_labels([Label::new("confidential").unwrap()]);
    let secret = tx.add_source(record).unwrap();
    tx.commit_at(Cause::Human, "confidential source", Vec::new(), ts())
        .await
        .unwrap();
    let node = format!("/v1/nodes/{secret}");

    // A member without the clearance cannot see it; the admin can.
    assert_eq!(w.get(&node, &bea_t).await.status, StatusCode::NOT_FOUND);
    assert_eq!(w.get(&node, &f.admin_token).await.status, StatusCode::OK);

    // Roles and their clearances are an admin's to see and set.
    let r = w.get("/v1/roles", &bea_t).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.get("/v1/roles", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::OK);
    let roles = r.json()["roles"].as_array().unwrap().clone();
    let member = roles.iter().find(|r| r["name"] == "member").unwrap();
    assert!(member["clearances"].as_array().unwrap().is_empty());
    let r = w
        .put(
            "/v1/roles/member/clearances",
            &bea_t,
            json!({ "clearances": ["confidential"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    assert_eq!(w.get(&node, &bea_t).await.status, StatusCode::NOT_FOUND);

    let r = w
        .put(
            "/v1/roles/member/clearances",
            &f.admin_token,
            json!({ "clearances": ["confidential"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["clearances"], json!(["confidential"]));
    assert_eq!(w.get(&node, &bea_t).await.status, StatusCode::OK);

    // Taking it away takes effect at once.
    let r = w
        .put(
            "/v1/roles/member/clearances",
            &f.admin_token,
            json!({ "clearances": [] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(w.get(&node, &bea_t).await.status, StatusCode::NOT_FOUND);

    // Bad requests: the system label, a malformed label, an unknown role.
    for bad in [json!(["internal"]), json!(["Not A Label"]), json!([""])] {
        let r = w
            .put(
                "/v1/roles/member/clearances",
                &f.admin_token,
                json!({ "clearances": bad }),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    }
    let r = w
        .put(
            "/v1/roles/nobody/clearances",
            &f.admin_token,
            json!({ "clearances": [] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // Each change is a ledger commit by the admin.
    let r = w.get("/v1/ledger?limit=100", &f.admin_token).await;
    let n = r.json()["commits"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["message"] == "role clearances: member")
        .count();
    assert_eq!(n, 2);
}

// ---------------------------------------------------------------- audit export

#[tokio::test]
async fn audit_export_is_paged_and_admin_only() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    for (i, text) in ["one", "two", "three"].iter().enumerate() {
        w.tenant_claim(
            &f,
            bea,
            text,
            claim(&format!("p{i}"), "v", &format!("Acme fact {i}.")),
        )
        .await;
    }
    let ledger = w.get("/v1/ledger?limit=500", &f.admin_token).await;
    let before: Vec<String> = ledger.json()["commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(before.len() >= 6, "{}", before.len());

    // Members and strangers get nothing.
    let r = w.get("/v1/audit", &bea_t).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(axum::http::Method::GET, "/v1/audit", None, None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // Walk the pages: three entries each, JSON lines, a cursor until the last page.
    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let uri = match &cursor {
            Some(c) => format!("/v1/audit?limit=3&cursor={c}"),
            None => "/v1/audit?limit=3".to_owned(),
        };
        let r = w.get(&uri, &f.admin_token).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        assert!(
            r.headers["content-type"]
                .to_str()
                .unwrap()
                .starts_with("application/x-ndjson")
        );
        let page = lines(&r);
        assert!(page.len() <= 3);
        for line in &page {
            assert!(line["id"].is_string() && line["at"].is_string());
            assert!(line["actor"].is_object() || line["actor"].is_string());
            assert!(line["message"].is_string());
            seen.push(line["id"].as_str().unwrap().to_owned());
        }
        pages += 1;
        cursor = r
            .headers
            .get(ko_api::NEXT_CURSOR_HEADER)
            .map(|v| v.to_str().unwrap().to_owned());
        if cursor.is_none() {
            break;
        }
        assert!(pages < 100, "paging does not end");
    }
    assert!(pages >= 3);
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), seen.len(), "a commit appeared twice");
    // Every commit of the ledger is there, in the ledger's order (exports add their own).
    let positions: Vec<usize> = before
        .iter()
        .map(|id| {
            seen.iter()
                .position(|s| s == id)
                .expect("a commit is missing")
        })
        .collect();
    assert!(positions.windows(2).all(|p| p[0] < p[1]), "{positions:?}");

    // Each export is itself on the ledger.
    let r = w.get("/v1/audit?limit=1000", &f.admin_token).await;
    assert!(
        lines(&r)
            .iter()
            .any(|l| l["message"] == "audit: audit_export")
    );

    // Time filters: `since` the future and `until` the past are empty; garbage is a 400.
    let r = w
        .get("/v1/audit?since=2999-01-01T00:00:00Z", &f.admin_token)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(lines(&r).is_empty());
    let r = w
        .get("/v1/audit?until=2000-01-01T00:00:00Z", &f.admin_token)
        .await;
    assert!(lines(&r).is_empty());
    let r = w.get("/v1/audit?since=yesterday", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w.get("/v1/audit?cursor=nope", &f.admin_token).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Another tenant's export has none of this tenant's commits.
    let rival = w.tenant("rival").await;
    let r = w.get("/v1/audit?limit=1000", &rival.admin_token).await;
    let theirs: Vec<String> = lines(&r)
        .iter()
        .map(|l| l["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(theirs.iter().all(|id| !before.contains(id)));
}

// ---------------------------------------------------------------- quotas

#[tokio::test]
async fn over_quota_is_429() {
    let w = World::with_options(WorldOptions {
        quotas: Quotas {
            questions_per_day: Some(1),
            tokens_per_day: None,
            ..Quotas::default()
        },
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let (_, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let rival = w.tenant("rival").await;

    let events = w.ask(&bea_t, "What are Acme's payment terms?").await;
    assert_eq!(names(&events)[0], "ack");
    let calls = w.chat.requests().len();
    assert!(calls > 0);

    // The next question, by anyone in the tenant and on any surface, is refused with a reason
    // and reaches no model.
    let r = w
        .post(
            "/v1/ask",
            &bea_t,
            json!({ "question": "What are Acme's payment terms?" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.text());
    assert_eq!(r.json()["code"], "quota_exceeded");
    assert!(r.json()["error"].as_str().unwrap().contains("daily limit"));
    let r = w
        .post(
            "/v1/ask",
            &f.admin_token,
            json!({ "question": "Anything else?" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    let r = w.post("/v1/threads", &bea_t, json!({ "title": "t" })).await;
    if r.status == StatusCode::CREATED || r.status == StatusCode::OK {
        let id = r.json()["id"].as_str().unwrap().to_owned();
        let r = w
            .post(
                &format!("/v1/threads/{id}/ask"),
                &bea_t,
                json!({ "message": "hello" }),
            )
            .await;
        assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.text());
    }
    let out = w
        .tool_with(&bea_t, "ask", json!({ "question": "hello?" }), &[])
        .await;
    assert!(out.to_string().contains("daily limit"), "{out}");
    assert_eq!(
        w.chat.requests().len(),
        calls,
        "a refused question reached the model"
    );

    // Another tenant has its own allowance; reads are not limited.
    let events = w
        .ask(&rival.admin_token, "What are Acme's payment terms?")
        .await;
    assert_eq!(names(&events)[0], "ack");
    assert_eq!(w.get("/v1/me", &bea_t).await.status, StatusCode::OK);
    assert_eq!(
        w.get("/v1/search?q=acme", &bea_t).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn over_the_token_quota_is_429_for_every_model_call() {
    let w = World::with_options(WorldOptions {
        quotas: Quotas {
            questions_per_day: None,
            tokens_per_day: Some(20),
            storage_bytes: None,
        },
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let (_, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    // Each scripted call counts 15 tokens. The first interview call fits, the second finds the
    // allowance used.
    let r = w
        .post(
            "/v1/interviews",
            &bea_t,
            json!({ "topic": "x", "mode": "text", "language": "en" }),
        )
        .await;
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .post(&format!("/v1/interviews/{id}/start"), &bea_t, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w
        .post(
            &format!("/v1/interviews/{id}/reply?wait=25"),
            &bea_t,
            json!({ "text": "hello" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w
        .post(
            &format!("/v1/interviews/{id}/reply?wait=25"),
            &bea_t,
            json!({ "text": "again" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.text());
    assert!(r.json()["error"].as_str().unwrap().contains("model tokens"));
    let r = w
        .post("/v1/ask", &bea_t, json!({ "question": "anything" }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
}

// ---------------------------------------------------------------- startup

#[tokio::test]
async fn missing_vault_is_a_startup_error_without_a_dev_token() {
    let env = |pairs: Vec<(&'static str, String)>| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.clone())
        }
    };
    let backend = || Backend {
        store: Arc::new(ko_store::MemoryStore::new()),
        registry: Arc::new(ko_control::MemoryRegistry::new()),
        persistent: false,
    };
    let models = || ko_models::ModelSet::offline(Arc::new(ko_models::MockChat::new()));

    // No vault and no dev token: the server does not start, and says which variables.
    let e = assemble(&env(vec![]), backend(), models(), false)
        .await
        .err()
        .expect("must not start");
    assert!(
        e.0.contains("KO_VAULT_DIR") && e.0.contains("KO_MASTER_KEY"),
        "{e}"
    );
    // The same start with a dev token is fine (an in-memory vault, with a warning).
    let a = assemble(&env(vec![]), backend(), models(), true)
        .await
        .unwrap();
    assert!(a.runtime.vault().is_some());

    // A real vault: directory plus key.
    let dir = std::env::temp_dir().join(format!("ko-api-vault-{}", std::process::id()));
    let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
    let vars = vec![
        ("KO_VAULT_DIR", dir.to_string_lossy().into_owned()),
        ("KO_MASTER_KEY", key.clone()),
    ];
    let a = assemble(&env(vars), backend(), models(), false)
        .await
        .unwrap();
    assert!(a.runtime.vault().is_some());
    let _ = std::fs::remove_dir_all(&dir);

    // A key that is not a key is refused without being echoed.
    let vars = vec![
        ("KO_VAULT_DIR", dir.to_string_lossy().into_owned()),
        ("KO_MASTER_KEY", "definitely-not-base64!".to_owned()),
    ];
    let e = assemble(&env(vars), backend(), models(), false)
        .await
        .err()
        .expect("must not start");
    assert!(!e.0.contains("definitely-not-base64"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);

    // A database URL that is not one fails at start, not at the first request.
    let e = assemble(
        &env(vec![("KO_DATABASE_URL", "not a url".to_owned())]),
        backend(),
        models(),
        true,
    )
    .await
    .err()
    .expect("must not start");
    assert!(e.0.contains("KO_DATABASE_URL"), "{e}");
    // Quotas that are not numbers are an error, not unlimited.
    let e = assemble(
        &env(vec![("KO_QUOTA_QUESTIONS_PER_DAY", "many".to_owned())]),
        backend(),
        models(),
        true,
    )
    .await
    .err()
    .expect("must not start");
    assert!(e.0.contains("KO_QUOTA_QUESTIONS_PER_DAY"), "{e}");
    // The purge period: 30 days unless set, and the runtime carries what was set.
    let a = assemble(&env(vec![]), backend(), models(), true)
        .await
        .unwrap();
    assert_eq!(a.runtime.erasure_purge_days(), 30);
    let a = assemble(
        &env(vec![("KO_ERASURE_PURGE_DAYS", "7".to_owned())]),
        backend(),
        models(),
        true,
    )
    .await
    .unwrap();
    assert_eq!(a.runtime.erasure_purge_days(), 7);
    let e = assemble(
        &env(vec![("KO_ERASURE_PURGE_DAYS", "400".to_owned())]),
        backend(),
        models(),
        true,
    )
    .await
    .err()
    .expect("must not start");
    assert!(e.0.contains("KO_ERASURE_PURGE_DAYS"), "{e}");
}

// ---------------------------------------------------------------- queue

#[tokio::test]
async fn enqueue_failure_is_503() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, bea_t) = w.member(&f, "Bea", None, &["member"]).await;

    let r = w.post("/v1/admin/reindex", &bea_t, json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.post("/v1/admin/reindex", &f.admin_token, json!({})).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    assert!(r.json()["job"].is_u64());
    assert_eq!(r.json()["index"], false);

    // The queue goes away: the work is not reported as queued.
    w.queue_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let r = w.post("/v1/admin/reindex", &f.admin_token, json!({})).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.text());
    assert_eq!(r.json()["code"], "queue_unavailable");
    assert!(!r.text().contains("connection refused"));

    // So is finishing an interview, which queues ingest.
    w.queue_down
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let r = w
        .post(
            "/v1/interviews",
            &bea_t,
            json!({ "topic": "x", "mode": "text", "language": "en" }),
        )
        .await;
    let id = r.json()["id"].as_str().unwrap().to_owned();
    w.post(&format!("/v1/interviews/{id}/start"), &bea_t, json!({}))
        .await;
    w.post(
        &format!("/v1/interviews/{id}/reply?wait=25"),
        &bea_t,
        json!({ "text": "Acme pays net 30." }),
    )
    .await;
    w.queue_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let r = w
        .post(
            &format!("/v1/interviews/{id}/complete?wait=25"),
            &bea_t,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.text());
}

// ---------------------------------------------------------------- Slack

fn slack_signature(body: &str, timestamp: i64) -> String {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = Hmac::<Sha256>::new_from_slice(SLACK_SECRET.as_bytes()).unwrap();
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    let bytes = mac.finalize().into_bytes();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("v0={hex}")
}

#[tokio::test]
async fn slack_routes_are_mounted_only_when_configured_and_verify_signatures() {
    let body = json!({ "type": "url_verification", "challenge": "c-123" }).to_string();
    let now = chrono::Utc::now().timestamp();
    let signed = |sig: String| {
        vec![
            ("x-slack-request-timestamp", now.to_string()),
            ("x-slack-signature", sig),
        ]
    };

    // Not configured: the paths do not exist.
    let w = World::new();
    let r = w
        .send(
            axum::http::Method::POST,
            "/slack/events",
            None,
            Some(json!({ "type": "url_verification", "challenge": "c" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // Configured: an unsigned request is refused before its body is read; a signed one works.
    let w = World::with_options(WorldOptions {
        slack: true,
        ..WorldOptions::default()
    });
    for headers in [vec![], signed("v0=00".to_owned())] {
        let extra: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let response = w
            .raw(
                axum::http::Method::POST,
                "/slack/events",
                None,
                Some(serde_json::from_str(&body).unwrap()),
                &extra,
            )
            .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let good = signed(slack_signature(
        &serde_json::from_str::<Value>(&body).unwrap().to_string(),
        now,
    ));
    let extra: Vec<(&str, &str)> = good.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let response = w
        .raw(
            axum::http::Method::POST,
            "/slack/events",
            None,
            Some(serde_json::from_str(&body).unwrap()),
            &extra,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn slack_mapping_routes_decide_who_slack_can_reach() {
    use ko_slack::SlackDirectory;
    let w = vault_world();
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let rival = w.tenant("rival").await;
    let directory = ko_api::ApiSlackDirectory::new(w.rt.clone());

    // Nothing is mapped: Slack reaches nothing.
    assert!(directory.tenant_for_team("T0ACME1").await.is_none());
    assert!(
        directory
            .person_for_user(f.tenant, "U0BEA01")
            .await
            .is_none()
    );

    // Only admins map.
    let r = w
        .put(
            "/v1/settings/slack/team",
            &bea_t,
            json!({ "team": "T0ACME1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .put(
            "/v1/settings/slack/team",
            &f.admin_token,
            json!({ "team": "not valid!" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .put(
            "/v1/settings/slack/team",
            &f.admin_token,
            json!({ "team": "T0ACME1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // A workspace belongs to one tenant.
    let r = w
        .put(
            "/v1/settings/slack/team",
            &rival.admin_token,
            json!({ "team": "T0ACME1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    assert_eq!(directory.tenant_for_team("T0ACME1").await, Some(f.tenant));
    assert!(directory.tenant_for_team("T0OTHER").await.is_none());

    // A user maps to a person of this tenant, not to a stranger or to nobody.
    let uri = "/v1/settings/slack/users/U0BEA01";
    let r = w.put(uri, &f.admin_token, json!({ "person": bea })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w
        .put(
            uri,
            &f.admin_token,
            json!({ "person": ko_kernel::PersonId::new() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .put(uri, &rival.admin_token, json!({ "person": rival.admin }))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        directory.person_for_user(f.tenant, "U0BEA01").await,
        Some(bea)
    );
    assert_eq!(
        directory.person_for_user(rival.tenant, "U0BEA01").await,
        Some(rival.admin),
        "the same Slack user id in another tenant is that tenant's own mapping"
    );
    assert!(
        directory
            .person_for_user(f.tenant, "U0NOBODY")
            .await
            .is_none()
    );

    let r = w.get("/v1/settings/slack", &f.admin_token).await;
    assert_eq!(r.json()["team"], "T0ACME1");
    assert_eq!(r.json()["users"][0]["slack_user"], "U0BEA01");
    assert_eq!(
        w.get("/v1/settings/slack", &bea_t).await.status,
        StatusCode::FORBIDDEN
    );

    let r = w.delete(uri, &f.admin_token).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(
        directory
            .person_for_user(f.tenant, "U0BEA01")
            .await
            .is_none()
    );
    assert_eq!(
        w.delete(uri, &f.admin_token).await.status,
        StatusCode::NOT_FOUND
    );
}

// ---------------------------------------------------------------- withdrawn conflicts

#[tokio::test]
async fn a_conflict_closed_by_erasure_says_a_side_was_withdrawn() {
    let w = vault_world();
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    w.tenant_claim(
        &f,
        bea,
        "Memo alpha: Acme pays net 30.",
        claim("payment_terms", "net30", "Acme pays net 30."),
    )
    .await;
    w.tenant_claim(
        &f,
        bea,
        "Memo beta: Acme pays net 60.",
        claim("payment_terms", "net60", "Acme pays net 60."),
    )
    .await;

    // Open: listed by default, `closed_reason` is null, and the closed list is empty.
    let open = w.get("/v1/conflicts", &f.admin_token).await.json();
    assert_eq!(open["conflicts"].as_array().unwrap().len(), 1, "{open}");
    assert!(open["conflicts"][0]["closed_reason"].is_null());
    let id = open["conflicts"][0]["id"].as_str().unwrap().to_owned();
    let closed = w
        .get("/v1/conflicts?include=closed", &f.admin_token)
        .await
        .json();
    assert!(closed["conflicts"].as_array().unwrap().is_empty());

    // Bea erases one side's source.
    let sources = w.sources(&f).await;
    let first = sources.iter().find(|(_, a)| *a == Some(bea)).unwrap().0;
    let r = w.delete(&format!("/v1/sources/{first}"), &bea_t).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // No longer open; the closed list carries it with the reason, and names nobody.
    let open = w.get("/v1/conflicts", &f.admin_token).await.json();
    assert!(open["conflicts"].as_array().unwrap().is_empty(), "{open}");
    let closed = w
        .get("/v1/conflicts?include=closed", &f.admin_token)
        .await
        .json();
    let list = closed["conflicts"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{closed}");
    assert_eq!(list[0]["id"], id.as_str());
    assert_eq!(list[0]["status"], "dismissed");
    assert_eq!(list[0]["closed_reason"], ko_conflict::WITHDRAWN_REASON);
    // The erased side's text is not shown by the view.
    assert!(!closed.to_string().contains("net 30"), "{closed}");
}

#[tokio::test]
async fn voice_reply_is_queued_like_a_text_reply() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let speech = FakeSpeech::start().await;
    let w = World::with_options(WorldOptions {
        vault: true,
        speech: Some(speech.base_url.clone()),
        manual_worker: true,
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let (bea, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let id = start_voice_interview(&w, &bea_t).await;
    // From here on count what the interviewer model is asked, and by whom.
    let asked: Arc<AtomicUsize> = Arc::default();
    {
        let asked = asked.clone();
        *w.hook.lock().unwrap() = Some(Box::new(move |req| {
            if req.purpose != ko_models::Purpose::Interview {
                return None;
            }
            asked.fetch_add(1, Ordering::SeqCst);
            Some(Ok(
                json!({ "message": "What happened next?", "done": false }),
            ))
        }));
    }
    let before = asked.load(Ordering::SeqCst);

    // The request transcribes and stores; the model is not asked inside it.
    let r = w
        .post_bytes(
            &format!("/v1/interviews/{id}/voice"),
            &bea_t,
            "audio/webm",
            b"some audio".to_vec(),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let body = r.json();
    assert_eq!(
        body["transcript"]["text"],
        "I ran the Acme onboarding in 2019."
    );
    assert_eq!(body["work"]["state"], "queued");
    assert_eq!(body["work"]["pending"], 1);
    assert_eq!(body["interviewer"], Value::Null);
    assert_eq!(body["audio"], Value::Null, "nothing to speak yet");
    assert_eq!(body["replies"], 1);
    assert_eq!(
        body["conversation"][1]["text"],
        "I ran the Acme onboarding in 2019."
    );
    assert_eq!(body["conversation"][1]["speaker"], "interviewee");
    assert_eq!(
        asked.load(Ordering::SeqCst),
        before,
        "model work in the request"
    );
    assert_eq!(speech.synthesis_calls(), 0);
    // The transcript is stored as the person's reply, attributed to them.
    let sources = w.sources(&f).await;
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].1, Some(bea));

    // A worker does the rest, as for a text reply; the question is then on the interview.
    let ran = ko_worker::Worker::new(w.rt.clone())
        .run_until_idle(ts())
        .await;
    assert!(ran >= 1);
    assert_eq!(asked.load(Ordering::SeqCst), before + 1);
    let r = w.get(&format!("/v1/interviews/{id}"), &bea_t).await;
    let body = r.json();
    assert_eq!(body["work"]["state"], "done");
    assert_eq!(body["interviewer"], "What happened next?");

    // `?wait=` is the text route's: with nobody working the queue the request gives up at the
    // time and answers 202, and the reply is stored once.
    let r = w
        .post_bytes(
            &format!("/v1/interviews/{id}/voice?wait=0"),
            &bea_t,
            "audio/webm",
            b"some more audio".to_vec(),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let r = w
        .post_bytes(
            &format!("/v1/interviews/{id}/voice?wait=abc"),
            &bea_t,
            "audio/webm",
            b"x".to_vec(),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    assert_eq!(w.sources(&f).await.len(), 2);
}
