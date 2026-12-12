//! Voice interviews: speech in and out around the interview engine.
//!
//! Privacy rule: audio is never written to the graph, the vault, disk or logs, and is not kept
//! in any struct that outlives a call. Only the transcript (reviewed by the person in the
//! returned turn) becomes a reply source, through the ordinary text path of `Sessions::reply`.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_interview::{InterviewError, Sessions, Turn};
use ko_kernel::{InterviewId, TenantCtx};
use ko_models::{ModelError, ModelSet, SpeechToText, TTS_AUDIO_MIME, TextToSpeech, Transcript};

/// Largest accepted recording (25 MB, the usual provider limit).
pub const MAX_AUDIO_BYTES: usize = 25 * 1024 * 1024;

/// Container types the transcription providers accept (parameters such as `;codecs=opus` are
/// ignored when matching).
pub const SUPPORTED_MIME: &[&str] = &[
    "audio/webm",
    "audio/ogg",
    "audio/mpeg",
    "audio/mp3",
    "audio/mp4",
    "audio/m4a",
    "audio/x-m4a",
    "audio/wav",
    "audio/x-wav",
    "audio/wave",
    "audio/flac",
    "audio/x-flac",
];

#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    #[error(transparent)]
    Interview(#[from] InterviewError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("consent to recording is required for voice interviews")]
    ConsentRequired,
    #[error("no speech-to-text provider is configured")]
    NoSpeechToText,
    #[error("nothing was heard in the recording")]
    NothingHeard,
    #[error("recording is {len} bytes; the limit is {max}")]
    AudioTooLarge { len: usize, max: usize },
    #[error("unsupported audio type `{0}`")]
    UnsupportedMime(String),
}

/// One exchange of a voice interview.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceTurn {
    /// What was heard (empty text for the opening turn). Returned so the person can review it.
    pub transcript: Transcript,
    pub interviewer_text: String,
    /// Synthesised `interviewer_text`; `None` without a TTS provider or when synthesis failed.
    pub interviewer_audio: Option<Vec<u8>>,
    pub audio_mime: &'static str,
    pub done: bool,
}

pub struct VoiceSessions {
    sessions: Sessions,
    stt: Arc<dyn SpeechToText>,
    tts: Option<Arc<dyn TextToSpeech>>,
    models: ModelSet,
}

impl std::fmt::Debug for VoiceSessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceSessions")
            .field("models", &self.models)
            .finish()
    }
}

impl VoiceSessions {
    /// Needs a speech-to-text provider in `models`; text-to-speech is optional.
    pub fn new(sessions: Sessions, models: ModelSet) -> Result<Self, VoiceError> {
        let stt = models.stt.clone().ok_or(VoiceError::NoSpeechToText)?;
        let tts = models.tts.clone();
        Ok(Self {
            sessions,
            stt,
            tts,
            models,
        })
    }

    /// Applies regulated mode to the speech providers (and the rest of the set) through
    /// `ModelSet::validate`; fails with `Model(NotPermitted)` when one is neither self-hosted
    /// nor covered by an agreement.
    pub fn with_regulated(self, regulated: bool) -> Result<Self, VoiceError> {
        self.models.validate(regulated)?;
        Ok(self)
    }

    async fn speak(&self, text: &str, language: &str) -> Option<Vec<u8>> {
        let tts = self.tts.as_ref()?;
        match tts.synthesize(text, language).await {
            Ok(audio) => Some(audio),
            Err(e) => {
                // The error never carries audio or keys; the turn still succeeds as text.
                tracing::warn!(error = %e, "speech synthesis failed; returning text only");
                None
            }
        }
    }

    /// Starts a voice interview. Consent is mandatory whatever the interview's mode.
    pub async fn start(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        consent: bool,
        now: DateTime<Utc>,
    ) -> Result<VoiceTurn, VoiceError> {
        if !consent {
            return Err(VoiceError::ConsentRequired);
        }
        let turn = self.sessions.start(ctx, interview, true, now).await?;
        Ok(self.finish(turn, empty_transcript()).await)
    }

    /// One spoken reply: transcribe, store the transcript as the reply source, get the next
    /// question, synthesise it. The audio bytes are dropped when this returns.
    pub async fn reply(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        audio: &[u8],
        mime: &str,
        confidential: bool,
        now: DateTime<Utc>,
    ) -> Result<VoiceTurn, VoiceError> {
        if audio.is_empty() {
            return Err(VoiceError::NothingHeard);
        }
        if audio.len() > MAX_AUDIO_BYTES {
            return Err(VoiceError::AudioTooLarge {
                len: audio.len(),
                max: MAX_AUDIO_BYTES,
            });
        }
        let base = mime.split(';').next().unwrap_or("").trim().to_lowercase();
        if !SUPPORTED_MIME.contains(&base.as_str()) {
            return Err(VoiceError::UnsupportedMime(base));
        }
        let mut transcript = self.stt.transcribe(audio, mime, None).await?;
        transcript.text = transcript.text.trim().to_owned();
        if transcript.text.is_empty() {
            return Err(VoiceError::NothingHeard);
        }
        let turn = self
            .sessions
            .reply(
                ctx,
                interview,
                &transcript.text,
                &transcript.language,
                confidential,
                now,
            )
            .await?;
        Ok(self.finish(turn, transcript).await)
    }

    async fn finish(&self, turn: Turn, transcript: Transcript) -> VoiceTurn {
        let interviewer_audio = self.speak(&turn.interviewer, &transcript.language).await;
        VoiceTurn {
            transcript,
            interviewer_text: turn.interviewer,
            interviewer_audio,
            audio_mime: TTS_AUDIO_MIME,
            done: turn.done,
        }
    }
}

fn empty_transcript() -> Transcript {
    Transcript {
        text: String::new(),
        language: "und".to_owned(),
        segments: Vec::new(),
    }
}
