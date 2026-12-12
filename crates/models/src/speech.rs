//! Speech providers: OpenAI-compatible speech-to-text and text-to-speech, plus scripted mocks.
//!
//! **Verification status.** Text-to-speech and both transcription shapes (`verbose_json` and
//! `json`) were verified against the live OpenAI API on 2026-12-03 for the models
//! `gpt-4o-mini-tts`, `whisper-1` and `gpt-4o-transcribe`. Other providers remain unverified
//! and are only exercised against an in-process fake.
//!
//! - `POST {base}/v1/audio/transcriptions`, `multipart/form-data` with the fields `file`
//!   (with filename and content type), `model`, optional `language` and `response_format`.
//!   `verbose_json` returns `{text, language}`; `json` returns `{text}` only (no detected
//!   language), and some models (`gpt-4o-transcribe`) reject `verbose_json` with a 400. The
//!   default `SttFormat::Auto` tries `verbose_json`, and on such a 400 retries once with `json`
//!   and remembers that for later calls on the same instance.
//! - `POST {base}/v1/audio/speech` with JSON `{model, voice, input, response_format}`; the
//!   reply body is the audio bytes (`mp3`, MIME `audio/mpeg`).
//!
//! The base URL is joined like the chat provider's (a base that already ends in a version
//! segment does not get `/v1` again). Audio is only ever held for the duration of a call: no
//! struct here keeps audio bytes (the mocks record lengths, not content), and nothing is logged.

use crate::http;
use crate::{ModelError, ProviderInfo, SpeechToText, TextToSpeech, Transcript};
use async_trait::async_trait;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// MIME type of the audio the TTS provider returns.
pub const TTS_AUDIO_MIME: &str = "audio/mpeg";

fn redact(text: &str, secret: Option<&str>) -> String {
    match secret {
        Some(s) if !s.is_empty() => text.replace(s, "[redacted]"),
        _ => text.to_string(),
    }
}

/// Map a MIME type to a file name the provider can sniff the container from.
fn file_name_for(mime: &str) -> &'static str {
    match mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "audio/webm" => "audio.webm",
        "audio/ogg" => "audio.ogg",
        "audio/mpeg" | "audio/mp3" => "audio.mp3",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "audio.m4a",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "audio.wav",
        "audio/flac" | "audio/x-flac" => "audio.flac",
        _ => "audio.bin",
    }
}

/// Providers following the OpenAI shape return language names ("english"); the graph wants
/// BCP 47 tags. Codes pass through lowercased; known names are mapped; others pass unchanged.
fn normalise_language(raw: &str) -> String {
    let l = raw.trim().to_ascii_lowercase();
    let code = match l.as_str() {
        "english" => "en",
        "german" => "de",
        "french" => "fr",
        "spanish" => "es",
        "italian" => "it",
        "portuguese" => "pt",
        "dutch" => "nl",
        "swedish" => "sv",
        "danish" => "da",
        "norwegian" => "no",
        "finnish" => "fi",
        "polish" => "pl",
        "czech" => "cs",
        "turkish" => "tr",
        "russian" => "ru",
        "ukrainian" => "uk",
        "arabic" => "ar",
        "hebrew" => "he",
        "hindi" => "hi",
        "japanese" => "ja",
        "korean" => "ko",
        "chinese" => "zh",
        "indonesian" => "id",
        "vietnamese" => "vi",
        "thai" => "th",
        "greek" => "el",
        _ => return l,
    };
    code.to_owned()
}

/// Which `response_format` the transcription provider is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SttFormat {
    /// `verbose_json` first (it carries the detected language); on a 400 saying the format is
    /// not compatible/supported, retry once with `json` and use `json` from then on.
    #[default]
    Auto,
    VerboseJson,
    Json,
}

/// OpenAI-compatible `/v1/audio/transcriptions`.
pub struct OpenAiCompatStt {
    format: SttFormat,
    downgraded: AtomicBool,
    base_url: String,
    api_key: Option<String>,
    model: String,
    self_hosted: bool,
    covered: bool,
    client: reqwest::Client,
}

impl fmt::Debug for OpenAiCompatStt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatStt")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("model", &self.model)
            .field("format", &self.format)
            .field("self_hosted", &self.self_hosted)
            .field("covered_by_agreement", &self.covered)
            .finish()
    }
}

impl OpenAiCompatStt {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            format: SttFormat::default(),
            downgraded: AtomicBool::new(false),
            api_key,
            model: model.into(),
            self_hosted: false,
            covered: false,
            client: http::client(),
        }
    }

    pub fn self_hosted(mut self, yes: bool) -> Self {
        self.self_hosted = yes;
        self
    }

    pub fn covered_by_agreement(mut self, yes: bool) -> Self {
        self.covered = yes;
        self
    }

    pub fn response_format(mut self, format: SttFormat) -> Self {
        self.format = format;
        self
    }

    async fn request(
        &self,
        audio: &[u8],
        mime: &str,
        language_hint: Option<&str>,
        format: &str,
    ) -> Result<Value, ModelError> {
        let content_type = mime.split(';').next().unwrap_or("").trim().to_owned();
        let part = Part::bytes(audio.to_vec())
            .file_name(file_name_for(mime))
            .mime_str(&content_type)
            .map_err(|e| ModelError::InvalidResponse(format!("bad audio mime type: {e}")))?;
        let mut form = Form::new()
            .part("file", part)
            .text("model", self.model.clone())
            .text("response_format", format.to_owned());
        if let Some(l) = language_hint.filter(|l| !l.is_empty()) {
            form = form.text("language", l.to_owned());
        }
        let mut rb = self
            .client
            .post(http::join(&self.base_url, "/v1/audio/transcriptions"))
            .multipart(form);
        if let Some(k) = &self.api_key {
            rb = rb.bearer_auth(k);
        }
        http::send(rb, self.api_key.as_deref()).await
    }
}

/// A 400 that says the requested response format is not accepted by the model.
fn is_format_rejection(e: &ModelError) -> bool {
    match e {
        ModelError::Status { status: 400, body } => {
            let b = body.to_ascii_lowercase();
            b.contains("response_format")
                && (b.contains("not compatible") || b.contains("not supported"))
        }
        _ => false,
    }
}

#[async_trait]
impl SpeechToText for OpenAiCompatStt {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "openai-compat-stt".into(),
            model: self.model.clone(),
            self_hosted: self.self_hosted,
            covered_by_agreement: self.covered,
        }
    }

    async fn transcribe(
        &self,
        audio: &[u8],
        mime: &str,
        language_hint: Option<&str>,
    ) -> Result<Transcript, ModelError> {
        let v = match self.format {
            SttFormat::VerboseJson => {
                self.request(audio, mime, language_hint, "verbose_json")
                    .await?
            }
            SttFormat::Json => self.request(audio, mime, language_hint, "json").await?,
            SttFormat::Auto if self.downgraded.load(Ordering::Relaxed) => {
                self.request(audio, mime, language_hint, "json").await?
            }
            SttFormat::Auto => {
                match self
                    .request(audio, mime, language_hint, "verbose_json")
                    .await
                {
                    Err(e) if is_format_rejection(&e) => {
                        let v = self.request(audio, mime, language_hint, "json").await?;
                        self.downgraded.store(true, Ordering::Relaxed);
                        v
                    }
                    other => other?,
                }
            }
        };
        let text = v
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| ModelError::InvalidResponse("missing transcript text".into()))?
            .trim()
            .to_owned();
        let language = v
            .get("language")
            .and_then(Value::as_str)
            .filter(|l| !l.trim().is_empty())
            .map(normalise_language)
            .or_else(|| language_hint.filter(|l| !l.is_empty()).map(str::to_owned))
            .unwrap_or_else(|| "und".to_owned());
        Ok(Transcript {
            text,
            language,
            segments: Vec::new(),
        })
    }
}

/// OpenAI-compatible `/v1/audio/speech`. The `language` argument of `synthesize` is not sent:
/// the route has no language field, the voice decides.
pub struct OpenAiCompatTts {
    base_url: String,
    api_key: Option<String>,
    model: String,
    voice: String,
    self_hosted: bool,
    covered: bool,
    client: reqwest::Client,
}

impl fmt::Debug for OpenAiCompatTts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatTts")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("model", &self.model)
            .field("voice", &self.voice)
            .field("self_hosted", &self.self_hosted)
            .field("covered_by_agreement", &self.covered)
            .finish()
    }
}

impl OpenAiCompatTts {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            api_key,
            model: model.into(),
            voice: "alloy".to_owned(),
            self_hosted: false,
            covered: false,
            client: http::client(),
        }
    }

    pub fn with_voice(mut self, voice: impl Into<String>) -> Self {
        self.voice = voice.into();
        self
    }

    pub fn self_hosted(mut self, yes: bool) -> Self {
        self.self_hosted = yes;
        self
    }

    pub fn covered_by_agreement(mut self, yes: bool) -> Self {
        self.covered = yes;
        self
    }
}

#[async_trait]
impl TextToSpeech for OpenAiCompatTts {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "openai-compat-tts".into(),
            model: self.model.clone(),
            self_hosted: self.self_hosted,
            covered_by_agreement: self.covered,
        }
    }

    async fn synthesize(&self, text: &str, _language: &str) -> Result<Vec<u8>, ModelError> {
        let body = json!({
            "model": self.model,
            "voice": self.voice,
            "input": text,
            "response_format": "mp3",
        });
        let mut rb = self
            .client
            .post(http::join(&self.base_url, "/v1/audio/speech"))
            .header("content-type", "application/json")
            .body(body.to_string());
        let secret = self.api_key.as_deref();
        if let Some(k) = &self.api_key {
            rb = rb.bearer_auth(k);
        }
        let resp = rb
            .send()
            .await
            .map_err(|e| ModelError::Http(redact(&e.without_url().to_string(), secret)))?;
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ModelError::Http(redact(&e.without_url().to_string(), secret)))?;
        if !status.is_success() {
            return Err(ModelError::Status {
                status: status.as_u16(),
                body: redact(&String::from_utf8_lossy(&bytes), secret),
            });
        }
        if bytes.is_empty() {
            return Err(ModelError::InvalidResponse("empty audio body".into()));
        }
        Ok(bytes.to_vec())
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a `MockStt` was asked to transcribe. The audio itself is not kept, only its length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SttCall {
    pub audio_len: usize,
    pub mime: String,
    pub language_hint: Option<String>,
}

#[derive(Default)]
struct SttState {
    queue: VecDeque<Result<Transcript, String>>,
    calls: Vec<SttCall>,
}

/// Scripted speech-to-text for tests. Reports `self_hosted: true`.
#[derive(Default)]
pub struct MockStt {
    state: Mutex<SttState>,
}

impl fmt::Debug for MockStt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockStt").finish()
    }
}

impl MockStt {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_transcript(&self, text: impl Into<String>, language: impl Into<String>) -> &Self {
        lock(&self.state).queue.push_back(Ok(Transcript {
            text: text.into(),
            language: language.into(),
            segments: Vec::new(),
        }));
        self
    }

    pub fn push_error(&self, message: impl Into<String>) -> &Self {
        lock(&self.state).queue.push_back(Err(message.into()));
        self
    }

    pub fn calls(&self) -> Vec<SttCall> {
        lock(&self.state).calls.clone()
    }
}

#[async_trait]
impl SpeechToText for MockStt {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "mock-stt".into(),
            model: "mock".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }

    async fn transcribe(
        &self,
        audio: &[u8],
        mime: &str,
        language_hint: Option<&str>,
    ) -> Result<Transcript, ModelError> {
        let mut s = lock(&self.state);
        s.calls.push(SttCall {
            audio_len: audio.len(),
            mime: mime.to_owned(),
            language_hint: language_hint.map(str::to_owned),
        });
        match s.queue.pop_front() {
            Some(Ok(t)) => Ok(t),
            Some(Err(m)) => Err(ModelError::Scripted(m)),
            None => Err(ModelError::Scripted("MockStt queue is empty".into())),
        }
    }
}

#[derive(Default)]
struct TtsState {
    queue: VecDeque<Result<Vec<u8>, String>>,
    requests: Vec<(String, String)>,
}

/// Scripted text-to-speech for tests. Reports `self_hosted: true`.
#[derive(Default)]
pub struct MockTts {
    state: Mutex<TtsState>,
}

impl fmt::Debug for MockTts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockTts").finish()
    }
}

impl MockTts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_audio(&self, audio: impl Into<Vec<u8>>) -> &Self {
        lock(&self.state).queue.push_back(Ok(audio.into()));
        self
    }

    pub fn push_error(&self, message: impl Into<String>) -> &Self {
        lock(&self.state).queue.push_back(Err(message.into()));
        self
    }

    /// `(text, language)` of each synthesis request, in order.
    pub fn requests(&self) -> Vec<(String, String)> {
        lock(&self.state).requests.clone()
    }
}

#[async_trait]
impl TextToSpeech for MockTts {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "mock-tts".into(),
            model: "mock".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }

    async fn synthesize(&self, text: &str, language: &str) -> Result<Vec<u8>, ModelError> {
        let mut s = lock(&self.state);
        s.requests.push((text.to_owned(), language.to_owned()));
        match s.queue.pop_front() {
            Some(Ok(a)) => Ok(a),
            Some(Err(m)) => Err(ModelError::Scripted(m)),
            None => Err(ModelError::Scripted("MockTts queue is empty".into())),
        }
    }
}
