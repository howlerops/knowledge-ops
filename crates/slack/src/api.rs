//! A small client for the Slack Web API calls the surface needs.

use std::time::Duration;

use ko_auth::Secret;
use serde_json::{Value, json};

use crate::config::SlackConfig;

/// A Slack call or request failed. Messages never contain the token, a URL or message text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SlackError {
    #[error("could not reach Slack")]
    Transport,
    #[error("Slack answered with HTTP status {0}")]
    Status(u16),
    #[error("Slack refused the call: {0}")]
    Api(String),
    #[error("Slack sent a reply that could not be read")]
    Malformed,
    #[error("that Slack user is not mapped to that person")]
    UnknownIdentity,
    #[error("the request could not be completed")]
    Internal,
}

#[derive(Clone)]
pub(crate) struct SlackApi {
    http: reqwest::Client,
    base: String,
    token: Secret,
}

impl std::fmt::Debug for SlackApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SlackApi(..)")
    }
}

/// Slack error codes are short snake_case words; anything else is not echoed.
fn safe_code(code: &str) -> String {
    let ok = !code.is_empty()
        && code.len() <= 64
        && code
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok {
        code.to_owned()
    } else {
        "error".to_owned()
    }
}

impl SlackApi {
    pub(crate) fn new(config: &SlackConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            // The bearer token must never follow a redirect to another host.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            base: config.api_base.as_str().trim_end_matches('/').to_owned(),
            token: config.bot_token.clone(),
        }
    }

    async fn call(&self, method: &str, body: Value) -> Result<Value, SlackError> {
        let response = self
            .http
            .post(format!("{}/{method}", self.base))
            .bearer_auth(self.token.expose())
            .json(&body)
            .send()
            .await
            .map_err(|_| SlackError::Transport)?;
        let status = response.status();
        if !status.is_success() {
            return Err(SlackError::Status(status.as_u16()));
        }
        let value: Value = response.json().await.map_err(|_| SlackError::Malformed)?;
        if value.get("ok").and_then(Value::as_bool) != Some(true) {
            let code = value
                .get("error")
                .and_then(Value::as_str)
                .map_or_else(|| "error".to_owned(), safe_code);
            return Err(SlackError::Api(code));
        }
        Ok(value)
    }

    /// `chat.postMessage`; returns the new message's `ts`.
    pub(crate) async fn post(
        &self,
        channel: &str,
        text: &str,
        blocks: Option<&Value>,
        thread_ts: Option<&str>,
    ) -> Result<String, SlackError> {
        let mut body = json!({ "channel": channel, "text": text });
        if let Some(blocks) = blocks {
            body["blocks"] = blocks.clone();
        }
        if let Some(ts) = thread_ts {
            body["thread_ts"] = json!(ts);
        }
        let reply = self.call("chat.postMessage", body).await?;
        reply
            .get("ts")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(SlackError::Malformed)
    }

    /// `chat.update`: replaces a message of the bot.
    pub(crate) async fn update(
        &self,
        channel: &str,
        ts: &str,
        text: &str,
        blocks: Option<&Value>,
    ) -> Result<(), SlackError> {
        let mut body = json!({ "channel": channel, "ts": ts, "text": text });
        // An update without blocks must clear the ones of the acknowledgement.
        body["blocks"] = blocks.cloned().unwrap_or_else(|| json!([]));
        self.call("chat.update", body).await.map(|_| ())
    }

    /// `conversations.open`: the direct-message channel with a user.
    pub(crate) async fn open_dm(&self, user: &str) -> Result<String, SlackError> {
        let reply = self
            .call("conversations.open", json!({ "users": user }))
            .await?;
        reply
            .pointer("/channel/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(SlackError::Malformed)
    }
}
