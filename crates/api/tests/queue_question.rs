#![allow(clippy::unwrap_used)]
//! Spec 0136: a save asks the queue one question about its tenant; it does not list every
//! tenant's jobs. A counting queue stands in for a deployment with a long queue.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::http::StatusCode;
use common::*;
use ko_kernel::TenantId;
use ko_models::{ChatRequest, Purpose};
use ko_worker::{Job, JobQueue, MemoryQueue, QueueError, QueuedJob};
use serde_json::{Value, json};

/// A memory queue that counts the two ways of asking whether work is waiting.
#[derive(Default)]
struct CountingQueue {
    inner: MemoryQueue,
    lists: AtomicUsize,
    asks: AtomicUsize,
}

#[async_trait]
impl JobQueue for CountingQueue {
    async fn enqueue(&self, job: Job) -> Result<u64, QueueError> {
        self.inner.enqueue(job).await
    }
    async fn next(&self) -> Option<QueuedJob> {
        self.inner.next().await
    }
    async fn done(&self, id: u64) {
        self.inner.done(id).await
    }
    async fn failed(&self, id: u64, error: String) {
        self.inner.failed(id, error).await
    }
    async fn dead(&self) -> Vec<(QueuedJob, String)> {
        self.inner.dead().await
    }
    async fn pending(&self) -> usize {
        self.inner.pending().await
    }
    async fn unfinished(&self) -> Vec<QueuedJob> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        self.inner.unfinished().await
    }
    async fn has_unfinished(&self, tenant: TenantId) -> bool {
        self.asks.fetch_add(1, Ordering::SeqCst);
        self.inner.has_unfinished(tenant).await
    }
}

fn model(req: &ChatRequest) -> Option<Result<Value, String>> {
    match req.purpose {
        Purpose::Router => Some(Ok(json!({
            "ack": "Got it.", "plan": "answer", "clarifying_question": null,
            "search_terms": [], "types": [],
            "standalone_question": "", "intent": "statement", "noted": "Acme pays net 45"
        }))),
        Purpose::Extraction => Some(Ok(json!({ "entities": [], "claims": [], "questions": [] }))),
        _ => None,
    }
}

fn world(queue: Arc<CountingQueue>) -> World {
    World::with_options(WorldOptions {
        vault: true,
        manual_worker: true,
        queue: Some(queue),
        ..WorldOptions::default()
    })
}

#[tokio::test]
async fn a_chat_save_asks_for_its_tenant_and_lists_nothing() {
    let queue = Arc::new(CountingQueue::default());
    let w = world(queue.clone());
    *w.hook.lock().unwrap() = Some(Box::new(model));
    let f = w.tenant("acme").await;
    let (_, token) = w.member(&f, "Bea", None, &["member"]).await;
    // Another tenant's job waits: the answer for this one must not notice it.
    queue
        .enqueue(Job::FindGaps {
            tenant: TenantId::new(),
        })
        .await
        .unwrap();

    let r = w.post("/v1/threads", &token, json!({})).await;
    let thread = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .post(
            &format!("/v1/threads/{thread}/ask"),
            &token,
            json!({ "message": "Acme pays net 45" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let capture = parse_sse(&r.text())
        .iter()
        .find(|(e, _)| e == "capture")
        .expect("a capture is offered")
        .1["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let lists_before = queue.lists.load(Ordering::SeqCst);
    let asks_before = queue.asks.load(Ordering::SeqCst);

    let r = w
        .post(&format!("/v1/captures/{capture}/save"), &token, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // The save queued its own job, so the tenant has work waiting.
    assert_eq!(r.json()["work"], "accepted", "{}", r.text());
    assert_eq!(queue.lists.load(Ordering::SeqCst), lists_before);
    assert_eq!(queue.asks.load(Ordering::SeqCst), asks_before + 1);
}

#[tokio::test]
async fn a_file_save_asks_for_its_tenant_and_lists_nothing() {
    let queue = Arc::new(CountingQueue::default());
    let w = world(queue.clone());
    let f = w.tenant("acme").await;
    let (_, token) = w.member(&f, "Bea", None, &["member"]).await;
    // Only another tenant has work waiting.
    queue
        .enqueue(Job::FindGaps {
            tenant: TenantId::new(),
        })
        .await
        .unwrap();

    // Opening the tenant (crash repair) may list; only the save is under test.
    let lists_before = queue.lists.load(Ordering::SeqCst);
    let asks_before = queue.asks.load(Ordering::SeqCst);

    let boundary = "----ko-queue-question";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\npersonal\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"t.txt\"\r\n\
         Content-Type: text/plain\r\n\r\nPayment terms are net 45 days.\r\n--{boundary}--\r\n"
    );
    let r = w
        .post_bytes(
            "/v1/files",
            &token,
            &format!("multipart/form-data; boundary={boundary}"),
            body.into_bytes(),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(queue.lists.load(Ordering::SeqCst), lists_before);
    assert_eq!(queue.asks.load(Ordering::SeqCst), asks_before + 1);
}
