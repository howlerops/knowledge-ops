#![allow(clippy::unwrap_used)]
mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use ko_control::Metric;
use ko_kernel::*;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, ModelError, ModelSet, ProviderInfo, Purpose, RetryPolicy,
    Usage,
};
use ko_worker::{Job, JobQueue, NewTenant, Runtime, Worker};
use serde_json::{Value, json};

fn reply(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage {
            input_tokens: INPUT,
            output_tokens: OUTPUT,
        },
        model: "script".into(),
    })
}

/// Replies from a queue, whatever is asked.
struct Queued(Mutex<VecDeque<Result<ChatResponse, ModelError>>>);

#[async_trait]
impl ChatModel for Queued {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "queued".into(),
            model: "queued".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, ModelError> {
        self.0
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(ModelError::Scripted("queue empty".into())))
    }
}

#[tokio::test]
async fn retried_calls_are_metered() {
    // A reply that misses a required field (it cost tokens), a provider failure (it did not),
    // then a good reply: two replies were paid for, three attempts were made.
    let chat = Arc::new(Queued(Mutex::new(VecDeque::from([
        reply(json!({"summary": 1})),
        Err(ModelError::Status {
            status: 503,
            body: String::new(),
        }),
        reply(json!({"summary": "ok"})),
    ]))));
    let rt = Runtime::in_memory(ModelSet::offline(chat.clone())).with_chat_retry(instant_retries());
    let admin = admin_person("Ada");
    let tenant = rt
        .provision(
            NewTenant {
                slug: "acme-co".into(),
                name: "acme-co".into(),
                region: Region::new("us-east"),
                domains: vec!["acme-co.example".into()],
                regulated: false,
                admin,
            },
            ts(),
        )
        .await
        .unwrap();
    let t = rt.tenant(tenant.id).await.unwrap();

    let request = ChatRequest::new(Purpose::Summary, "hi").with_schema(json!({
        "type": "object",
        "properties": {"summary": {"type": "string"}},
        "required": ["summary"]
    }));
    let got = t.models.chat.chat(request).await.unwrap();
    assert_eq!(got.json, Some(json!({"summary": "ok"})));
    assert!(chat.0.lock().unwrap().is_empty());

    let totals = rt.meter().totals(tenant.id, epoch(), far_future()).await;
    assert_eq!(totals[&Metric::InputTokens], 2 * INPUT);
    assert_eq!(totals[&Metric::OutputTokens], 2 * OUTPUT);
}

/// Delegates to the env's mock, except that the first `fail_first` summary requests come back
/// without their `summary` field.
struct BreakSummaries {
    inner: Arc<dyn ChatModel>,
    fail_first: usize,
    summaries: AtomicUsize,
}

#[async_trait]
impl ChatModel for BreakSummaries {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        if request.purpose == Purpose::Summary
            && self.summaries.fetch_add(1, Ordering::SeqCst) < self.fail_first
        {
            return reply(json!({}));
        }
        self.inner.chat(request).await
    }
}

#[tokio::test]
async fn ingest_survives_one_unsummarisable_pack() {
    let mut e = env();
    // Three attempts is the default policy: the first pack's summary fails all of them.
    let broken = Arc::new(BreakSummaries {
        inner: e.chat.clone(),
        fail_first: RetryPolicy::default().max_attempts as usize,
        summaries: AtomicUsize::new(0),
    });
    e.models = ModelSet::offline(broken.clone());
    e.rt = e.runtime(Setup::default());
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone());

    let src = t.source("Acme pays net 30", Some(t.admin)).await;
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
        1,
    )]));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    assert_eq!(worker.run_until_idle(ts()).await, 1);

    // The job finished: not retried, not dead, the knowledge is there.
    assert_eq!(e.queue.pending().await, 0);
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(t.claims().await.len(), 1);
    assert_eq!(e.totals(t.id()).await[&Metric::SourcesIngested], 1);

    // One pack was given up on after its three attempts; every other pack was built.
    let packs = t.all::<Pack>().await.len();
    assert!(packs >= 1, "the other packs are built");
    let summary_calls = e
        .chat
        .requests()
        .iter()
        .filter(|r| r.purpose == Purpose::Summary)
        .count();
    // The broken ones never reached the env's mock: `packs` good calls on top of nothing.
    assert_eq!(summary_calls, packs);
    assert_eq!(broken.summaries.load(Ordering::SeqCst), packs + 3);
}
