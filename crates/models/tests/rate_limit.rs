//! Spec 0058: concurrency limit, `Retry-After`, and the separate budget for 429s. Nothing here
//! sleeps: waits go to an injected sleeper that records them and returns at once.
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, ModelError, ProviderInfo, Purpose, RateLimiter,
    ResilientChat, RetryPolicy, Usage,
};
use tokio::sync::Notify;

fn info() -> ProviderInfo {
    ProviderInfo {
        name: "rate".into(),
        model: "rate-1".into(),
        self_hosted: false,
        covered_by_agreement: true,
    }
}

fn ok() -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: "fine".into(),
        json: None,
        usage: Usage::default(),
        model: "rate-1".into(),
    })
}

fn status(code: u16) -> Result<ChatResponse, ModelError> {
    Err(ModelError::Status {
        status: code,
        body: "body".into(),
    })
}

fn limited_after(d: Duration) -> Result<ChatResponse, ModelError> {
    Err(ModelError::status_with_retry_after(
        429,
        "slow down".into(),
        Some(d),
    ))
}

fn req(tag: &str) -> ChatRequest {
    ChatRequest::new(Purpose::Answer, tag)
}

type Sleeps = Arc<Mutex<Vec<Duration>>>;

fn wrap(inner: Arc<dyn ChatModel>, policy: RetryPolicy) -> (ResilientChat, Sleeps) {
    let sleeps: Sleeps = Arc::default();
    let log = sleeps.clone();
    let chat = ResilientChat::new(inner, policy)
        .with_limiter(RateLimiter::new(policy.max_concurrency))
        .with_seed(3)
        .with_sleeper(Arc::new(move |d| {
            log.lock().unwrap().push(d);
            Box::pin(async {})
        }));
    (chat, sleeps)
}

/// Replies in order; the reply to every call after the script is `ok`.
struct Script {
    replies: Mutex<VecDeque<Result<ChatResponse, ModelError>>>,
    calls: AtomicUsize,
}

impl Script {
    fn new(replies: Vec<Result<ChatResponse, ModelError>>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            calls: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl ChatModel for Script {
    fn info(&self) -> ProviderInfo {
        info()
    }
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, ModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.replies.lock().unwrap().pop_front().unwrap_or_else(ok)
    }
}

/// Counts calls in flight and the most there ever were; each call yields a few times so that
/// others get to run while it is "in flight". Records the order calls start and finish.
#[derive(Default)]
struct Gauge {
    now: AtomicUsize,
    peak: AtomicUsize,
    started: Mutex<Vec<String>>,
    finished: Mutex<Vec<String>>,
}

#[async_trait]
impl ChatModel for Gauge {
    fn info(&self) -> ProviderInfo {
        info()
    }
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let tag = request.messages[0].content.clone();
        self.started.lock().unwrap().push(tag.clone());
        let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(n, Ordering::SeqCst);
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        self.now.fetch_sub(1, Ordering::SeqCst);
        self.finished.lock().unwrap().push(tag);
        ok()
    }
}

fn policy(max_concurrency: u32) -> RetryPolicy {
    RetryPolicy::default().with_max_concurrency(max_concurrency)
}

#[test]
fn defaults_match_the_spec() {
    let p = RetryPolicy::default();
    assert_eq!(p.max_concurrency, 8);
    assert_eq!(p.rate_limit_attempts, 6);
    assert_eq!(p.rate_limit_base_delay, Duration::from_secs(2));
    assert_eq!(p.rate_limit_max_delay, Duration::from_secs(30));
    let ceilings: Vec<u64> = (1..=6).map(|n| p.rate_limit_ceiling(n).as_secs()).collect();
    assert_eq!(ceilings, [2, 4, 8, 16, 30, 30]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_limit_is_never_exceeded() {
    for max in [1u32, 3] {
        let inner = Arc::new(Gauge::default());
        let (chat, _) = wrap(inner.clone(), policy(max));
        let chat = Arc::new(chat);
        let mut tasks = Vec::new();
        for i in 0..12 {
            let chat = chat.clone();
            tasks.push(tokio::spawn(async move {
                chat.chat(req(&format!("c{i}"))).await.unwrap();
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(inner.peak.load(Ordering::SeqCst), max as usize);
        assert_eq!(inner.finished.lock().unwrap().len(), 12);
    }
}

#[tokio::test]
async fn a_429_halves_the_limit_and_successes_restore_it() {
    let limiter = RateLimiter::new(8);
    let inner = Script::new(vec![status(429)]);
    let (chat, _) = wrap(inner, policy(8));
    let chat = chat.with_limiter(limiter.clone());
    assert_eq!(limiter.limit(), 8);
    chat.chat(req("a")).await.unwrap();
    // The 429 halved it, and the retry's success is the first of four at that limit.
    assert_eq!(limiter.limit(), 4);
    for _ in 0..3 {
        chat.chat(req("a")).await.unwrap();
    }
    assert_eq!(limiter.limit(), 5);
    // 5 more at 5, 6 at 6, 7 at 7: 18 in all from 5 to 8.
    for _ in 0..(5 + 6 + 7) {
        chat.chat(req("a")).await.unwrap();
    }
    assert_eq!(limiter.limit(), 8);
    for _ in 0..20 {
        chat.chat(req("a")).await.unwrap();
    }
    assert_eq!(limiter.limit(), 8);
    assert_eq!(limiter.max(), 8);
}

#[tokio::test]
async fn the_limit_never_falls_below_one_and_calls_still_get_through() {
    let limiter = RateLimiter::new(2);
    let inner = Script::new((0..8).map(|_| status(429)).collect());
    let (chat, _) = wrap(inner.clone(), policy(2));
    let chat = chat.with_limiter(limiter.clone());
    chat.chat(req("a")).await.unwrap_err();
    assert_eq!(limiter.limit(), 1);
    assert_eq!(inner.calls.load(Ordering::SeqCst), 6);
    // One success at a limit of one raises it again.
    chat.chat(req("a")).await.unwrap();
    assert_eq!(limiter.limit(), 2);
}

#[tokio::test]
async fn retry_after_is_the_wait_used() {
    let inner = Script::new(vec![
        limited_after(Duration::from_secs(7)),
        limited_after(Duration::from_millis(1500)),
        limited_after(Duration::from_secs(0)),
    ]);
    let (chat, sleeps) = wrap(inner, RetryPolicy::default());
    chat.chat(req("a")).await.unwrap();
    assert_eq!(
        *sleeps.lock().unwrap(),
        [
            Duration::from_secs(7),
            Duration::from_millis(1500),
            Duration::ZERO
        ]
    );
}

#[tokio::test]
async fn an_absurd_retry_after_is_capped() {
    let inner = Script::new(vec![limited_after(Duration::from_secs(86_400))]);
    let (chat, sleeps) = wrap(inner, RetryPolicy::default());
    chat.chat(req("a")).await.unwrap();
    assert_eq!(*sleeps.lock().unwrap(), [Duration::from_secs(120)]);
}

#[tokio::test]
async fn without_retry_after_a_429_backs_off_from_the_rate_limit_base() {
    let inner = Script::new((0..5).map(|_| status(429)).collect());
    let p = RetryPolicy::default();
    let (chat, sleeps) = wrap(inner.clone(), p);
    chat.chat(req("a")).await.unwrap();
    let waits = sleeps.lock().unwrap().clone();
    assert_eq!(waits.len(), 5);
    for (i, w) in waits.iter().enumerate() {
        assert!(*w <= p.rate_limit_ceiling(i as u32 + 1), "{w:?} at {i}");
    }
    // Longer than the 8 s cap of the ordinary ladder is possible only on this one.
    assert!(p.rate_limit_ceiling(5) > p.max_delay);
}

#[tokio::test]
async fn rate_limit_attempts_have_their_own_budget() {
    // Five 429s then success: well past max_attempts (3), within the 6 for rate limits.
    let inner = Script::new((0..5).map(|_| status(429)).collect());
    let (chat, sleeps) = wrap(inner.clone(), RetryPolicy::default());
    chat.chat(req("a")).await.unwrap();
    assert_eq!(inner.calls.load(Ordering::SeqCst), 6);
    assert_eq!(sleeps.lock().unwrap().len(), 5);

    // Six 429s exhaust it: six calls, five waits, the last error.
    let inner = Script::new((0..9).map(|_| status(429)).collect());
    let (chat, sleeps) = wrap(inner.clone(), RetryPolicy::default());
    let err = chat.chat(req("a")).await.unwrap_err();
    assert!(matches!(err, ModelError::Status { status: 429, .. }));
    assert_eq!(inner.calls.load(Ordering::SeqCst), 6);
    assert_eq!(sleeps.lock().unwrap().len(), 5);
}

#[tokio::test]
async fn other_errors_keep_their_budget_and_429s_do_not_spend_it() {
    // 503, 429, 503, 429 then success: two of each, within both budgets.
    let inner = Script::new(vec![status(503), status(429), status(503), status(429)]);
    let (chat, _) = wrap(inner.clone(), RetryPolicy::default());
    chat.chat(req("a")).await.unwrap();
    assert_eq!(inner.calls.load(Ordering::SeqCst), 5);

    // A third non-429 failure ends it, however few 429s came between.
    let inner = Script::new(vec![
        status(503),
        status(429),
        status(503),
        status(429),
        status(503),
    ]);
    let (chat, _) = wrap(inner.clone(), RetryPolicy::default());
    let err = chat.chat(req("a")).await.unwrap_err();
    assert!(matches!(err, ModelError::Status { status: 503, .. }));
    assert_eq!(inner.calls.load(Ordering::SeqCst), 5);

    // Many 429s do not use up the budget for other errors.
    let mut replies: Vec<_> = (0..4).map(|_| status(429)).collect();
    replies.push(status(503));
    let inner = Script::new(replies);
    let (chat, _) = wrap(inner.clone(), RetryPolicy::default());
    chat.chat(req("a")).await.unwrap();
    assert_eq!(inner.calls.load(Ordering::SeqCst), 6);
}

#[tokio::test]
async fn with_a_limit_of_one_calls_finish_in_arrival_order() {
    let inner = Arc::new(Gauge::default());
    let (chat, _) = wrap(inner.clone(), policy(1));
    let chat = Arc::new(chat);
    let mut tasks = Vec::new();
    for i in 0..8 {
        let chat = chat.clone();
        tasks.push(tokio::spawn(async move {
            chat.chat(req(&format!("c{i}"))).await.unwrap();
        }));
        // Let it reach the queue before the next one is spawned.
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
    }
    for t in tasks {
        t.await.unwrap();
    }
    let expected: Vec<String> = (0..8).map(|i| format!("c{i}")).collect();
    assert_eq!(*inner.finished.lock().unwrap(), expected);
    assert_eq!(*inner.started.lock().unwrap(), expected);
}

/// Blocks every call until released.
struct Held {
    release: Notify,
    now: AtomicUsize,
    peak: AtomicUsize,
    started: AtomicUsize,
}

#[async_trait]
impl ChatModel for Held {
    fn info(&self) -> ProviderInfo {
        info()
    }
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, ModelError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(n, Ordering::SeqCst);
        self.release.notified().await;
        self.now.fetch_sub(1, Ordering::SeqCst);
        ok()
    }
}

async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn cancelling_a_waiting_caller_releases_nothing_it_does_not_hold() {
    let inner = Arc::new(Held {
        release: Notify::new(),
        now: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        started: AtomicUsize::new(0),
    });
    let (chat, _) = wrap(inner.clone(), policy(1));
    let chat = Arc::new(chat);
    let spawn = |tag: &'static str| {
        let chat = chat.clone();
        tokio::spawn(async move { chat.chat(req(tag)).await })
    };
    let a = spawn("a");
    settle().await;
    let b = spawn("b");
    settle().await;
    assert_eq!(inner.started.load(Ordering::SeqCst), 1);

    // B waits; cancel it. A still holds the only place, so a new caller still waits.
    b.abort();
    assert!(b.await.unwrap_err().is_cancelled());
    let c = spawn("c");
    settle().await;
    assert_eq!(inner.started.load(Ordering::SeqCst), 1);

    // Cancelling the holder frees its place for the next caller, exactly once.
    a.abort();
    assert!(a.await.unwrap_err().is_cancelled());
    settle().await;
    assert_eq!(inner.started.load(Ordering::SeqCst), 2);
    inner.release.notify_one();
    c.await.unwrap().unwrap();
    // C was the second call to start (A's cancelled call counts as started), never a third.
    assert_eq!(inner.started.load(Ordering::SeqCst), 2);
}
