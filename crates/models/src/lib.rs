//! ModelProvider trait and implementations (Anthropic, OpenAI-compatible, recorded).

mod anthropic;
mod egress;
mod embed;
mod error;
mod http;
mod mock;
mod openai;
mod recorded;
mod resilient;
mod set;
mod speech;
mod types;

pub use anthropic::AnthropicChat;
pub use egress::EgressProxy;
pub use embed::{HashEmbedder, OpenAiCompatEmbedder, cosine};
pub use error::ModelError;
pub use mock::MockChat;
pub use openai::OpenAiCompatChat;
pub use recorded::RecordedChat;
pub use resilient::{
    BoxFuture, Clock, Lane, RateLimiter, ResilientChat, RetryPolicy, Sleeper, background,
    current_lane, interactive, limiter_registry_len,
};
pub use set::ModelSet;
pub use speech::{
    MockStt, MockTts, OpenAiCompatStt, OpenAiCompatTts, SttCall, SttFormat, TTS_AUDIO_MIME,
};
pub use types::{
    ChatMessage, ChatModel, ChatRequest, ChatResponse, ChatRole, Embedder, ProviderInfo, Purpose,
    SpeechToText, TextToSpeech, Transcript, TranscriptSegment, Usage,
};
