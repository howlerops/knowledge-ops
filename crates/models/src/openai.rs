use crate::http;
use crate::{ChatModel, ChatRequest, ChatResponse, ModelError, ProviderInfo, Usage};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::fmt;
use std::net::SocketAddr;
use std::sync::Mutex;

/// Pinned clients kept per provider: one per distinct checked address set (usually one).
const MAX_PINNED_CLIENTS: usize = 8;

/// Any OpenAI-compatible `/v1/chat/completions` endpoint.
pub struct OpenAiCompatChat {
    base_url: String,
    api_key: Option<String>,
    model: String,
    self_hosted: bool,
    covered: bool,
    thinking: Option<bool>,
    client: reqwest::Client,
    /// Clients for `chat_pinned`, by the sorted address set they dial. A call whose checked
    /// addresses are unchanged reuses its client (and its connections).
    pinned: Mutex<Vec<(Vec<SocketAddr>, reqwest::Client)>>,
    /// The client for `chat_via_proxy`, with the proxy URL it was built for.
    proxied: Mutex<Option<(String, reqwest::Client)>>,
}

impl fmt::Debug for OpenAiCompatChat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatChat")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("model", &self.model)
            .field("self_hosted", &self.self_hosted)
            .field("covered_by_agreement", &self.covered)
            .finish()
    }
}

impl OpenAiCompatChat {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            api_key,
            model: model.into(),
            self_hosted: false,
            covered: false,
            thinking: None,
            client: http::client(),
            pinned: Mutex::default(),
            proxied: Mutex::default(),
        }
    }

    /// How many pinned clients this provider holds. A provider only ever called through `chat`
    /// (the platform's own) holds none: it does nothing a plain client does not.
    pub fn pinned_client_count(&self) -> usize {
        self.pinned.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// The client for this address set: no redirects, no proxy (a proxy would resolve the name
    /// itself), and the URL's host mapped to exactly `addrs`.
    fn pinned_client(&self, addrs: &[SocketAddr]) -> Result<reqwest::Client, ModelError> {
        let mut key = addrs.to_vec();
        key.sort();
        key.dedup();
        let mut cache = self.pinned.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, c)) = cache.iter().find(|(k, _)| *k == key) {
            return Ok(c.clone());
        }
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy();
        if !key.is_empty() {
            let url = reqwest::Url::parse(&self.base_url)
                .map_err(|_| ModelError::NotPermitted("the base URL is not valid".into()))?;
            let host = url
                .host_str()
                .ok_or_else(|| ModelError::NotPermitted("the base URL has no host".into()))?;
            builder = builder.resolve_to_addrs(host, &key);
        }
        let client = builder
            .build()
            .map_err(|_| ModelError::Http("could not build the HTTP client".into()))?;
        if cache.len() >= MAX_PINNED_CLIENTS {
            cache.remove(0);
        }
        cache.push((key, client.clone()));
        Ok(client)
    }

    /// The client for calls through `proxy`: that proxy and no other, no redirects.
    fn proxied_client(&self, proxy: &crate::EgressProxy) -> Result<reqwest::Client, ModelError> {
        let mut slot = self.proxied.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((url, c)) = slot.as_ref()
            && url == proxy.url()
        {
            return Ok(c.clone());
        }
        let p = reqwest::Proxy::all(proxy.url())
            .map_err(|_| ModelError::NotPermitted("the egress proxy URL is not valid".into()))?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .proxy(p)
            .build()
            .map_err(|_| ModelError::Http("could not build the HTTP client".into()))?;
        *slot = Some((proxy.url().to_owned(), client.clone()));
        Ok(client)
    }

    pub fn self_hosted(mut self, yes: bool) -> Self {
        self.self_hosted = yes;
        self
    }

    pub fn covered_by_agreement(mut self, yes: bool) -> Self {
        self.covered = yes;
        self
    }

    /// Sends `thinking: {"type": "enabled" | "disabled"}` with every request, for servers
    /// that take it (Z.ai's GLM models). `None`, the default, sends nothing. With thinking on,
    /// glm-5.4 spent up to all 8,000 output tokens of an extraction on reasoning and returned
    /// no content (spec 0060); OpenAI's own API rejects the field, so it is never sent there.
    pub fn thinking(mut self, on: Option<bool>) -> Self {
        self.thinking = on;
        self
    }

    fn body(&self, req: &ChatRequest) -> Value {
        let mut messages: Vec<Value> = Vec::new();
        if let Some(s) = &req.system {
            messages.push(json!({"role": "system", "content": s}));
        }
        for m in &req.messages {
            messages.push(json!({"role": m.role.as_str(), "content": m.content}));
        }
        let mut body = json!({
            "model": self.model,
            "messages": messages,
        });
        // OpenAI's own API rejects `max_tokens` on current models and wants
        // `max_completion_tokens`; other OpenAI-compatible servers still expect `max_tokens`.
        let limit_key = if self.base_url.contains("api.openai.com") {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        body[limit_key] = json!(req.max_tokens);
        if let Some(on) = self.thinking
            && !self.base_url.contains("api.openai.com")
        {
            body["thinking"] = json!({"type": if on { "enabled" } else { "disabled" }});
        }
        if let Some(t) = req.temperature {
            body["temperature"] = json!(t);
        }
        if let Some(schema) = &req.json_schema {
            body["response_format"] = json!({
                "type": "json_schema",
                "json_schema": {"name": "response", "schema": schema, "strict": false},
            });
        }
        body
    }
}

#[async_trait]
impl ChatModel for OpenAiCompatChat {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "openai-compat".into(),
            model: self.model.clone(),
            self_hosted: self.self_hosted,
            covered_by_agreement: self.covered,
        }
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        self.chat_with(&self.client, request).await
    }

    async fn chat_pinned(
        &self,
        request: ChatRequest,
        addrs: &[SocketAddr],
    ) -> Result<ChatResponse, ModelError> {
        let client = self.pinned_client(addrs)?;
        match self.chat_with(&client, request).await {
            // A redirect is never followed: its target was not checked.
            Err(ModelError::Status { status, .. }) if (300..400).contains(&status) => Err(
                ModelError::NotPermitted("the endpoint answered with a redirect".into()),
            ),
            other => other,
        }
    }

    async fn chat_via_proxy(
        &self,
        request: ChatRequest,
        proxy: &crate::EgressProxy,
    ) -> Result<ChatResponse, ModelError> {
        let url = reqwest::Url::parse(&self.base_url)
            .map_err(|_| ModelError::NotPermitted("the base URL is not valid".into()))?;
        let host = url
            .host_str()
            .ok_or_else(|| ModelError::NotPermitted("the base URL has no host".into()))?;
        if !proxy.applies_to(host) {
            // NO_PROXY names this host: the call would not use the proxy at all. The caller
            // pins instead; reaching here is a mistake, so refuse rather than dial unpinned.
            return Err(ModelError::NotPermitted(
                "this host is excluded from the egress proxy".into(),
            ));
        }
        if url.scheme() != "https" {
            return Err(ModelError::NotPermitted(
                "a plain http model URL is not sent through an egress proxy".into(),
            ));
        }
        let client = self.proxied_client(proxy)?;
        match self.chat_with(&client, request).await {
            Err(ModelError::Status { status, .. }) if (300..400).contains(&status) => Err(
                ModelError::NotPermitted("the endpoint answered with a redirect".into()),
            ),
            other => other,
        }
    }
}

impl OpenAiCompatChat {
    async fn chat_with(
        &self,
        client: &reqwest::Client,
        request: ChatRequest,
    ) -> Result<ChatResponse, ModelError> {
        let mut rb = client
            .post(http::join(&self.base_url, "/v1/chat/completions"))
            .header("content-type", "application/json")
            .body(self.body(&request).to_string());
        if let Some(k) = &self.api_key {
            rb = rb.bearer_auth(k);
        }
        let v = http::send(rb, self.api_key.as_deref()).await?;
        if v.pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
            == Some("length")
        {
            return Err(ModelError::Truncated {
                purpose: request.purpose,
                max_tokens: request.max_tokens,
            });
        }
        let content = v
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .ok_or_else(|| ModelError::InvalidResponse("missing message content".into()))?;
        let (text, json) = if request.json_schema.is_some() {
            let parsed: Value = serde_json::from_str(content).map_err(|e| {
                ModelError::InvalidResponse(format!("message content is not valid JSON: {e}"))
            })?;
            (String::new(), Some(parsed))
        } else {
            (content.to_string(), None)
        };
        let tokens = |k: &str| {
            v.pointer(&format!("/usage/{k}"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        Ok(ChatResponse {
            text,
            json,
            usage: Usage {
                input_tokens: tokens("prompt_tokens"),
                output_tokens: tokens("completion_tokens"),
            },
            model: v
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(&self.model)
                .to_string(),
        })
    }
}
