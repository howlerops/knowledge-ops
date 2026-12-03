//! `ResilientChat`: retries transient provider failures and structured replies that miss a
//! required field.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::{
    ChatMessage, ChatModel, ChatRequest, ChatResponse, ChatRole, ModelError, ProviderInfo,
};

/// A boxed, sendable future (the type of an injected sleeper's result).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The function `ResilientChat` calls to wait between attempts.
pub type Sleeper = Arc<dyn Fn(Duration) -> BoxFuture<'static, ()> + Send + Sync>;

/// How often and how patiently a call is retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Total attempts, the first included. Zero is treated as one.
    pub max_attempts: u32,
    /// Ceiling of the wait before the first retry; doubles for each further retry.
    pub base_delay: Duration,
    /// No wait ceiling is ever above this.
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(8),
        }
    }
}

impl RetryPolicy {
    /// The upper bound of the jittered wait before retry number `retry` (1 is the first
    /// retry): `base_delay * 2^(retry - 1)`, capped at `max_delay`.
    pub fn ceiling(&self, retry: u32) -> Duration {
        let shift = retry.saturating_sub(1).min(32);
        let factor = 1u32.checked_shl(shift).unwrap_or(u32::MAX);
        self.base_delay
            .checked_mul(factor)
            .unwrap_or(self.max_delay)
            .min(self.max_delay)
    }
}

/// Wraps a `ChatModel` and retries what is worth retrying.
///
/// Retried: transport errors; provider statuses 408, 409, 429 and 5xx; and, for a request
/// with a `json_schema`, replies that are not a JSON object with every top-level `required`
/// key of the right simple type. Never retried: any other error (400, 401, 403, 404,
/// `NotPermitted`, `Truncated`, and so on). Waits use exponential backoff with full jitter.
pub struct ResilientChat {
    inner: Arc<dyn ChatModel>,
    policy: RetryPolicy,
    sleeper: Sleeper,
    rng: Mutex<u64>,
}

impl ResilientChat {
    pub fn new(inner: Arc<dyn ChatModel>, policy: RetryPolicy) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        Self {
            inner,
            policy,
            sleeper: Arc::new(|d| Box::pin(tokio::time::sleep(d))),
            rng: Mutex::new(seed),
        }
    }

    /// Replaces the function that waits between attempts (tests must not sleep).
    pub fn with_sleeper(
        mut self,
        sleep: Arc<dyn Fn(Duration) -> BoxFuture<'static, ()> + Send + Sync>,
    ) -> Self {
        self.sleeper = sleep;
        self
    }

    /// Fixes the jitter source so the waits are reproducible.
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.rng = Mutex::new(seed);
        self
    }

    /// SplitMix64.
    fn next_u64(&self) -> u64 {
        let mut guard: MutexGuard<'_, u64> = self.rng.lock().unwrap_or_else(|e| e.into_inner());
        *guard = guard.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = *guard;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Full jitter: uniform in `[0, ceiling]`.
    fn delay(&self, retry: u32) -> Duration {
        let ceiling = self.policy.ceiling(retry);
        let nanos = u64::try_from(ceiling.as_nanos()).unwrap_or(u64::MAX);
        if nanos == 0 {
            return Duration::ZERO;
        }
        Duration::from_nanos(self.next_u64() % nanos.saturating_add(1))
    }
}

fn retryable(e: &ModelError) -> bool {
    match e {
        ModelError::Http(_) => true,
        ModelError::Status { status, .. } => {
            matches!(*status, 408 | 409 | 429) || (500..600).contains(status)
        }
        _ => false,
    }
}

fn error_kind(e: &ModelError) -> String {
    match e {
        ModelError::Http(_) => "http".to_owned(),
        ModelError::Status { status, .. } => format!("status_{status}"),
        ModelError::InvalidResponse(_) => "invalid_response".to_owned(),
        ModelError::SchemaViolation(_) => "schema_violation".to_owned(),
        ModelError::NoFixture(_) => "no_fixture".to_owned(),
        ModelError::NotPermitted(_) => "not_permitted".to_owned(),
        ModelError::Truncated { .. } => "truncated".to_owned(),
        ModelError::Scripted(_) => "scripted".to_owned(),
    }
}

fn type_matches(value: &Value, declared: &str) -> bool {
    match declared {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        "integer" => {
            value.is_i64()
                || value.is_u64()
                || value
                    .as_f64()
                    .is_some_and(|f| f.is_finite() && f.fract() == 0.0)
        }
        // Unknown type names are not ours to judge.
        _ => true,
    }
}

/// The keys of the schema's top-level `required` that the reply lacks or has with the wrong
/// simple type. Empty means the reply is fine (or there is nothing to check).
fn schema_problems(schema: &Value, reply: &ChatResponse) -> Vec<String> {
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if required.is_empty() {
        return Vec::new();
    }
    let parsed;
    let object = match &reply.json {
        Some(Value::Object(m)) => Some(m),
        Some(_) => None,
        None => {
            parsed = serde_json::from_str::<Value>(&reply.text).ok();
            match &parsed {
                Some(Value::Object(m)) => Some(m),
                _ => None,
            }
        }
    };
    let Some(object) = object else {
        return required.iter().map(|k| (*k).to_owned()).collect();
    };
    let properties = schema.get("properties");
    let mut bad = Vec::new();
    for key in required {
        let Some(value) = object.get(key) else {
            bad.push(key.to_owned());
            continue;
        };
        let declared = properties
            .and_then(|p| p.get(key))
            .and_then(|p| p.get("type"));
        let ok = match declared {
            Some(Value::String(t)) => type_matches(value, t),
            Some(Value::Array(ts)) => {
                let names: Vec<&str> = ts.iter().filter_map(Value::as_str).collect();
                names.is_empty() || names.iter().any(|t| type_matches(value, t))
            }
            _ => true,
        };
        if !ok {
            bad.push(key.to_owned());
        }
    }
    bad
}

fn reminder(keys: &[String]) -> ChatMessage {
    ChatMessage {
        role: ChatRole::User,
        content: format!(
            "Your previous reply did not match the required JSON schema (missing or invalid: \
             {}). Reply again with a single JSON object that has every required field.",
            keys.join(", ")
        ),
    }
}

#[async_trait]
impl ChatModel for ResilientChat {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let attempts = self.policy.max_attempts.max(1);
        let mut remind: Option<Vec<String>> = None;
        let mut attempt = 1u32;
        loop {
            let mut sent = request.clone();
            if let Some(keys) = &remind {
                sent.messages.push(reminder(keys));
            }
            let (error, keys) = match self.inner.chat(sent).await {
                Ok(reply) => {
                    let keys = request
                        .json_schema
                        .as_ref()
                        .map(|s| schema_problems(s, &reply))
                        .unwrap_or_default();
                    if keys.is_empty() {
                        return Ok(reply);
                    }
                    let message = format!("missing or invalid: {}", keys.join(", "));
                    (ModelError::SchemaViolation(message), Some(keys))
                }
                Err(e) if retryable(&e) => (e, None),
                // The same request would be cut off again: report it, never retry it.
                Err(e @ ModelError::Truncated { .. }) => {
                    tracing::warn!(
                        purpose = ?request.purpose,
                        max_tokens = request.max_tokens,
                        "model reply truncated by the output limit; not retrying"
                    );
                    return Err(e);
                }
                Err(e) => return Err(e),
            };
            if attempt >= attempts {
                return Err(error);
            }
            // Only the error kind is logged: never the reply or the prompt.
            tracing::warn!(
                purpose = ?request.purpose,
                attempt,
                max_attempts = attempts,
                error_kind = %error_kind(&error),
                "model call failed; retrying"
            );
            if keys.is_some() {
                remind = keys;
            }
            (self.sleeper)(self.delay(attempt)).await;
            attempt += 1;
        }
    }
}
