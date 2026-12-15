//! Speech-to-text inside the server (spec 0213): whisper.cpp through `whisper-rs`, on a ggml model
//! file bundled in the server image. No audio leaves the process and nothing is written to disk.
//!
//! - The model is loaded on a thread of its own, never on the path of a start: the server calls
//!   [`LocalStt::load_when`] with a check for "the server is listening", so a wake is not made
//!   longer by it. A transcription that arrives first starts the load itself and waits for it,
//!   at most [`LocalStt::with_load_wait`] (60 s by default).
//! - One transcription runs at a time ([`gate::SpeechGate`]); it uses every core the process may
//!   use. Live speech (a person at the microphone) goes before file work, which reads long sound
//!   in windows and gives the gate up between them (spec 0216).
//! - Each recording has a time limit proportional to its length with a ceiling
//!   ([`limits::TimeLimit`]), and no more than a set length of sound is decoded at once (413).
//! - Audio: WAV is read in this crate; other containers are decoded by `ffmpeg` through pipes
//!   ([`audio`]). Without `ffmpeg` they are refused as unsupported (`Status { 415 }`).
//!
//! The whisper.cpp part is behind the `whisper` feature, so a default workspace build does not
//! compile the C++ library; without it the crate holds [`audio`] only.
//!
//! Errors are [`ko_models::ModelError`]s. Those that are about the audio, not the provider, use
//! `Status` with an HTTP code the routes understand: 415 (a container this server cannot read),
//! 413 (more sound than is decoded at once), 422 (audio that does not decode), 503 (the model is
//! not loaded yet, or busy past the wait), 504 (decoding or transcribing took too long).

pub mod audio;
pub mod gate;
pub mod limits;

#[cfg(feature = "whisper")]
mod local;

#[cfg(feature = "whisper")]
pub use local::LocalStt;

use ko_models::ModelError;

/// An [`audio::AudioError`] as the error a speech provider returns.
pub fn audio_error(e: audio::AudioError) -> ModelError {
    use audio::AudioError as A;
    let status = match &e {
        A::NoDecoder(_) | A::UnsupportedWav(_) => 415,
        A::NotWav | A::Malformed(_) | A::Decoder(_) => 422,
        A::TooLong(_) => 413,
        A::TimedOut(_) => 504,
    };
    ModelError::Status {
        status,
        body: e.to_string(),
    }
}

/// Whisper's marks for audio without speech, which are not words the person said.
pub fn is_non_speech(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    let inner = match (t.chars().next(), t.chars().last()) {
        (Some('['), Some(']')) | (Some('('), Some(')')) | (Some('*'), Some('*')) => {
            &t[1..t.len() - 1]
        }
        _ => return false,
    };
    let inner = inner.trim().to_ascii_lowercase();
    // A bracketed note: "[BLANK_AUDIO]", "(silence)", "[ Music ]", "*sigh*" and the like.
    !inner.is_empty() && inner.len() <= 40 && !inner.contains(['[', ']', '(', ')'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bracketed_notes_are_not_speech() {
        for t in [
            "[BLANK_AUDIO]",
            " (silence) ",
            "[ Music ]",
            "*sigh*",
            "",
            "   ",
        ] {
            assert!(is_non_speech(t), "{t:?}");
        }
        for t in [
            "And so my fellow Americans",
            "[1] is a citation",
            "Hello (world)",
        ] {
            assert!(!is_non_speech(t), "{t:?}");
        }
    }

    #[test]
    fn audio_errors_carry_http_codes() {
        let e = audio_error(audio::AudioError::NoDecoder("audio/ogg".into()));
        assert!(matches!(e, ModelError::Status { status: 415, .. }));
        let e = audio_error(audio::AudioError::Malformed("x".into()));
        assert!(matches!(e, ModelError::Status { status: 422, .. }));
        let e = audio_error(audio::AudioError::TooLong(std::time::Duration::from_secs(
            60,
        )));
        assert!(matches!(e, ModelError::Status { status: 413, .. }));
    }
}
