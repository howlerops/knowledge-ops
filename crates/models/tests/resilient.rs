#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, ModelError, ProviderInfo, Purpose, RateLimiter,
    ResilientChat, RetryPolicy, Usage,
};
use serde_json::{Value, json};

/// Replies from a script, in order; records every request.
struct Script {
    replies: Mutex<VecDeque<Result<ChatResponse, ModelError>>>,
    requests: Mutex<Vec<ChatRequest>>,
}

impl Script {
    fn new(replies: Vec<Result<ChatResponse, ModelError>>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(Vec::new()),
        })
    }
    fn calls(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
    fn request(&self, i: usize) -> ChatRequest {
        self.requests.lock().unwrap()[i].clone()
    }
}

#[async_trait]
impl ChatModel for Script {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "script".into(),
            model: "script-1".into(),
            self_hosted: false,
            covered_by_agreement: true,
        }
    }
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        self.requests.lock().unwrap().push(request);
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(ModelError::Scripted("script exhausted".into())))
    }
}

fn json_ok(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage::default(),
        model: "script-1".into(),
    })
}

fn text_ok(t: &str) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: t.into(),
        json: None,
        usage: Usage::default(),
        model: "script-1".into(),
    })
}

fn status(code: u16) -> Result<ChatResponse, ModelError> {
    Err(ModelError::Status {
        status: code,
        body: "secret-body".into(),
    })
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "summary": {"type": "string"},
            "count": {"type": "integer"},
            "tags": {"type": "array"},
            "note": {"type": ["string", "null"]},
            "free": {}
        },
        "required": ["summary", "count", "tags", "note", "free"]
    })
}

fn good() -> Value {
    json!({"summary": "s", "count": 2, "tags": [], "note": null, "free": 1})
}

fn request() -> ChatRequest {
    ChatRequest::new(Purpose::Summary, "hello").with_schema(schema())
}

type Sleeps = Arc<Mutex<Vec<Duration>>>;

fn wrap(inner: Arc<Script>, policy: RetryPolicy, seed: u64) -> (ResilientChat, Sleeps) {
    let sleeps: Sleeps = Arc::default();
    let log = sleeps.clone();
    let chat = ResilientChat::new(inner, policy)
        // Not the process-wide limiter: tests must not influence each other.
        .with_limiter(RateLimiter::new(policy.max_concurrency))
        .with_seed(seed)
        .with_sleeper(Arc::new(move |d| {
            log.lock().unwrap().push(d);
            Box::pin(async {})
        }));
    (chat, sleeps)
}

fn policy() -> RetryPolicy {
    RetryPolicy::default()
}

#[test]
fn default_policy_matches_the_spec() {
    let p = RetryPolicy::default();
    assert_eq!(p.max_attempts, 3);
    assert_eq!(p.base_delay, Duration::from_millis(500));
    assert_eq!(p.max_delay, Duration::from_secs(8));
}

#[tokio::test]
async fn retries_each_retryable_kind_then_succeeds() {
    let kinds: Vec<Result<ChatResponse, ModelError>> = vec![
        Err(ModelError::Http("connection reset".into())),
        status(408),
        status(409),
        status(429),
        status(500),
        status(502),
        status(503),
        status(599),
    ];
    for first in kinds {
        let inner = Script::new(vec![first, json_ok(good())]);
        let (chat, sleeps) = wrap(inner.clone(), policy(), 1);
        let reply = chat.chat(request()).await.unwrap();
        assert_eq!(reply.json, Some(good()));
        assert_eq!(inner.calls(), 2);
        assert_eq!(sleeps.lock().unwrap().len(), 1);
        // A provider error is retried with the request unchanged.
        assert_eq!(inner.request(1), request());
    }
}

#[tokio::test]
async fn never_retries_the_other_kinds() {
    let kinds: Vec<ModelError> = vec![
        ModelError::Status {
            status: 400,
            body: String::new(),
        },
        ModelError::Status {
            status: 401,
            body: String::new(),
        },
        ModelError::Status {
            status: 403,
            body: String::new(),
        },
        ModelError::Status {
            status: 404,
            body: String::new(),
        },
        ModelError::Status {
            status: 422,
            body: String::new(),
        },
        ModelError::NotPermitted("no".into()),
        ModelError::NoFixture("x".into()),
        ModelError::Scripted("x".into()),
        ModelError::InvalidResponse("x".into()),
    ];
    for e in kinds {
        let label = format!("{e}");
        let inner = Script::new(vec![Err(e), json_ok(good())]);
        let (chat, sleeps) = wrap(inner.clone(), policy(), 1);
        let err = chat.chat(request()).await.unwrap_err();
        assert_eq!(format!("{err}"), label);
        assert_eq!(inner.calls(), 1, "{label}");
        assert!(sleeps.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn provider_errors_give_up_with_the_last_error() {
    let inner = Script::new(vec![status(503), status(502), status(500), json_ok(good())]);
    let (chat, sleeps) = wrap(inner.clone(), policy(), 1);
    let err = chat.chat(request()).await.unwrap_err();
    assert!(matches!(err, ModelError::Status { status: 500, .. }));
    assert_eq!(inner.calls(), 3);
    assert_eq!(sleeps.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn schema_violation_is_retried_with_a_reminder_and_the_second_reply_accepted() {
    let bad = json!({"summary": "LEAKED-REPLY-TEXT", "tags": [], "note": null, "free": 1});
    let inner = Script::new(vec![json_ok(bad), json_ok(good())]);
    let (chat, sleeps) = wrap(inner.clone(), policy(), 1);
    let reply = chat.chat(request()).await.unwrap();
    assert_eq!(reply.json, Some(good()));
    assert_eq!(sleeps.lock().unwrap().len(), 1);

    let first = inner.request(0);
    assert_eq!(first, request());
    let second = inner.request(1);
    assert_eq!(second.messages.len(), first.messages.len() + 1);
    assert_eq!(&second.messages[..1], &first.messages[..]);
    let added = &second.messages[1];
    assert_eq!(added.role, ko_models::ChatRole::User);
    assert_eq!(
        added.content,
        "Your previous reply did not match the required JSON schema (missing or invalid: \
         count). Reply again with a single JSON object that has every required field."
    );
    // The bad reply is never echoed back.
    assert!(!added.content.contains("LEAKED"));
}

#[tokio::test]
async fn wrong_types_count_as_violations() {
    let bad = json!({"summary": 5, "count": 1.5, "tags": {}, "note": 3, "free": null});
    let inner = Script::new(vec![json_ok(bad), json_ok(good())]);
    let (chat, _) = wrap(inner.clone(), policy(), 1);
    chat.chat(request()).await.unwrap();
    let msg = inner.request(1).messages[1].content.clone();
    assert!(
        msg.contains("(missing or invalid: summary, count, tags, note)"),
        "{msg}"
    );
    // `free` declares no type, so any value (null included) is fine; integers may be 2.0.
    let ok = json!({"summary": "", "count": 2.0, "tags": [], "note": "n", "free": null});
    let inner = Script::new(vec![json_ok(ok.clone())]);
    let (chat, _) = wrap(inner.clone(), policy(), 1);
    assert_eq!(chat.chat(request()).await.unwrap().json, Some(ok));
    assert_eq!(inner.calls(), 1);
}

#[tokio::test]
async fn a_reply_that_is_not_an_object_is_a_violation() {
    let inner = Script::new(vec![json_ok(json!([1, 2])), json_ok(good())]);
    let (chat, _) = wrap(inner.clone(), policy(), 1);
    chat.chat(request()).await.unwrap();
    assert_eq!(inner.calls(), 2);
}

#[tokio::test]
async fn gives_up_after_max_attempts_with_schema_violation_naming_the_keys() {
    let bad = || json_ok(json!({"summary": "s", "count": 1, "tags": [], "note": null}));
    let inner = Script::new(vec![bad(), bad(), bad(), json_ok(good())]);
    let (chat, sleeps) = wrap(inner.clone(), policy(), 1);
    let err = chat.chat(request()).await.unwrap_err();
    match err {
        ModelError::SchemaViolation(m) => assert_eq!(m, "missing or invalid: free"),
        other => panic!("{other:?}"),
    }
    assert_eq!(inner.calls(), 3);
    assert_eq!(sleeps.lock().unwrap().len(), 2);
    // The reminder is appended once, not stacked.
    assert_eq!(inner.request(2).messages.len(), 2);
}

#[tokio::test]
async fn a_provider_error_after_a_violation_keeps_the_reminder() {
    let bad = json!({"summary": "s"});
    let inner = Script::new(vec![json_ok(bad), status(503), json_ok(good())]);
    let (chat, _) = wrap(inner.clone(), policy(), 1);
    chat.chat(request()).await.unwrap();
    assert_eq!(inner.request(2).messages.len(), 2);
}

#[test]
fn backoff_ceiling_grows_and_is_capped() {
    let p = RetryPolicy {
        max_attempts: 10,
        base_delay: Duration::from_millis(500),
        max_delay: Duration::from_secs(8),
        ..RetryPolicy::default()
    };
    let ceilings: Vec<Duration> = (1..=8).map(|n| p.ceiling(n)).collect();
    assert_eq!(
        ceilings,
        [500, 1000, 2000, 4000, 8000, 8000, 8000, 8000].map(Duration::from_millis)
    );
    assert_eq!(p.ceiling(0), Duration::from_millis(500));
    assert_eq!(p.ceiling(u32::MAX), Duration::from_secs(8));
}

#[tokio::test]
async fn waits_are_jittered_within_the_ceiling_and_reproducible() {
    let p = RetryPolicy {
        max_attempts: 7,
        base_delay: Duration::from_millis(500),
        max_delay: Duration::from_secs(8),
        ..RetryPolicy::default()
    };
    let run = |seed: u64| async move {
        let inner = Script::new((0..7).map(|_| status(503)).collect());
        let (chat, sleeps) = wrap(inner, p, seed);
        chat.chat(request()).await.unwrap_err();
        sleeps.lock().unwrap().clone()
    };
    let a = run(7).await;
    assert_eq!(a.len(), 6);
    for (i, w) in a.iter().enumerate() {
        assert!(*w <= p.ceiling(i as u32 + 1), "{w:?} at retry {}", i + 1);
    }
    // Same seed, same waits; another seed, other waits.
    assert_eq!(a, run(7).await);
    assert_ne!(a, run(8).await);
    // Full jitter really varies (not pinned to the ceiling).
    assert!(
        a.iter()
            .enumerate()
            .any(|(i, w)| *w < p.ceiling(i as u32 + 1))
    );
}

#[tokio::test]
async fn a_request_without_a_schema_is_never_schema_checked() {
    let inner = Script::new(vec![text_ok("plain words"), text_ok("unused")]);
    let (chat, sleeps) = wrap(inner.clone(), policy(), 1);
    let req = ChatRequest::new(Purpose::Answer, "hi");
    let reply = chat.chat(req).await.unwrap();
    assert_eq!(reply.text, "plain words");
    assert_eq!(inner.calls(), 1);
    assert!(sleeps.lock().unwrap().is_empty());

    // A schema without `required` is not checked either.
    let inner = Script::new(vec![json_ok(json!({}))]);
    let (chat, _) = wrap(inner.clone(), policy(), 1);
    let req = ChatRequest::new(Purpose::Answer, "hi")
        .with_schema(json!({"type": "object", "properties": {"a": {"type": "string"}}}));
    chat.chat(req).await.unwrap();
    assert_eq!(inner.calls(), 1);
}

#[tokio::test]
async fn max_attempts_of_one_never_retries() {
    let p = RetryPolicy {
        max_attempts: 1,
        ..RetryPolicy::default()
    };
    let inner = Script::new(vec![status(503), json_ok(good())]);
    let (chat, sleeps) = wrap(inner.clone(), p, 1);
    assert!(chat.chat(request()).await.is_err());
    assert_eq!(inner.calls(), 1);
    assert!(sleeps.lock().unwrap().is_empty());
}

#[test]
fn info_is_the_inner_models() {
    let inner = Script::new(vec![]);
    let chat = ResilientChat::new(inner.clone(), policy());
    assert_eq!(chat.info(), inner.info());
}
