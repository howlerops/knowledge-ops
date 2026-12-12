#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 0213: `POST /v1/speech/transcribe`, speech into the composer. The checks run in order
//! (signed in, audio type, size, quota, a provider set, the regulated-workspace rule) and a
//! refused request never reaches the provider. Nothing is stored: not the audio, not the text.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use ko_api::Quotas;

const URI: &str = "/v1/speech/transcribe";

async fn speech_world(options: WorldOptions) -> (World, FakeSpeech) {
    let speech = FakeSpeech::start().await;
    let w = World::with_options(WorldOptions {
        vault: true,
        speech: Some(speech.base_url.clone()),
        ..options
    });
    (w, speech)
}

#[tokio::test]
async fn speech_route_checks_in_order() {
    let (w, speech) = speech_world(WorldOptions::default()).await;
    let f = w.tenant("acme").await;
    let (_, bea_t) = w.member(&f, "Bea", None, &["member"]).await;

    // 1. Signed in.
    let r = w.send(Method::POST, URI, None, None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text());
    let r = w
        .post_bytes(URI, "nobody", "audio/wav", b"RIFF".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text());

    // 2. An accepted audio type.
    for ct in [
        "application/json",
        "text/plain",
        "audio/x-unknown",
        "video/mp4",
        "",
    ] {
        let r = w.post_bytes(URI, &bea_t, ct, b"abc".to_vec()).await;
        assert_eq!(
            r.status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{ct}: {}",
            r.text()
        );
        assert_eq!(r.json()["code"], "unsupported_audio");
    }

    // 3. At most 25 MB: one byte over is refused, however it is declared.
    let big = vec![0u8; ko_voice::MAX_AUDIO_BYTES + 1];
    let r = w.post_bytes(URI, &bea_t, "audio/webm", big).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.text());
    assert_eq!(r.json()["code"], "audio_too_large");

    // An empty recording is nothing heard, and never sent.
    let r = w.post_bytes(URI, &bea_t, "audio/wav", Vec::new()).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    assert_eq!(r.json()["code"], "nothing_heard");
    assert_eq!(
        speech.transcription_calls(),
        0,
        "a refused request was sent"
    );

    // The happy path: text and language, with parameters on the type.
    let r = w
        .post_bytes(URI, &bea_t, "audio/webm;codecs=opus", b"abc".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let body = r.json();
    assert_eq!(body["text"], "I ran the Acme onboarding in 2019.");
    assert_eq!(body["language"], "en");
    assert_eq!(speech.transcription_calls(), 1);
    let r = w
        .post_bytes(URI, &f.admin_token, "audio/wav", b"RIFFabc".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(speech.transcription_calls(), 2);

    // Silence from the provider is nothing heard.
    speech.set_transcript("   ");
    let r = w
        .post_bytes(URI, &bea_t, "audio/webm", b"abc".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    assert_eq!(r.json()["code"], "nothing_heard");
    assert_eq!(speech.transcription_calls(), 3);

    // 4. The workspace quota: a used token allowance refuses before the provider.
    let (q, qspeech) = speech_world(WorldOptions {
        quotas: Quotas {
            questions_per_day: None,
            tokens_per_day: Some(0),
            storage_bytes: None,
        },
        ..WorldOptions::default()
    })
    .await;
    let qf = q.tenant("acme").await;
    let r = q
        .post_bytes(URI, &qf.admin_token, "audio/webm", b"abc".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.text());
    assert_eq!(r.json()["code"], "quota_exceeded");
    // The type is checked before the quota.
    let r = q
        .post_bytes(URI, &qf.admin_token, "text/plain", b"abc".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.text());
    assert_eq!(qspeech.transcription_calls(), 0);

    // 5. No speech provider: the server says so.
    let plain = World::new();
    let pf = plain.tenant("acme").await;
    let r = plain
        .post_bytes(URI, &pf.admin_token, "audio/webm", b"abc".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::NOT_IMPLEMENTED, "{}", r.text());
    assert_eq!(r.json()["code"], "voice_unavailable");

    // 6. A regulated workspace may use a self-hosted provider, never a vendor's.
    let (sh, sh_speech) = speech_world(WorldOptions::default()).await;
    let rf = sh.regulated_tenant("bank").await;
    let r = sh
        .post_bytes(URI, &rf.admin_token, "audio/webm", b"abc".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(sh_speech.transcription_calls(), 1);

    let (v, vspeech) = speech_world(WorldOptions {
        speech_vendor: true,
        ..WorldOptions::default()
    })
    .await;
    let vf = v.regulated_tenant("bank").await;
    let r = v
        .post_bytes(URI, &vf.admin_token, "audio/webm", b"abc".to_vec())
        .await;
    // The tenant runtime itself refuses to load a regulated workspace whose server models
    // include a vendor (`ModelSet::validate` in the worker runtime), so the request fails before
    // the route's own check (403 `not_permitted_in_regulated_mode`, kept as a second guard).
    // Either way the recording never reaches the vendor.
    assert_ne!(r.status, StatusCode::OK, "{}", r.text());
    assert!(
        r.status == StatusCode::FORBIDDEN || r.status == StatusCode::BAD_GATEWAY,
        "{}: {}",
        r.status,
        r.text()
    );
    assert_eq!(vspeech.transcription_calls(), 0);
    // The same vendor is fine for an ordinary workspace on that server.
    let of = v.tenant("acme").await;
    let r = v
        .post_bytes(URI, &of.admin_token, "audio/webm", b"abc".to_vec())
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(vspeech.transcription_calls(), 1);
}

#[tokio::test]
async fn speech_route_stores_nothing() {
    let (w, speech) = speech_world(WorldOptions::default()).await;
    let f = w.tenant("acme").await;
    let (_, bea_t) = w.member(&f, "Bea", None, &["member"]).await;
    let sources_before = w.sources(&f).await;
    let files_before = w.get("/v1/files", &bea_t).await.text();

    let marker = "AUDIOMARKER-7d02";
    let spoken = "TRANSCRIPTMARKER-91ab is what I said";
    speech.set_transcript(spoken);
    let mut audio = marker.as_bytes().to_vec();
    audio.extend(std::iter::repeat_n(3u8, 4096));
    let r = w.post_bytes(URI, &bea_t, "audio/ogg", audio.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["text"], spoken);
    assert!(speech.last_upload_len() >= audio.len());

    // Neither the audio nor the words are anywhere: no source, no history, no file.
    assert_eq!(w.sources(&f).await, sources_before);
    assert!(!w.history_contains(&f, marker).await);
    assert!(!w.history_contains(&f, "TRANSCRIPTMARKER-91ab").await);
    assert_eq!(w.get("/v1/files", &bea_t).await.text(), files_before);
    assert!(
        !w.get("/v1/threads", &bea_t)
            .await
            .text()
            .contains("TRANSCRIPTMARKER")
    );
}
