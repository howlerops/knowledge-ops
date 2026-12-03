#![allow(clippy::unwrap_used)]
use ko_models::*;
use serde_json::json;
use std::sync::Arc;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "sk-speech-secret-1";

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test]
async fn stt_request_shape_and_language() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .and(header("authorization", format!("Bearer {KEY}").as_str()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"text": " hallo welt ", "language": "german"})),
        )
        .mount(&server)
        .await;
    let stt = OpenAiCompatStt::new(server.uri(), Some(KEY.into()), "whisper-1");
    let t = stt
        .transcribe(b"RIFFfakeaudio", "audio/webm;codecs=opus", Some("de"))
        .await
        .unwrap();
    assert_eq!(t.text, "hallo welt");
    assert_eq!(t.language, "de");

    let req = &server.received_requests().await.unwrap()[0];
    let ct = req.headers.get("content-type").unwrap().to_str().unwrap();
    assert!(ct.starts_with("multipart/form-data; boundary="), "{ct}");
    let body = &req.body;
    for needle in [
        &b"name=\"file\"; filename=\"audio.webm\""[..],
        b"Content-Type: audio/webm",
        b"RIFFfakeaudio",
        b"name=\"model\"",
        b"whisper-1",
        b"name=\"language\"",
        b"name=\"response_format\"",
        b"verbose_json",
    ] {
        assert!(
            contains(body, needle),
            "missing {:?}",
            String::from_utf8_lossy(needle)
        );
    }
}

#[tokio::test]
async fn stt_without_key_or_hint_sends_neither() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text": "hi"})))
        .mount(&server)
        .await;
    let stt = OpenAiCompatStt::new(server.uri(), None, "m").self_hosted(true);
    assert!(stt.info().self_hosted);
    let t = stt.transcribe(b"x", "audio/wav", None).await.unwrap();
    // No language in the reply and no hint: undetermined.
    assert_eq!(t.language, "und");
    let req = &server.received_requests().await.unwrap()[0];
    assert!(req.headers.get("authorization").is_none());
    assert!(!contains(&req.body, b"name=\"language\""));
}

#[tokio::test]
async fn stt_versioned_base_and_bad_replies() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v4/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"nope": 1})))
        .mount(&server)
        .await;
    let stt = OpenAiCompatStt::new(format!("{}/api/v4", server.uri()), None, "m");
    let e = stt.transcribe(b"x", "audio/wav", None).await.unwrap_err();
    assert!(matches!(e, ModelError::InvalidResponse(_)), "{e:?}");
}

#[tokio::test]
async fn tts_request_shape() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/audio/speech"))
        .and(header("authorization", format!("Bearer {KEY}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1u8, 2, 3, 255]))
        .mount(&server)
        .await;
    let tts = OpenAiCompatTts::new(server.uri(), Some(KEY.into()), "tts-1").with_voice("nova");
    let audio = tts.synthesize("Hello there", "en").await.unwrap();
    assert_eq!(audio, vec![1u8, 2, 3, 255]);
    let b: serde_json::Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(
        b,
        json!({"model":"tts-1","voice":"nova","input":"Hello there","response_format":"mp3"})
    );

    let server2 = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![9u8]))
        .mount(&server2)
        .await;
    let tts2 = OpenAiCompatTts::new(server2.uri(), None, "tts-1");
    tts2.synthesize("x", "en").await.unwrap();
    let req = &server2.received_requests().await.unwrap()[0];
    assert!(req.headers.get("authorization").is_none());
}

#[tokio::test]
async fn speech_secrets_are_redacted() {
    let stt = OpenAiCompatStt::new("http://x", Some(KEY.into()), "m");
    let tts = OpenAiCompatTts::new("http://x", Some(KEY.into()), "m");
    for d in [
        format!("{stt:?}"),
        format!("{tts:?}"),
        format!("{stt:#?}"),
        format!("{tts:#?}"),
    ] {
        assert!(!d.contains(KEY), "{d}");
        assert!(d.contains("<redacted>"));
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_string(format!("bad key {KEY}")))
        .mount(&server)
        .await;
    let stt = OpenAiCompatStt::new(server.uri(), Some(KEY.into()), "m");
    let e = stt.transcribe(b"x", "audio/wav", None).await.unwrap_err();
    assert!(matches!(e, ModelError::Status { status: 401, .. }));
    assert!(!format!("{e} {e:?}").contains(KEY));
    let tts = OpenAiCompatTts::new(server.uri(), Some(KEY.into()), "m");
    let e = tts.synthesize("x", "en").await.unwrap_err();
    assert!(matches!(e, ModelError::Status { status: 401, .. }));
    assert!(!format!("{e} {e:?}").contains(KEY));

    let stt = OpenAiCompatStt::new("http://127.0.0.1:1", Some(KEY.into()), "m");
    let e = stt.transcribe(b"x", "audio/wav", None).await.unwrap_err();
    assert!(matches!(e, ModelError::Http(_)));
    assert!(!format!("{e} {e:?}").contains(KEY));
}

#[tokio::test]
async fn mocks_script_and_do_not_keep_audio() {
    let stt = MockStt::new();
    stt.push_transcript("one", "en").push_error("down");
    let t = stt
        .transcribe(b"abcd", "audio/wav", Some("en"))
        .await
        .unwrap();
    assert_eq!(t.text, "one");
    assert!(stt.transcribe(b"x", "audio/wav", None).await.is_err());
    assert!(stt.transcribe(b"x", "audio/wav", None).await.is_err()); // empty queue
    let calls = stt.calls();
    assert_eq!(calls[0].audio_len, 4);
    assert_eq!(calls[0].language_hint.as_deref(), Some("en"));
    assert!(!format!("{stt:?}").contains("abcd"));

    let tts = MockTts::new();
    tts.push_audio(vec![7u8]).push_error("boom");
    assert_eq!(tts.synthesize("a", "en").await.unwrap(), vec![7u8]);
    assert!(tts.synthesize("b", "de").await.is_err());
    assert_eq!(
        tts.requests(),
        vec![("a".into(), "en".into()), ("b".into(), "de".into())]
    );
}

#[test]
fn regulated_mode_covers_speech_providers() {
    let chat = Arc::new(MockChat::new());
    let mut set = ModelSet::offline(chat);
    set.stt = Some(Arc::new(
        OpenAiCompatStt::new("http://x", None, "m").covered_by_agreement(true),
    ));
    set.tts = Some(Arc::new(MockTts::new()));
    assert!(set.validate(true).is_ok());
    set.tts = Some(Arc::new(OpenAiCompatTts::new("http://x", None, "m")));
    let e = set.validate(true).unwrap_err();
    assert!(matches!(e, ModelError::NotPermitted(m) if m.contains("tts")));
    assert!(set.validate(false).is_ok());
    set.tts = None;
    set.stt = Some(Arc::new(OpenAiCompatStt::new("http://x", None, "m")));
    let e = set.validate(true).unwrap_err();
    assert!(matches!(e, ModelError::NotPermitted(m) if m.contains("stt")));
}

fn format_of(req: &wiremock::Request) -> &'static str {
    let b = String::from_utf8_lossy(&req.body);
    if b.contains("verbose_json") {
        "verbose_json"
    } else {
        "json"
    }
}

#[tokio::test]
async fn auto_format_falls_back_to_json_once_and_remembers() {
    let server = MockServer::start().await;
    // Registered first = checked first only for matching; use a body matcher via priority.
    Mock::given(method("POST"))
        .and(wiremock::matchers::body_string_contains("verbose_json"))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            "response_format 'verbose_json' is not compatible with model 'x'. Use 'json' or 'text' instead.",
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text": "hello"})))
        .mount(&server)
        .await;
    let stt = OpenAiCompatStt::new(server.uri(), None, "gpt-4o-transcribe");
    let t = stt.transcribe(b"x", "audio/wav", Some("en")).await.unwrap();
    assert_eq!((t.text.as_str(), t.language.as_str()), ("hello", "en"));
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(format_of(&reqs[0]), "verbose_json");
    assert_eq!(format_of(&reqs[1]), "json");

    let t = stt.transcribe(b"x", "audio/wav", None).await.unwrap();
    assert_eq!(t.language, "und");
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 3);
    assert_eq!(format_of(&reqs[2]), "json");
}

#[tokio::test]
async fn auto_format_other_400_is_an_error_without_retry() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_string("audio too short"))
        .mount(&server)
        .await;
    let stt = OpenAiCompatStt::new(server.uri(), None, "m");
    let e = stt.transcribe(b"x", "audio/wav", None).await.unwrap_err();
    assert!(matches!(e, ModelError::Status { status: 400, .. }));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn explicit_formats_are_respected() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"text": "hi", "language": "english"})),
        )
        .mount(&server)
        .await;
    let json_only = OpenAiCompatStt::new(server.uri(), None, "m").response_format(SttFormat::Json);
    let t = json_only.transcribe(b"x", "audio/wav", None).await.unwrap();
    // A provider-supplied language name is still mapped.
    assert_eq!(t.language, "en");
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(format_of(&reqs[0]), "json");
    assert!(!String::from_utf8_lossy(&reqs[0].body).contains("verbose_json"));

    let verbose =
        OpenAiCompatStt::new(server.uri(), None, "m").response_format(SttFormat::VerboseJson);
    verbose.transcribe(b"x", "audio/wav", None).await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(format_of(&reqs[1]), "verbose_json");
}
