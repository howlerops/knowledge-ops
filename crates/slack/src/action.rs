//! The outbound action `slack.post`.

use async_trait::async_trait;
use ko_kernel::TenantId;
use ko_skills::Action;
use serde_json::{Value, json};

use crate::api::{SlackApi, SlackError};
use crate::config::SlackConfig;

/// Posts a message to a channel id. Register it in the host's `ActionRegistry`; whether a
/// tenant's skills may use it is decided by the tenant's allowed-actions list (and, for a
/// regulated tenant, the regulated list), which `ko-skills` checks before calling it.
///
/// Arguments: `{ "channel": "C0123", "text": "...", "thread_ts": "optional" }`.
#[derive(Debug, Clone)]
pub struct SlackPost {
    api: SlackApi,
}

const MAX_TEXT_CHARS: usize = 3500;

impl SlackPost {
    pub fn new(config: &SlackConfig) -> Self {
        Self {
            api: SlackApi::new(config),
        }
    }
}

fn channel_ok(channel: &str) -> bool {
    !channel.is_empty()
        && channel.len() <= 32
        && channel.chars().all(|c| c.is_ascii_alphanumeric())
}

#[async_trait]
impl Action for SlackPost {
    fn name(&self) -> &'static str {
        "slack.post"
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "channel": { "type": "string", "description": "Slack channel id" },
                "text": { "type": "string", "description": "Message text" },
                "thread_ts": { "type": "string", "description": "Optional thread to reply in" }
            },
            "required": ["channel", "text"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, _tenant: TenantId, args: &Value) -> Result<String, String> {
        let channel = args
            .get("channel")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|c| channel_ok(c))
            .ok_or_else(|| "channel must be a Slack channel id".to_owned())?;
        let text = args
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| "text is required".to_owned())?;
        if text.chars().count() > MAX_TEXT_CHARS {
            return Err(format!("text is longer than {MAX_TEXT_CHARS} characters"));
        }
        let thread = args.get("thread_ts").and_then(Value::as_str);
        match self.api.post(channel, text, None, thread).await {
            Ok(_) => Ok("posted".to_owned()),
            Err(SlackError::Api(code)) => Err(format!("Slack refused the post: {code}")),
            Err(e) => Err(e.to_string()),
        }
    }
}
