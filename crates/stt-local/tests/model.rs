//! ko-stt-local against a real whisper.cpp model. Runs only when `KO_TEST_WHISPER_MODEL` names a ggml
//! model file (it prints SKIPPED otherwise, like the database tests); `KO_TEST_WHISPER_AUDIO` may name
//! a WAV of speech (the whisper.cpp repository's `samples/jfk.wav`) whose words are then checked.
#![cfg(feature = "whisper")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use ko_models::{ModelError, SpeechToText};
use ko_stt_local::LocalStt;

fn wav16(rate: u32, samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}

#[tokio::test]
async fn a_missing_model_fails_plainly_and_does_not_hang() {
    let stt = LocalStt::new("/nonexistent/ggml-model.bin").with_load_wait(Duration::from_secs(30));
    let err = stt
        .transcribe(&wav16(16_000, &[0; 16_000]), "audio/wav", None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ModelError::Http(ref m) if m.contains("could not be loaded")),
        "{err:?}"
    );
    assert!(!stt.is_loaded());
    let info = stt.info();
    assert!(info.self_hosted);
    assert_eq!(info.model, "ggml-model.bin");
}

#[tokio::test]
async fn other_containers_without_ffmpeg_are_unsupported() {
    let stt = LocalStt::new("/nonexistent/ggml-model.bin").with_ffmpeg(None);
    let err = stt
        .transcribe(b"\x1aE\xdf\xa3 webm", "audio/webm;codecs=opus", None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ModelError::Status { status: 415, .. }),
        "{err:?}"
    );
    // The audio was refused before the model was asked for: no load started.
    assert!(!stt.is_loaded());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transcribes_with_a_real_model() {
    let Ok(model) = std::env::var("KO_TEST_WHISPER_MODEL") else {
        println!("SKIPPED: set KO_TEST_WHISPER_MODEL to a ggml model file to run this test");
        return;
    };
    let stt = LocalStt::new(&model);
    let started = Instant::now();
    stt.ready().await.expect("the model loads");
    println!("model loaded in {} ms", started.elapsed().as_millis());
    assert!(stt.is_loaded());

    // Silence: no words, and whisper's "[BLANK_AUDIO]" is not passed on as words.
    let silence = stt
        .transcribe(&wav16(16_000, &vec![0; 32_000]), "audio/wav", None)
        .await
        .expect("silence transcribes");
    assert!(
        silence.text.split_whitespace().count() <= 2,
        "silence heard as {:?}",
        silence.text
    );

    let Ok(audio) = std::env::var("KO_TEST_WHISPER_AUDIO") else {
        println!("KO_TEST_WHISPER_AUDIO unset: the words of a real recording were not checked");
        return;
    };
    let bytes = std::fs::read(&audio).expect("the audio file reads");
    let started = Instant::now();
    let t = stt
        .transcribe(&bytes, "audio/wav", None)
        .await
        .expect("speech transcribes");
    println!(
        "transcribed in {} ms: {:?}",
        started.elapsed().as_millis(),
        t.text
    );
    assert_eq!(t.language, "en");
    let lower = t.text.to_lowercase();
    assert!(lower.contains("fellow americans"), "{:?}", t.text);
    assert!(lower.contains("your country"), "{:?}", t.text);
    assert!(!t.segments.is_empty());
    let mut last = 0;
    for s in &t.segments {
        assert!(
            s.start_ms >= last && s.end_ms >= s.start_ms,
            "{:?}",
            t.segments
        );
        last = s.start_ms;
        assert!(!s.text.is_empty());
    }
    // jfk.wav is 11 s long: the last segment ends near it.
    let end = t.segments.last().map_or(0, |s| s.end_ms);
    assert!((9_000..=12_000).contains(&end), "ends at {end} ms");
}
