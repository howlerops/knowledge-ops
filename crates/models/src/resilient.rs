//! `ResilientChat`: retries transient provider failures and structured replies that miss a
//! required field.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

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
    /// Most calls in flight at once per wrapped model (zero is treated as one). A 429 halves the
    /// working limit and successes raise it again, never above this.
    pub max_concurrency: u32,
    /// Attempts a call may spend on 429s, counted apart from `max_attempts`.
    pub rate_limit_attempts: u32,
    /// Ceiling of the wait before the first retry of a 429 that carried no `Retry-After`.
    pub rate_limit_base_delay: Duration,
    /// No such wait ceiling is ever above this.
    pub rate_limit_max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(8),
            max_concurrency: 8,
            rate_limit_attempts: 6,
            rate_limit_base_delay: Duration::from_secs(2),
            rate_limit_max_delay: Duration::from_secs(30),
        }
    }
}

/// The longest `Retry-After` that is honoured; a larger one is cut to this.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);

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

    /// Like [`ceiling`](Self::ceiling) for the waits after a 429 without `Retry-After`.
    pub fn rate_limit_ceiling(&self, retry: u32) -> Duration {
        let shift = retry.saturating_sub(1).min(32);
        let factor = 1u32.checked_shl(shift).unwrap_or(u32::MAX);
        self.rate_limit_base_delay
            .checked_mul(factor)
            .unwrap_or(self.rate_limit_max_delay)
            .min(self.rate_limit_max_delay)
    }

    /// Sets [`max_concurrency`](Self::max_concurrency).
    pub fn with_max_concurrency(mut self, max: u32) -> Self {
        self.max_concurrency = max;
        self
    }
}

/// Caps the calls in flight to one provider and adapts the cap to what the provider tolerates.
///
/// The limit starts at the maximum. A 429 halves it (never below one) once per drop: the 429s of
/// calls that were already in flight when it was lowered do not lower it again. Every `limit`
/// consecutive successes at the current limit raise it by one, up to the maximum. Callers above
/// the limit wait in arrival order; nothing is dropped. Waiting holds nothing: a caller that is
/// cancelled while it waits releases nothing.
pub struct RateLimiter {
    semaphore: Arc<Semaphore>,
    state: Mutex<LimiterState>,
}

struct LimiterState {
    max: u32,
    limit: u32,
    /// Permits that must be forgotten as their holders release them (the limit fell while they
    /// were out).
    debt: u32,
    streak: u32,
    /// Counts the drops, so that one burst of 429s lowers the limit once.
    epoch: u64,
}

impl RateLimiter {
    pub fn new(max: u32) -> Arc<Self> {
        let max = max.max(1);
        Arc::new(Self {
            semaphore: Arc::new(Semaphore::new(max as usize)),
            state: Mutex::new(LimiterState {
                max,
                limit: max,
                debt: 0,
                streak: 0,
                epoch: 0,
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, LimiterState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The current limit.
    pub fn limit(&self) -> u32 {
        self.state().limit
    }

    /// The configured maximum.
    pub fn max(&self) -> u32 {
        self.state().max
    }

    async fn acquire(self: &Arc<Self>) -> Permit {
        // The semaphore is never closed, so an error cannot happen; a permit-less guard would
        // only mean one call goes unlimited.
        let permit = self.semaphore.clone().acquire_owned().await.ok();
        let epoch = self.state().epoch;
        Permit {
            limiter: self.clone(),
            permit,
            epoch,
        }
    }

    fn succeeded(&self) {
        let mut s = self.state();
        if s.limit >= s.max {
            return;
        }
        s.streak += 1;
        if s.streak >= s.limit {
            s.streak = 0;
            s.limit += 1;
            if s.debt > 0 {
                s.debt -= 1;
            } else {
                self.semaphore.add_permits(1);
            }
        }
    }

    fn rate_limited(&self, epoch: u64) {
        let mut s = self.state();
        s.streak = 0;
        if epoch != s.epoch || s.limit <= 1 {
            return;
        }
        let lowered = (s.limit / 2).max(1);
        let cut = s.limit - lowered;
        s.limit = lowered;
        s.epoch += 1;
        let forgotten = u32::try_from(self.semaphore.forget_permits(cut as usize)).unwrap_or(cut);
        s.debt += cut.saturating_sub(forgotten);
    }
}

/// A place among the calls in flight; released on drop.
struct Permit {
    limiter: Arc<RateLimiter>,
    permit: Option<OwnedSemaphorePermit>,
    epoch: u64,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            let mut s = self.limiter.state();
            if s.debt > 0 {
                s.debt -= 1;
                permit.forget();
            }
        }
    }
}

/// One limiter per provider and model, shared by every `ResilientChat` built for it: the
/// runtime builds a `ResilientChat` for each request, and the limit must outlive them.
fn shared_limiter(info: &ProviderInfo, max: u32) -> Arc<RateLimiter> {
    type Key = (String, String, u32);
    static LIMITERS: OnceLock<Mutex<HashMap<Key, Arc<RateLimiter>>>> = OnceLock::new();
    let map = LIMITERS.get_or_init(Mutex::default);
    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
    map.entry((info.name.clone(), info.model.clone(), max.max(1)))
        .or_insert_with(|| RateLimiter::new(max))
        .clone()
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
    limiter: Arc<RateLimiter>,
}

impl ResilientChat {
    pub fn new(inner: Arc<dyn ChatModel>, policy: RetryPolicy) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        let limiter = shared_limiter(&inner.info(), policy.max_concurrency);
        Self {
            inner,
            policy,
            limiter,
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

    /// Replaces the limiter on calls in flight. By default `new` shares one per provider name and
    /// model among all `ResilientChat`s with the same `max_concurrency`.
    pub fn with_limiter(mut self, limiter: Arc<RateLimiter>) -> Self {
        self.limiter = limiter;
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
        self.jitter(self.policy.ceiling(retry))
    }

    fn jitter(&self, ceiling: Duration) -> Duration {
        let nanos = u64::try_from(ceiling.as_nanos()).unwrap_or(u64::MAX);
        if nanos == 0 {
            return Duration::ZERO;
        }
        Duration::from_nanos(self.next_u64() % nanos.saturating_add(1))
    }
}

/// A 429 that says the account has no credit left ("insufficient_quota") is not a rate limit:
/// waiting does not help, and retrying it only delays the error the operator needs to see.
fn out_of_credit(e: &ModelError) -> bool {
    matches!(e, ModelError::Status { status: 429, body } if body.contains("insufficient_quota"))
}

fn rate_limited(e: &ModelError) -> bool {
    matches!(e, ModelError::Status { status: 429, .. }) && !out_of_credit(e)
}

fn retryable(e: &ModelError) -> bool {
    if out_of_credit(e) {
        return false;
    }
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
        let rate_attempts = self.policy.rate_limit_attempts.max(1);
        let mut remind: Option<Vec<String>> = None;
        // Failures so far, by budget: 429s are counted apart from everything else.
        let mut failed = 0u32;
        let mut limited = 0u32;
        loop {
            let mut sent = request.clone();
            if let Some(keys) = &remind {
                sent.messages.push(reminder(keys));
            }
            let permit = self.limiter.acquire().await;
            let outcome = self.inner.chat(sent).await;
            match &outcome {
                Err(e) if rate_limited(e) => self.limiter.rate_limited(permit.epoch),
                Ok(_) => self.limiter.succeeded(),
                Err(_) => {}
            }
            // The place is given back before any wait.
            drop(permit);
            let (error, keys) = match outcome {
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
            let (wait, attempt, max_attempts) = if rate_limited(&error) {
                limited += 1;
                // The provider's own word, else full jitter on a longer ladder.
                let wait = match error.retry_after() {
                    Some(d) => d.min(MAX_RETRY_AFTER),
                    None => self.jitter(self.policy.rate_limit_ceiling(limited)),
                };
                (wait, limited, rate_attempts)
            } else {
                failed += 1;
                (self.delay(failed), failed, attempts)
            };
            if attempt >= max_attempts {
                return Err(error);
            }
            // Only the error kind is logged: never the reply or the prompt.
            tracing::warn!(
                purpose = ?request.purpose,
                attempt,
                max_attempts,
                error_kind = %error_kind(&error),
                retry_after_ms = error.retry_after().map(|d| d.as_millis() as u64),
                wait_ms = wait.as_millis() as u64,
                limit = self.limiter.limit(),
                "model call failed; retrying"
            );
            if keys.is_some() {
                remind = keys;
            }
            (self.sleeper)(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_429_for_an_account_without_credit_is_not_retried() {
        let out = ModelError::Status {
            status: 429,
            body: r#"{"error":{"type":"insufficient_quota"}}"#.into(),
        };
        assert!(!retryable(&out));
        assert!(!rate_limited(&out));
        let busy = ModelError::Status {
            status: 429,
            body: "Rate limit reached for requests".into(),
        };
        assert!(retryable(&busy));
        assert!(rate_limited(&busy));
    }

    #[tokio::test]
    async fn a_burst_of_429s_from_one_generation_halves_once() {
        let limiter = RateLimiter::new(8);
        let mut held = Vec::new();
        for _ in 0..8 {
            held.push(limiter.acquire().await);
        }
        for p in &held {
            limiter.rate_limited(p.epoch);
        }
        assert_eq!(limiter.limit(), 4);
        // Four places go away as their holders let go; four remain.
        drop(held);
        assert_eq!(limiter.semaphore.available_permits(), 4);
    }

    #[tokio::test]
    async fn idle_places_are_removed_at_once_and_returned_by_successes() {
        let limiter = RateLimiter::new(4);
        let p = limiter.acquire().await;
        limiter.rate_limited(p.epoch);
        assert_eq!(limiter.limit(), 2);
        // One held, three idle; two of the idle go at once.
        assert_eq!(limiter.semaphore.available_permits(), 1);
        drop(p);
        assert_eq!(limiter.semaphore.available_permits(), 2);
        limiter.succeeded();
        limiter.succeeded();
        assert_eq!(limiter.limit(), 3);
        assert_eq!(limiter.semaphore.available_permits(), 3);
    }

    #[tokio::test]
    async fn a_raise_pays_off_a_debt_before_adding_places() {
        let limiter = RateLimiter::new(4);
        let held: Vec<Permit> = vec![
            limiter.acquire().await,
            limiter.acquire().await,
            limiter.acquire().await,
            limiter.acquire().await,
        ];
        limiter.rate_limited(held[0].epoch);
        assert_eq!(limiter.limit(), 2);
        limiter.succeeded();
        limiter.succeeded();
        assert_eq!(limiter.limit(), 3);
        drop(held);
        assert_eq!(limiter.semaphore.available_permits(), 3);
    }
}
