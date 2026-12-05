use crate::{ChatModel, ChatRequest, ChatResponse, ModelError, ProviderInfo, Usage};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Mutex, MutexGuard};

type Handler = Box<dyn Fn(&ChatRequest) -> Result<ChatResponse, ModelError> + Send + Sync>;

enum Scripted {
    Text(String),
    Json(Value),
    Error(String),
    Truncated,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Scripted>,
    requests: Vec<ChatRequest>,
}

/// Scripted model for unit tests.
pub struct MockChat {
    state: Mutex<State>,
    handler: Option<Handler>,
}

impl fmt::Debug for MockChat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockChat")
            .field("has_handler", &self.handler.is_some())
            .finish()
    }
}

impl Default for MockChat {
    fn default() -> Self {
        Self::new()
    }
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl MockChat {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State::default()),
            handler: None,
        }
    }

    pub fn push_text(&self, text: impl Into<String>) -> &Self {
        lock(&self.state)
            .queue
            .push_back(Scripted::Text(text.into()));
        self
    }

    pub fn push_json(&self, value: Value) -> &Self {
        lock(&self.state).queue.push_back(Scripted::Json(value));
        self
    }

    pub fn push_error(&self, message: impl Into<String>) -> &Self {
        lock(&self.state)
            .queue
            .push_back(Scripted::Error(message.into()));
        self
    }

    /// Scripts a reply cut off by the output limit: `ModelError::Truncated` carrying the
    /// request's purpose and `max_tokens`.
    pub fn push_truncated(&self) -> &Self {
        lock(&self.state).queue.push_back(Scripted::Truncated);
        self
    }

    /// Fallback when the queue is empty; without one, an empty queue is a `Scripted` error.
    pub fn with_handler(
        mut self,
        f: impl Fn(&ChatRequest) -> Result<ChatResponse, ModelError> + Send + Sync + 'static,
    ) -> Self {
        self.handler = Some(Box::new(f));
        self
    }

    /// Everything received, in order.
    pub fn requests(&self) -> Vec<ChatRequest> {
        lock(&self.state).requests.clone()
    }
}

fn reply(text: String, json: Option<Value>) -> ChatResponse {
    ChatResponse {
        text,
        json,
        usage: Usage::default(),
        model: "mock".into(),
    }
}

#[async_trait]
impl ChatModel for MockChat {
    /// Offline: nothing is dialled, so there is nothing to pin.
    async fn chat_pinned(
        &self,
        request: ChatRequest,
        _addrs: &[std::net::SocketAddr],
    ) -> Result<ChatResponse, ModelError> {
        self.chat(request).await
    }

    async fn chat_via_proxy(
        &self,
        request: ChatRequest,
        _proxy: &crate::EgressProxy,
    ) -> Result<ChatResponse, ModelError> {
        self.chat(request).await
    }

    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "mock".into(),
            model: "mock".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let next = {
            let mut st = lock(&self.state);
            st.requests.push(request.clone());
            st.queue.pop_front()
        };
        match next {
            Some(Scripted::Text(t)) => Ok(reply(t, None)),
            Some(Scripted::Json(v)) => Ok(reply(String::new(), Some(v))),
            Some(Scripted::Error(m)) => Err(ModelError::Scripted(m)),
            Some(Scripted::Truncated) => Err(ModelError::Truncated {
                purpose: request.purpose,
                max_tokens: request.max_tokens,
            }),
            None => match &self.handler {
                Some(h) => h(&request),
                None => Err(ModelError::Scripted("no scripted response queued".into())),
            },
        }
    }
}
