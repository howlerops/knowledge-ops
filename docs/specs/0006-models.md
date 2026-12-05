# 0006: Model providers

- **Wave:** 1
- **Crate:** `ko-models`
- **Depends on:** 0001
- **Plan reference:** `docs/PLAN.md` sections 7 (regulated mode), 8, 9 (offline tests)

## Goal

One abstraction over every model the engine calls (chat with optional structured output,
embeddings, speech), with hosted, self-hosted and offline implementations, and the rule that
decides which providers a tenant may use.

## Files you own

- `crates/models/**`

Dependencies: `ko-kernel`, `serde`, `serde_json`, `thiserror`, `async-trait`, `tokio`, `sha2`,
`hex` (workspace) and `reqwest` (add to this crate: `default-features = false`, features
`json`, `rustls-tls`).

## Public API (contract)

```rust
pub enum Purpose { Router, Interview, Extraction, ConflictCheck, Summary, Answer, Ontology, Skill }
pub enum ChatRole { User, Assistant }
pub struct ChatMessage { pub role: ChatRole, pub content: String }
pub struct ChatRequest {
    pub purpose: Purpose,
    pub system: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
    /// When set, the reply must be a JSON value conforming to this JSON Schema.
    pub json_schema: Option<serde_json::Value>,
}
impl ChatRequest {
    pub fn new(purpose: Purpose, user: impl Into<String>) -> Self;   // max_tokens 1024
    pub fn with_system(self, system: impl Into<String>) -> Self;
    pub fn with_schema(self, schema: serde_json::Value) -> Self;
    pub fn with_max_tokens(self, n: u32) -> Self;
    /// Stable hex SHA-256 of the canonical JSON of the request (fixture key).
    pub fn fingerprint(&self) -> String;
}
pub struct Usage { pub input_tokens: u64, pub output_tokens: u64 }
pub struct ChatResponse {
    pub text: String,                       // empty when `json` is set
    pub json: Option<serde_json::Value>,    // present iff the request had a schema
    pub usage: Usage,
    pub model: String,
}
impl ChatResponse { pub fn parse<T: DeserializeOwned>(&self) -> Result<T, ModelError>; }

pub struct ProviderInfo {
    pub name: String,                // "anthropic", "openai-compat", "mock", ...
    pub model: String,
    pub self_hosted: bool,           // runs inside our cluster
    pub covered_by_agreement: bool,  // vendor under a signed data agreement (e.g. BAA)
}

#[async_trait] pub trait ChatModel: Send + Sync {
    fn info(&self) -> ProviderInfo;
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError>;
}
#[async_trait] pub trait Embedder: Send + Sync {
    fn info(&self) -> ProviderInfo;
    fn dimensions(&self) -> usize;
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError>;
}
pub struct Transcript { pub text: String, pub language: String }
#[async_trait] pub trait SpeechToText: Send + Sync {
    fn info(&self) -> ProviderInfo;
    async fn transcribe(&self, audio: &[u8], mime: &str, language_hint: Option<&str>) -> Result<Transcript, ModelError>;
}
#[async_trait] pub trait TextToSpeech: Send + Sync {
    fn info(&self) -> ProviderInfo;
    async fn synthesize(&self, text: &str, language: &str) -> Result<Vec<u8>, ModelError>;
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    Http(String), Status { status: u16, body: String }, InvalidResponse(String),
    SchemaViolation(String), NoFixture(String), NotPermitted(String), Scripted(String),
}

// --- implementations ---
/// Hosted Claude via the Anthropic Messages API.
pub struct AnthropicChat;
impl AnthropicChat {
    pub fn new(api_key: impl Into<String>, model: impl Into<String>) -> Self;
    pub fn with_base_url(self, url: impl Into<String>) -> Self;  // default https://api.anthropic.com
    pub fn covered_by_agreement(self, yes: bool) -> Self;
}
/// Any OpenAI-compatible `/v1/chat/completions` endpoint: hosted, or open-weight in-cluster.
pub struct OpenAiCompatChat;
impl OpenAiCompatChat {
    pub fn new(base_url: impl Into<String>, api_key: Option<String>, model: impl Into<String>) -> Self;
    pub fn self_hosted(self, yes: bool) -> Self;
    pub fn covered_by_agreement(self, yes: bool) -> Self;
}
pub struct OpenAiCompatEmbedder;   // `/v1/embeddings`; `new(base_url, api_key, model, dimensions)`, same flags

/// Scripted model for unit tests.
pub struct MockChat;
impl MockChat {
    pub fn new() -> Self;
    pub fn push_text(&self, text: impl Into<String>) -> &Self;         // queued, FIFO
    pub fn push_json(&self, value: serde_json::Value) -> &Self;
    pub fn push_error(&self, message: impl Into<String>) -> &Self;
    /// Fallback when the queue is empty; without one, an empty queue is `Scripted` error.
    pub fn with_handler(self, f: impl Fn(&ChatRequest) -> Result<ChatResponse, ModelError> + Send + Sync + 'static) -> Self;
    pub fn requests(&self) -> Vec<ChatRequest>;                        // everything received, in order
}
/// Replays recorded responses from a directory of `<fingerprint>.json` files; can record.
pub struct RecordedChat;
impl RecordedChat {
    pub fn replay(dir: impl Into<PathBuf>) -> Self;                    // missing fixture -> NoFixture
    pub fn record(dir: impl Into<PathBuf>, inner: Arc<dyn ChatModel>) -> Self; // call inner, save, return
}
/// Deterministic local embedder for tests and offline use: hashed bag of words, L2-normalised.
pub struct HashEmbedder;   // `HashEmbedder::new(dimensions)`

// --- selection ---
pub struct ModelSet {
    pub chat: Arc<dyn ChatModel>,
    pub embedder: Arc<dyn Embedder>,
    pub stt: Option<Arc<dyn SpeechToText>>,
    pub tts: Option<Arc<dyn TextToSpeech>>,
}
impl ModelSet {
    /// Fully offline set: the given chat model + HashEmbedder(256), no speech.
    pub fn offline(chat: Arc<dyn ChatModel>) -> Self;
    /// In regulated mode every provider must be self-hosted or covered by an agreement.
    pub fn validate(&self, regulated: bool) -> Result<(), ModelError>;
}
pub fn cosine(a: &[f32], b: &[f32]) -> f32;
```

`Purpose`, `ChatRole`, `ChatMessage`, `ChatRequest`, `Usage`, `ChatResponse`, `ProviderInfo`
derive `Debug, Clone, PartialEq, Serialize, Deserialize`.

## Behaviour

1. **Structured output.** When `json_schema` is set every implementation returns
   `json: Some(..)` and empty `text`, or `SchemaViolation`/`InvalidResponse`. `AnthropicChat`
   does this with a single forced tool whose `input_schema` is the schema and returns the
   tool input. `OpenAiCompatChat` uses `response_format` of type `json_schema` and parses the
   message content as JSON; if the content is not valid JSON it is `InvalidResponse`.
   No implementation validates the full schema; they do check the reply is a JSON value.
2. `AnthropicChat` posts to `{base}/v1/messages` with headers `x-api-key`,
   `anthropic-version: 2023-06-01`, `content-type: application/json`; maps `system`,
   `messages`, `max_tokens`, `temperature`; reads text from `content` blocks of type `text`,
   usage from `usage.input_tokens`/`output_tokens`. Non-2xx is `Status`.
3. `OpenAiCompatChat` posts to `{base}/v1/chat/completions` with a `Bearer` header only when
   a key is set; `system` becomes a leading system message. Non-2xx is `Status`.
4. `MockChat` records every request; replies come from the queue first, then the handler.
   A `push_json` reply to a request without a schema, or `push_text` to one with a schema,
   is still returned as pushed (tests own correctness).
5. `fingerprint` is stable across runs and differs when any field differs.
6. `RecordedChat::replay` reads `<dir>/<fingerprint>.json` (a serialised `ChatResponse`);
   `record` writes that file after calling the inner model. Replay makes no network calls.
7. `HashEmbedder` is deterministic, returns unit-length vectors (zero vector for empty
   text), and gives higher cosine similarity to texts sharing words than to unrelated ones.
8. `ModelSet::validate(true)` returns `NotPermitted` naming the first provider that is
   neither `self_hosted` nor `covered_by_agreement`; `validate(false)` always passes.
   `MockChat`, `RecordedChat::replay` and `HashEmbedder` report `self_hosted: true`.
9. No implementation logs or stores request content. API keys never appear in `Debug`
   output or error messages.

## Acceptance tests

In `crates/models/tests/`. HTTP implementations are tested against an in-process HTTP server
bound to `127.0.0.1:0` (write a tiny one with `tokio` or use the `wiremock` crate as a
dev-dependency); no test contacts an external host.

- `anthropic_request_shape_and_text_reply`, `anthropic_structured_output_via_tool`,
  `anthropic_error_status` (1, 2)
- `openai_compat_request_shape`, `openai_compat_structured_output`,
  `openai_compat_no_auth_header_without_key` (1, 3)
- `openai_compat_embedder_roundtrip`
- `mock_queue_then_handler_and_records_requests` (4)
- `fingerprint_stable_and_sensitive` (5)
- `recorded_replay_and_record_roundtrip`, `recorded_missing_fixture` (6)
- `hash_embedder_properties` (7)
- `regulated_mode_validation` (8)
- `api_key_not_in_debug_or_errors` (9)
- `chat_response_parse_typed`

## Out of scope

Streaming, retries and rate limiting, real speech providers (traits only), metering,
per-tenant configuration storage, prompt content.
