//! Spec 0064: limiters follow the credential scope; waiting callers are served round-robin by
//! tenant; a dated `Retry-After` is honoured. Nothing here sleeps.
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, ModelError, OpenAiCompatChat, ProviderInfo, Purpose,
    RateLimiter, ResilientChat, RetryPolicy, Usage,
};
use tokio::sync::Semaphore;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn ok() -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: "fine".into(),
        json: None,
        usage: Usage::default(),
        model: "m".into(),
    })
}

fn req(tag: &str) -> ChatRequest {
    ChatRequest::new(Purpose::Answer, tag)
}

/// Each test names its own provider so that tests in this process never share a limiter by
/// accident.
struct Scripted {
    name: &'static str,
    replies: Mutex<VecDeque<Result<ChatResponse, ModelError>>>,
    calls: AtomicUsize,
}

impl Scripted {
    fn new(name: &'static str, replies: Vec<Result<ChatResponse, ModelError>>) -> Arc<Self> {
        Arc::new(Self {
            name,
            replies: Mutex::new(replies.into()),
            calls: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl ChatModel for Scripted {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: self.name.into(),
            model: "m".into(),
            self_hosted: false,
            covered_by_agreement: true,
        }
    }
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, ModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.replies.lock().unwrap().pop_front().unwrap_or_else(ok)
    }
}

fn status_429() -> Result<ChatResponse, ModelError> {
    Err(ModelError::Status {
        status: 429,
        body: "slow down".into(),
    })
}

type Sleeps = Arc<Mutex<Vec<Duration>>>;

fn quick(chat: ResilientChat) -> (ResilientChat, Sleeps) {
    let sleeps: Sleeps = Arc::default();
    let log = sleeps.clone();
    let chat = chat.with_seed(1).with_sleeper(Arc::new(move |d| {
        log.lock().unwrap().push(d);
        Box::pin(async {})
    }));
    (chat, sleeps)
}

fn policy() -> RetryPolicy {
    RetryPolicy::default().with_max_concurrency(8)
}

#[tokio::test]
async fn two_scopes_do_not_affect_each_others_limit() {
    let mine = Scripted::new("scopes-a", vec![status_429()]);
    let (a, _) = quick(ResilientChat::new(mine, policy()).with_limit_scope("tenant:a"));
    let other = Scripted::new("scopes-a", vec![]);
    let (b, _) = quick(ResilientChat::new(other, policy()).with_limit_scope("tenant:b"));
    let platform = Scripted::new("scopes-a", vec![]);
    let (shared, _) = quick(ResilientChat::new(platform, policy()));
    assert!(!Arc::ptr_eq(&a.limiter(), &b.limiter()));
    assert!(!Arc::ptr_eq(&a.limiter(), &shared.limiter()));
    a.chat(req("x")).await.unwrap();
    assert_eq!(a.limiter().limit(), 4);
    assert_eq!(b.limiter().limit(), 8);
    assert_eq!(shared.limiter().limit(), 8);
}

#[tokio::test]
async fn one_scope_shared_by_two_wrappers_shares_its_limit() {
    let first = Scripted::new("scopes-b", vec![status_429()]);
    let (a, _) = quick(ResilientChat::new(first, policy()).with_limit_scope("tenant:a"));
    let second = Scripted::new("scopes-b", vec![]);
    let (b, _) = quick(ResilientChat::new(second, policy()).with_limit_scope("tenant:a"));
    assert!(Arc::ptr_eq(&a.limiter(), &b.limiter()));
    a.chat(req("x")).await.unwrap();
    assert_eq!(b.limiter().limit(), 4);
    // The provider is part of the key: the same scope on another provider is another limiter.
    let elsewhere = Scripted::new("scopes-b-other", vec![]);
    let (c, _) = quick(ResilientChat::new(elsewhere, policy()).with_limit_scope("tenant:a"));
    assert!(!Arc::ptr_eq(&a.limiter(), &c.limiter()));
}

#[tokio::test]
async fn an_unused_scope_is_dropped_and_a_lowered_one_is_remembered() {
    // Never lowered: nobody holds it once the wrapper is gone.
    let model = Scripted::new("scopes-c", vec![]);
    let (chat, _) = quick(ResilientChat::new(model.clone(), policy()).with_limit_scope("gone"));
    chat.chat(req("x")).await.unwrap();
    let weak = Arc::downgrade(&chat.limiter());
    assert!(weak.upgrade().is_some());
    drop(chat);
    assert!(weak.upgrade().is_none());

    // Lowered: kept for the next wrapper of the scope (the runtime builds one per request).
    let model = Scripted::new("scopes-c", vec![status_429()]);
    let (chat, _) = quick(ResilientChat::new(model, policy()).with_limit_scope("hurt"));
    chat.chat(req("x")).await.unwrap();
    assert_eq!(chat.limiter().limit(), 4);
    drop(chat);
    let model = Scripted::new("scopes-c", vec![]);
    let (again, _) = quick(ResilientChat::new(model, policy()).with_limit_scope("hurt"));
    assert_eq!(again.limiter().limit(), 4);
}

/// A model that holds each call until the test lets one go, and records the order calls start in.
struct Held {
    started: Mutex<Vec<String>>,
    gate: Semaphore,
}

#[async_trait]
impl ChatModel for Held {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "scopes-held".into(),
            model: "m".into(),
            self_hosted: false,
            covered_by_agreement: true,
        }
    }
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        self.started
            .lock()
            .unwrap()
            .push(request.messages[0].content.clone());
        self.gate.acquire().await.unwrap().forget();
        ok()
    }
}

async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn waiting_tenants_are_served_round_robin_and_each_in_arrival_order() {
    let model = Arc::new(Held {
        started: Mutex::default(),
        gate: Semaphore::new(0),
    });
    let limiter = RateLimiter::new(1);
    let build = |tenant: &str| {
        Arc::new(
            ResilientChat::new(model.clone(), policy().with_max_concurrency(1))
                .with_limiter(limiter.clone())
                .with_tenant(tenant),
        )
    };
    let (big, small) = (build("big"), build("small"));
    let mut tasks = Vec::new();
    // One tenant's burst of 200 ...
    for i in 0..200 {
        let chat = big.clone();
        tasks.push(tokio::spawn(async move {
            chat.chat(req(&format!("big{i:03}"))).await.unwrap();
        }));
        // Spawned tasks run in order of spawning on this runtime; let each queue up.
        if i % 20 == 0 {
            settle().await;
        }
    }
    settle().await;
    // ... and then another tenant's single call.
    let chat = small.clone();
    tasks.push(tokio::spawn(async move {
        chat.chat(req("small")).await.unwrap();
    }));
    settle().await;
    assert_eq!(model.started.lock().unwrap().as_slice(), ["big000"]);
    // Let calls finish one at a time and watch who is served next.
    for _ in 0..200 {
        model.gate.add_permits(1);
        settle().await;
    }
    model.gate.add_permits(1);
    for t in tasks {
        t.await.unwrap();
    }
    let started = model.started.lock().unwrap().clone();
    assert_eq!(started.len(), 201);
    // The big tenant had the place, then the turn passes: the small call is next but one at most.
    let at = started.iter().position(|t| t == "small").unwrap();
    assert!(at <= 2, "small call started at position {at}");
    // Within the big tenant, arrival order is kept.
    let big_calls: Vec<&String> = started.iter().filter(|t| t.starts_with("big")).collect();
    let mut sorted = big_calls.clone();
    sorted.sort();
    assert_eq!(big_calls, sorted);
}

#[tokio::test]
async fn a_cancelled_waiter_gives_up_its_place_in_the_queue() {
    let model = Arc::new(Held {
        started: Mutex::default(),
        gate: Semaphore::new(0),
    });
    let limiter = RateLimiter::new(1);
    let chat = Arc::new(
        ResilientChat::new(model.clone(), policy().with_max_concurrency(1))
            .with_limiter(limiter.clone())
            .with_tenant("t"),
    );
    let first = {
        let chat = chat.clone();
        tokio::spawn(async move { chat.chat(req("first")).await })
    };
    settle().await;
    let doomed = {
        let chat = chat.clone();
        tokio::spawn(async move { chat.chat(req("doomed")).await })
    };
    let last = {
        let chat = chat.clone();
        tokio::spawn(async move { chat.chat(req("last")).await })
    };
    settle().await;
    doomed.abort();
    let _ = doomed.await;
    model.gate.add_permits(1);
    settle().await;
    model.gate.add_permits(1);
    first.await.unwrap().unwrap();
    last.await.unwrap().unwrap();
    assert_eq!(model.started.lock().unwrap().as_slice(), ["first", "last"]);
}

async fn wait_after_429_with(header: &str) -> Duration {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", header)
                .set_body_string("limit"),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "model": "m-1",
            "choices": [{"message": {"content": "fine"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1}
        })))
        .mount(&server)
        .await;
    let inner = Arc::new(OpenAiCompatChat::new(server.uri(), None, "m-1"));
    let now = UNIX_EPOCH + Duration::from_secs(1_792_567_680 - 40);
    let (chat, sleeps) = quick(
        ResilientChat::new(inner, policy())
            .with_limiter(RateLimiter::new(8))
            .with_clock(Arc::new(move || -> SystemTime { now })),
    );
    chat.chat(req("x")).await.unwrap();
    let waits = sleeps.lock().unwrap().clone();
    assert_eq!(waits.len(), 1);
    waits[0]
}

#[tokio::test]
async fn a_dated_retry_after_sets_the_wait_from_the_injected_clock() {
    // 40 seconds before the date.
    assert_eq!(
        wait_after_429_with("Wed, 21 Oct 2026 07:28:00 GMT").await,
        Duration::from_secs(40)
    );
    // A date in the past is no wait at all.
    assert_eq!(
        wait_after_429_with("Wed, 21 Oct 2026 07:00:00 GMT").await,
        Duration::from_secs(0)
    );
    // Further away than the cap: cut to it.
    assert_eq!(
        wait_after_429_with("Wed, 21 Oct 2026 09:00:00 GMT").await,
        Duration::from_secs(120)
    );
    // Nonsense is ignored: the ordinary jittered backoff, at most the base of the ladder.
    let waited = wait_after_429_with("some time next week").await;
    assert!(waited <= Duration::from_secs(2), "{waited:?}");
}
