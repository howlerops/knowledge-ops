use crate::http;
use crate::{ChatModel, ChatRequest, ChatResponse, ModelError, ProviderInfo, Usage};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::fmt;

const TOOL_NAME: &str = "respond";

/// Hosted Claude via the Anthropic Messages API.
pub struct AnthropicChat {
    api_key: String,
    model: String,
    base_url: String,
    covered: bool,
    client: reqwest::Client,
}

impl fmt::Debug for AnthropicChat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnthropicChat")
            .field("api_key", &"<redacted>")
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .field("covered_by_agreement", &self.covered)
            .finish()
    }
}

impl AnthropicChat {
    pub fn new(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            model: model.into(),
            base_url: "https://api.anthropic.com".to_string(),
            covered: false,
            client: http::client(),
        }
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    pub fn covered_by_agreement(mut self, yes: bool) -> Self {
        self.covered = yes;
        self
    }

    fn body(&self, req: &ChatRequest) -> Value {
        let messages: Vec<Value> = req
            .messages
            .iter()
            .map(|m| json!({"role": m.role.as_str(), "content": m.content}))
            .collect();
        let mut body = json!({
            "model": self.model,
            "max_tokens": req.max_tokens,
            "messages": messages,
        });
        if let Some(s) = &req.system {
            body["system"] = json!(s);
        }
        if let Some(t) = req.temperature {
            body["temperature"] = json!(t);
        }
        if let Some(schema) = &req.json_schema {
            body["tools"] = json!([{
                "name": TOOL_NAME,
                "description": "Return the structured answer.",
                "input_schema": schema,
            }]);
            body["tool_choice"] = json!({"type": "tool", "name": TOOL_NAME});
        }
        body
    }
}

#[async_trait]
impl ChatModel for AnthropicChat {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "anthropic".into(),
            model: self.model.clone(),
            self_hosted: false,
            covered_by_agreement: self.covered,
        }
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let rb = self
            .client
            .post(http::join(&self.base_url, "/v1/messages"))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(self.body(&request).to_string());
        let v = http::send(rb, Some(&self.api_key)).await?;
        if v.get("stop_reason").and_then(Value::as_str) == Some("max_tokens") {
            return Err(ModelError::Truncated {
                purpose: request.purpose,
                max_tokens: request.max_tokens,
            });
        }
        let blocks = v
            .get("content")
            .and_then(Value::as_array)
            .ok_or_else(|| ModelError::InvalidResponse("missing `content` array".into()))?;
        let (text, json) = if request.json_schema.is_some() {
            let input = blocks
                .iter()
                .find(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
                .and_then(|b| b.get("input"))
                .ok_or_else(|| ModelError::InvalidResponse("no tool_use block in reply".into()))?;
            (String::new(), Some(input.clone()))
        } else {
            let text: String = blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect();
            (text, None)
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
                input_tokens: tokens("input_tokens"),
                output_tokens: tokens("output_tokens"),
            },
            model: v
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(&self.model)
                .to_string(),
        })
    }
}
