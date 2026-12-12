use crate::ModelError;
use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Purpose {
    Router,
    Interview,
    Extraction,
    ConflictCheck,
    Summary,
    Answer,
    Ontology,
    Skill,
    Memory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    User,
    Assistant,
}

impl ChatRole {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub purpose: Purpose,
    pub system: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
    /// When set, the reply must be a JSON value conforming to this JSON Schema.
    pub json_schema: Option<Value>,
}

/// Recursively sort object keys so the serialisation is canonical.
fn canonical(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for k in keys {
                if let Some(x) = m.get(k) {
                    out.insert(k.clone(), canonical(x));
                }
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

impl ChatRequest {
    pub fn new(purpose: Purpose, user: impl Into<String>) -> Self {
        Self {
            purpose,
            system: None,
            messages: vec![ChatMessage {
                role: ChatRole::User,
                content: user.into(),
            }],
            max_tokens: 1024,
            temperature: None,
            json_schema: None,
        }
    }

    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    pub fn with_schema(mut self, schema: Value) -> Self {
        self.json_schema = Some(schema);
        self
    }

    pub fn with_max_tokens(mut self, n: u32) -> Self {
        self.max_tokens = n;
        self
    }

    /// Stable hex SHA-256 of the canonical JSON of the request (fixture key).
    pub fn fingerprint(&self) -> String {
        let value = serde_json::to_value(self).unwrap_or(Value::Null);
        let text = serde_json::to_string(&canonical(&value)).unwrap_or_default();
        hex::encode(Sha256::digest(text.as_bytes()))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatResponse {
    /// Empty when `json` is set.
    pub text: String,
    /// Present iff the request had a schema.
    pub json: Option<Value>,
    pub usage: Usage,
    pub model: String,
}

impl ChatResponse {
    /// Deserialise the structured reply (or, without one, the text) into `T`.
    pub fn parse<T: DeserializeOwned>(&self) -> Result<T, ModelError> {
        match &self.json {
            Some(v) => serde_json::from_value(v.clone())
                .map_err(|e| ModelError::SchemaViolation(e.to_string())),
            None => serde_json::from_str(&self.text)
                .map_err(|e| ModelError::SchemaViolation(e.to_string())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub name: String,
    pub model: String,
    /// Runs inside our cluster.
    pub self_hosted: bool,
    /// Vendor under a signed data agreement (e.g. BAA).
    pub covered_by_agreement: bool,
}

#[async_trait]
pub trait ChatModel: Send + Sync {
    fn info(&self) -> ProviderInfo;
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError>;

    /// Like `chat`, for an endpoint a tenant chose (spec 0071): the connection goes to one of
    /// `addrs`, which the caller has already checked, and the provider does no lookup of its own
    /// and follows no redirect. An empty `addrs` means the endpoint is an address literal (nothing
    /// to look up); redirects are still not followed. TLS still verifies the host name in the URL.
    ///
    /// The default refuses: a provider that cannot pin must not be put behind a check that
    /// promises it. `OpenAiCompatChat`, `MockChat` and replaying `RecordedChat` (offline: nothing to dial)
    /// implement it.
    async fn chat_pinned(
        &self,
        request: ChatRequest,
        addrs: &[std::net::SocketAddr],
    ) -> Result<ChatResponse, ModelError> {
        let _ = (request, addrs);
        Err(ModelError::NotPermitted(
            "this provider cannot be pinned to a checked address".into(),
        ))
    }

    /// Like `chat_pinned`, for deployments whose only way out is a proxy (spec 0076): the call
    /// goes through `proxy`, which looks the host name up itself, so it is NOT pinned (the
    /// caller has checked the address before the call; the proxy must refuse private and
    /// link-local destinations). TLS verifies the URL's host name; plain `http` and redirects
    /// are refused. The default refuses.
    async fn chat_via_proxy(
        &self,
        request: ChatRequest,
        proxy: &crate::EgressProxy,
    ) -> Result<ChatResponse, ModelError> {
        let _ = (request, proxy);
        Err(ModelError::NotPermitted(
            "this provider cannot go through an egress proxy".into(),
        ))
    }
}

#[async_trait]
pub trait Embedder: Send + Sync {
    fn info(&self) -> ProviderInfo;
    fn dimensions(&self) -> usize;
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    pub text: String,
    pub language: String,
    /// Timed pieces of `text`, in order, when the provider gives them (whisper.cpp and
    /// `verbose_json` do); empty otherwise. Spec 0213/0214: video answers cite a time.
    pub segments: Vec<TranscriptSegment>,
}

/// One timed piece of a transcript: milliseconds from the start of the audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[async_trait]
pub trait SpeechToText: Send + Sync {
    fn info(&self) -> ProviderInfo;
    async fn transcribe(
        &self,
        audio: &[u8],
        mime: &str,
        language_hint: Option<&str>,
    ) -> Result<Transcript, ModelError>;
}

#[async_trait]
pub trait TextToSpeech: Send + Sync {
    fn info(&self) -> ProviderInfo;
    async fn synthesize(&self, text: &str, language: &str) -> Result<Vec<u8>, ModelError>;
}
