//! `POST /v1/speech/transcribe` (spec 0213): words spoken into the composer or an interview answer
//! box, turned into text for the person to read, fix and send. Nothing is stored: not the audio,
//! not the transcript.
//!
//! The checks run in the interview voice route's order, so a refused request never reaches a
//! provider: signed in, an accepted audio type, the declared length, the workspace quota
//! (`Use::ModelCall`), a speech provider set, the regulated-workspace check; only then is the
//! body read, bounded by `MAX_AUDIO_BYTES`.
//!
//! Also here: `KO_STT_LOCAL_MODEL`, the path of a whisper.cpp ggml model that turns on
//! speech-to-text inside this process (crate `ko-stt-local`, cargo feature `local-stt`). It takes
//! precedence over `KO_STT_BASE_URL`. The model is loaded on a thread of its own once the server
//! is listening (the start mark "listening"), so a wake does not wait for it; a transcription
//! that comes first waits for the load.

use std::sync::Arc;

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use ko_models::{ModelError, SpeechToText};
use ko_voice::{MAX_AUDIO_BYTES, SUPPORTED_MIME};
use serde_json::{Value, json};

use crate::ApiState;
use crate::auth::Authed;
use crate::error::ApiError;
use crate::quota::{self, Use};

/// The most text one transcription may return (about two hours of speech).
const MAX_TRANSCRIPT_BYTES: usize = 128 * 1024;

fn base_mime(raw: &str) -> String {
    raw.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn unsupported() -> ApiError {
    ApiError::new(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_audio",
        "this audio type is not supported",
    )
}

fn too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "audio_too_large",
        format!(
            "the recording is larger than {} MB",
            MAX_AUDIO_BYTES / (1024 * 1024)
        ),
    )
}

fn nothing_heard() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "nothing_heard",
        "nothing was heard in the recording",
    )
}

fn no_speech() -> ApiError {
    ApiError::new(
        StatusCode::NOT_IMPLEMENTED,
        "voice_unavailable",
        "voice isn't set up for this workspace yet",
    )
}

/// A provider's error as the answer: the audio's own problems keep their meaning, the rest is
/// "the speech provider failed" (logged, never with audio).
fn provider_error(e: ModelError) -> ApiError {
    match e {
        ModelError::NotPermitted(_) => ApiError::new(
            StatusCode::FORBIDDEN,
            "not_permitted_in_regulated_mode",
            "the speech provider of this server is not allowed for a regulated workspace",
        ),
        ModelError::Status { status: 415, .. } => unsupported(),
        ModelError::Status { status: 422, .. } => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unreadable_audio",
            "the recording could not be read",
        ),
        // More sound than is read at once (spec 0216).
        ModelError::Status { status: 413, .. } => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "recording_too_long",
            "the recording is too long; record a shorter one",
        ),
        ModelError::Status { status: 503, .. } => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "speech_busy",
            "speech-to-text is starting or busy; try again in a moment",
        ),
        ModelError::Status { status: 504, .. } => ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "speech_timeout",
            "the recording took too long to read",
        ),
        other => {
            tracing::error!(error = %other, "speech provider error");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "speech_unavailable",
                "the speech provider failed",
            )
        }
    }
}

/// `POST /v1/speech/transcribe`: the body is the recording (`Content-Type: audio/...`, at most
/// 25 MB). Answers `{text, language}`. Nothing is stored.
pub async fn transcribe(
    State(state): State<ApiState>,
    auth: Authed,
    axum::Extension(extras): axum::Extension<Arc<crate::ApiExtras>>,
    request: Request<Body>,
) -> Result<Json<Value>, ApiError> {
    // 1. Signed in (the extractor), and not erased.
    auth.refuse_if_erased().await?;
    // 2. The audio's type, and its size as far as the request says (checked again on the bytes
    //    that were actually read).
    let mime = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .unwrap_or_default();
    if !SUPPORTED_MIME.contains(&base_mime(&mime).as_str()) {
        return Err(unsupported());
    }
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > MAX_AUDIO_BYTES) {
        return Err(too_large());
    }
    // 3. The workspace's limits, then whether speech is configured at all, and whether this
    //    workspace may use the provider it has.
    quota::enforce(&state, &extras, &auth, Use::ModelCall).await?;
    let Some(stt) = auth.rt.models.stt.clone() else {
        return Err(no_speech());
    };
    auth.rt
        .models
        .validate(auth.rt.tenant.regulated)
        .map_err(provider_error)?;
    // 4. Only now is the body read (still bounded), and then handed to the provider.
    let audio = to_bytes(request.into_body(), MAX_AUDIO_BYTES)
        .await
        .map_err(|_| too_large())?;
    if audio.is_empty() {
        return Err(nothing_heard());
    }
    let transcript = stt
        .transcribe(&audio, &mime, None)
        .await
        .map_err(provider_error)?;
    drop(audio);
    let text = transcript.text.trim();
    if text.is_empty() {
        return Err(nothing_heard());
    }
    if text.len() > MAX_TRANSCRIPT_BYTES {
        return Err(ApiError::bad_request("the transcript is too long"));
    }
    Ok(Json(
        json!({ "text": text, "language": transcript.language }),
    ))
}

/// Whether this process's server is listening (its start reached the mark "listening").
#[cfg(feature = "local-stt")]
fn server_listening() -> bool {
    crate::startup::report()
        .get("steps")
        .and_then(Value::as_array)
        .is_some_and(|steps| {
            steps
                .iter()
                .any(|s| s.get("step").and_then(Value::as_str) == Some("listening"))
        })
}

/// The in-process provider for `KO_STT_LOCAL_MODEL`, or `None` (logged) when it cannot be used:
/// the file is missing, or this server was built without the `local-stt` feature. `None` leaves
/// `KO_STT_BASE_URL` (if set) in charge; the server still starts, without local speech.
pub(crate) fn local_stt(path: &str) -> Option<Arc<dyn SpeechToText>> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    #[cfg(feature = "local-stt")]
    {
        if !std::path::Path::new(path).is_file() {
            tracing::error!(
                "KO_STT_LOCAL_MODEL names no file; speech-to-text inside the server is off"
            );
            return None;
        }
        let stt = ko_stt_local::LocalStt::new(path);
        tracing::info!(
            model = %stt.model_path().file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
            threads = stt.threads(),
            ffmpeg = stt.has_ffmpeg(),
            "speech-to-text inside the server (whisper.cpp); the model loads once the server listens"
        );
        // Polled, so the start is not made to wait: once the full server listens (or after two
        // minutes regardless, or at the first transcription).
        stt.load_when(
            server_listening,
            std::time::Duration::from_millis(100),
            std::time::Duration::from_secs(120),
        );
        Some(Arc::new(stt))
    }
    #[cfg(not(feature = "local-stt"))]
    {
        tracing::warn!(
            "KO_STT_LOCAL_MODEL is set, but this server was built without the `local-stt` \
             feature; speech-to-text inside the server is off"
        );
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A model path that names no file leaves speech to `KO_STT_BASE_URL` (or off), with or
    /// without the `local-stt` feature; so does an empty one.
    #[test]
    fn a_missing_local_model_is_no_provider() {
        assert!(local_stt("").is_none());
        assert!(local_stt("   ").is_none());
        assert!(local_stt("/nonexistent/ggml-base.en-q5_1.bin").is_none());
    }

    #[test]
    fn mime_parameters_and_case_are_ignored() {
        assert_eq!(base_mime("Audio/WAV; codecs=1"), "audio/wav");
        assert_eq!(base_mime(""), "");
    }
}
