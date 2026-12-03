//! `ResilientChat`: retries transient provider failures and structured replies that miss a
//! required field.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::oneshot;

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

/// Caps the calls in flight to one provider credential and adapts the cap to what the provider
/// tolerates.
///
/// The limit starts at the maximum. A 429 halves it (never below one) once per drop: the 429s of
/// calls that were already in flight when it was lowered do not lower it again. Every `limit`
/// consecutive successes at the current limit raise it by one, up to the maximum. Callers above
/// the limit wait; nothing is dropped. Waiting holds nothing: a caller that is cancelled while it
/// waits releases nothing.
///
/// Waiting callers are served round-robin by tenant (spec 0064): each free place goes to the
/// next tenant in turn that has someone waiting, so one tenant's burst never keeps another
/// tenant's single call behind all of it. Within one tenant the order of arrival is kept.
pub struct RateLimiter {
    state: Mutex<LimiterState>,
}

struct LimiterState {
    max: u32,
    limit: u32,
    /// Calls holding a place. Above `limit` while a lowered limit drains.
    in_flight: u32,
    streak: u32,
    /// Counts the drops, so that one burst of 429s lowers the limit once.
    epoch: u64,
    next_id: u64,
    /// Waiters per tenant, in arrival order.
    queues: HashMap<Arc<str>, VecDeque<Waiter>>,
    /// The tenants that have waiters, in the order they are served next.
    order: VecDeque<Arc<str>>,
}

struct Waiter {
    id: u64,
    /// Sends the epoch at the time the place was granted.
    grant: oneshot::Sender<u64>,
}

impl LimiterState {
    /// Hands free places to waiters, one tenant at a time in turn.
    fn dispatch(&mut self) {
        while self.in_flight < self.limit {
            let Some(tenant) = self.order.pop_front() else {
                break;
            };
            let Some(queue) = self.queues.get_mut(&tenant) else {
                continue;
            };
            let Some(waiter) = queue.pop_front() else {
                self.queues.remove(&tenant);
                continue;
            };
            if queue.is_empty() {
                self.queues.remove(&tenant);
            } else {
                self.order.push_back(tenant);
            }
            // A receiver that is gone was cancelled; it takes no place.
            if waiter.grant.send(self.epoch).is_ok() {
                self.in_flight += 1;
            }
        }
    }

    fn enqueue(&mut self, tenant: &Arc<str>, waiter: Waiter) {
        let queue = self.queues.entry(tenant.clone()).or_default();
        if queue.is_empty() {
            self.order.push_back(tenant.clone());
        }
        queue.push_back(waiter);
    }

    /// Removes a waiter that is still queued; false when it was already granted.
    fn cancel(&mut self, tenant: &Arc<str>, id: u64) -> bool {
        let Some(queue) = self.queues.get_mut(tenant) else {
            return false;
        };
        let Some(at) = queue.iter().position(|w| w.id == id) else {
            return false;
        };
        queue.remove(at);
        if queue.is_empty() {
            self.queues.remove(tenant);
            self.order.retain(|t| t != tenant);
        }
        true
    }
}

impl RateLimiter {
    pub fn new(max: u32) -> Arc<Self> {
        let max = max.max(1);
        Arc::new(Self {
            state: Mutex::new(LimiterState {
                max,
                limit: max,
                in_flight: 0,
                streak: 0,
                epoch: 0,
                next_id: 0,
                queues: HashMap::new(),
                order: VecDeque::new(),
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

    #[cfg(test)]
    fn available(&self) -> u32 {
        let s = self.state();
        s.limit.saturating_sub(s.in_flight)
    }

    /// Waits for a place on behalf of `tenant` (an empty name is one tenant like any other).
    async fn acquire(self: &Arc<Self>, tenant: &Arc<str>) -> Permit {
        let (grant, mut granted) = oneshot::channel();
        let id = {
            let mut s = self.state();
            let id = s.next_id;
            s.next_id += 1;
            s.enqueue(tenant, Waiter { id, grant });
            s.dispatch();
            id
        };
        // If this future is dropped while waiting, the guard gives the place or the queue slot
        // back.
        let mut waiting = Waiting {
            limiter: self.clone(),
            tenant: tenant.clone(),
            id,
            pending: true,
        };
        let outcome = (&mut granted).await;
        waiting.pending = false;
        match outcome {
            Ok(epoch) => Permit {
                limiter: self.clone(),
                counted: true,
                epoch,
            },
            // The sender lives in the queue this limiter owns, so this cannot happen; a
            // permit-less guard would only mean one call goes unlimited.
            Err(_) => Permit {
                limiter: self.clone(),
                counted: false,
                epoch: self.state().epoch,
            },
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
            s.dispatch();
        }
    }

    fn rate_limited(&self, epoch: u64) {
        let mut s = self.state();
        s.streak = 0;
        if epoch != s.epoch || s.limit <= 1 {
            return;
        }
        s.limit = (s.limit / 2).max(1);
        s.epoch += 1;
    }
}

/// A caller that is queued; if dropped before it was granted, it leaves the queue (or hands back
/// a place that was granted in the same instant).
struct Waiting {
    limiter: Arc<RateLimiter>,
    tenant: Arc<str>,
    id: u64,
    pending: bool,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if !self.pending {
            return;
        }
        let mut s = self.limiter.state();
        if !s.cancel(&self.tenant, self.id) {
            // Granted, but the caller never took it.
            s.in_flight = s.in_flight.saturating_sub(1);
            s.dispatch();
        }
    }
}

/// A place among the calls in flight; released on drop.
struct Permit {
    limiter: Arc<RateLimiter>,
    counted: bool,
    epoch: u64,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if self.counted {
            let mut s = self.limiter.state();
            s.in_flight = s.in_flight.saturating_sub(1);
            s.dispatch();
        }
    }
}

type LimiterKey = (String, String, String, u32);

#[derive(Default)]
struct Registry {
    /// Weak: a limiter nobody uses any more is gone, so the map does not grow with every scope
    /// ever seen.
    map: HashMap<LimiterKey, Weak<RateLimiter>>,
    /// Limiters that were lowered when their last user went away. A limiter at its maximum with
    /// nobody waiting holds nothing worth keeping; a lowered one remembers what the provider
    /// tolerates, and the runtime builds a new `ResilientChat` for every request. Bounded.
    kept: VecDeque<Arc<RateLimiter>>,
}

/// Most lowered limiters kept for a scope that currently has no user.
const MAX_KEPT: usize = 256;

fn registry() -> MutexGuard<'static, Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

impl Registry {
    fn prune(&mut self) {
        self.kept.retain(|l| l.limit() < l.max());
        self.map.retain(|_, w| w.strong_count() > 0);
    }
}

/// One limiter per credential scope, provider and model, shared by every `ResilientChat` built for
/// it: the runtime builds a `ResilientChat` for each request, and the limit must outlive them.
fn shared_limiter(info: &ProviderInfo, max: u32, scope: &str) -> (LimiterKey, Arc<RateLimiter>) {
    let key = (
        scope.to_owned(),
        info.name.clone(),
        info.model.clone(),
        max.max(1),
    );
    let mut reg = registry();
    reg.prune();
    if let Some(found) = reg.map.get(&key).and_then(Weak::upgrade) {
        return (key, found);
    }
    let limiter = RateLimiter::new(max);
    reg.map.insert(key.clone(), Arc::downgrade(&limiter));
    (key, limiter)
}

/// Called when a `ResilientChat` goes away: a lowered limiter is kept for the next one.
fn keep_if_lowered(limiter: &Arc<RateLimiter>) {
    if limiter.limit() >= limiter.max() {
        return;
    }
    let mut reg = registry();
    if reg.kept.iter().any(|l| Arc::ptr_eq(l, limiter)) {
        return;
    }
    reg.kept.push_back(limiter.clone());
    while reg.kept.len() > MAX_KEPT {
        reg.kept.pop_front();
    }
}

/// How many limiters the process-wide map has an entry for (live or not yet pruned). For tests of
/// the pruning; not part of the stable API.
#[doc(hidden)]
pub fn limiter_registry_len() -> usize {
    registry().map.len()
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
    /// Who waits in the limiter's round-robin (empty: one anonymous tenant).
    tenant: Arc<str>,
    clock: Clock,
}

/// The function `ResilientChat` reads the time from, to turn a dated `Retry-After` into a wait.
pub type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

impl Drop for ResilientChat {
    fn drop(&mut self) {
        keep_if_lowered(&self.limiter);
    }
}

impl ResilientChat {
    pub fn new(inner: Arc<dyn ChatModel>, policy: RetryPolicy) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        let (_, limiter) = shared_limiter(&inner.info(), policy.max_concurrency, "");
        Self {
            inner,
            policy,
            limiter,
            tenant: Arc::from(""),
            clock: Arc::new(SystemTime::now),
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

    /// Puts this wrapper under the limiter of a credential scope: an opaque name for whoever owns
    /// the provider's rate limit (a tenant that brought its own key). Wrappers with the same scope,
    /// provider name, model and `max_concurrency` share one limiter; the default empty scope is the
    /// platform's shared one. Never put a key, or anything derived from one, in the scope.
    pub fn with_limit_scope(mut self, scope: impl AsRef<str>) -> Self {
        let (_, limiter) = shared_limiter(
            &self.inner.info(),
            self.policy.max_concurrency,
            scope.as_ref(),
        );
        self.limiter = limiter;
        self
    }

    /// Names the tenant this wrapper calls for. Callers waiting on one limiter are served
    /// round-robin by this name, so a burst from one tenant does not hold up another's call.
    pub fn with_tenant(mut self, tenant: impl AsRef<str>) -> Self {
        self.tenant = Arc::from(tenant.as_ref());
        self
    }

    /// Replaces the clock used to turn a dated `Retry-After` into a wait (tests must).
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// The limiter this wrapper waits on.
    pub fn limiter(&self) -> Arc<RateLimiter> {
        self.limiter.clone()
    }

    /// Replaces the limiter on calls in flight. By default `new` shares one per provider name and
    /// model among all `ResilientChat`s with the same `max_concurrency` (and credential scope, see
    /// `with_limit_scope`).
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
            let permit = self.limiter.acquire(&self.tenant).await;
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
                let wait = match error.retry_after_at((self.clock)()) {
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
                retry_after_ms = error.retry_after_at((self.clock)()).map(|d| d.as_millis() as u64),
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

    fn who() -> Arc<str> {
        Arc::from("t")
    }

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
            held.push(limiter.acquire(&who()).await);
        }
        for p in &held {
            limiter.rate_limited(p.epoch);
        }
        assert_eq!(limiter.limit(), 4);
        // Four places go away as their holders let go; four remain.
        drop(held);
        assert_eq!(limiter.available(), 4);
    }

    #[tokio::test]
    async fn idle_places_are_removed_at_once_and_returned_by_successes() {
        let limiter = RateLimiter::new(4);
        let p = limiter.acquire(&who()).await;
        limiter.rate_limited(p.epoch);
        assert_eq!(limiter.limit(), 2);
        // One held, three idle; two of the idle go at once.
        assert_eq!(limiter.available(), 1);
        drop(p);
        assert_eq!(limiter.available(), 2);
        limiter.succeeded();
        limiter.succeeded();
        assert_eq!(limiter.limit(), 3);
        assert_eq!(limiter.available(), 3);
    }

    #[tokio::test]
    async fn a_raise_pays_off_a_debt_before_adding_places() {
        let limiter = RateLimiter::new(4);
        let held: Vec<Permit> = vec![
            limiter.acquire(&who()).await,
            limiter.acquire(&who()).await,
            limiter.acquire(&who()).await,
            limiter.acquire(&who()).await,
        ];
        limiter.rate_limited(held[0].epoch);
        assert_eq!(limiter.limit(), 2);
        limiter.succeeded();
        limiter.succeeded();
        assert_eq!(limiter.limit(), 3);
        drop(held);
        assert_eq!(limiter.available(), 3);
    }
}
