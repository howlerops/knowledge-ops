//! Spec 0108: interactive and background calls through `ResilientChat`. Counted, never timed.
#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, Lane, ModelError, ProviderInfo, Purpose, RateLimiter,
    ResilientChat, RetryPolicy, Usage, background,
};

/// Counts calls in flight and the most there ever were; logs the tag of each finished call.
#[derive(Default)]
struct Gauge {
    now: AtomicUsize,
    peak: AtomicUsize,
    finished: Mutex<Vec<String>>,
}

#[async_trait]
impl ChatModel for Gauge {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "lanes".into(),
            model: "lanes-1".into(),
            self_hosted: false,
            covered_by_agreement: true,
        }
    }
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(n, Ordering::SeqCst);
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        self.now.fetch_sub(1, Ordering::SeqCst);
        self.finished
            .lock()
            .unwrap()
            .push(request.messages[0].content.clone());
        Ok(ChatResponse {
            text: "fine".into(),
            json: None,
            usage: Usage::default(),
            model: "lanes-1".into(),
        })
    }
}

fn chat(gauge: &Arc<Gauge>, limiter: &Arc<RateLimiter>) -> Arc<ResilientChat> {
    Arc::new(
        ResilientChat::new(gauge.clone(), RetryPolicy::default())
            .with_limiter(limiter.clone())
            .with_seed(1),
    )
}

fn req(tag: &str) -> ChatRequest {
    ChatRequest::new(Purpose::Answer, tag)
}

#[tokio::test(flavor = "current_thread")]
async fn twenty_background_calls_finish_among_256_interactive_ones() {
    let gauge = Arc::new(Gauge::default());
    let model = chat(&gauge, &RateLimiter::new(8));
    let background_model = Arc::new(
        ResilientChat::new(gauge.clone(), RetryPolicy::default())
            .with_limiter(model.limiter())
            .with_lane(Lane::Background),
    );
    let mut tasks = Vec::new();
    for n in 0..256 {
        let m = model.clone();
        tasks.push(tokio::spawn(
            async move { m.chat(req(&format!("i{n}"))).await },
        ));
    }
    for n in 0..20 {
        let m = background_model.clone();
        tasks.push(tokio::spawn(
            async move { m.chat(req(&format!("b{n}"))).await },
        ));
    }
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    let done = gauge.finished.lock().unwrap().clone();
    assert_eq!(done.len(), 276);
    let last = done.iter().rposition(|t| t.starts_with('b')).unwrap();
    let interactive_before = done[..last].iter().filter(|t| t.starts_with('i')).count();
    assert!(
        interactive_before <= 80,
        "interactive before last: {interactive_before}"
    );
    assert!(gauge.peak.load(Ordering::SeqCst) <= 8);
}

#[tokio::test(flavor = "current_thread")]
async fn each_lane_alone_uses_all_eight_places() {
    for lane in [Lane::Interactive, Lane::Background] {
        let gauge = Arc::new(Gauge::default());
        let model = Arc::new(
            ResilientChat::new(gauge.clone(), RetryPolicy::default())
                .with_limiter(RateLimiter::new(8))
                .with_lane(lane),
        );
        let mut tasks = Vec::new();
        for n in 0..40 {
            let m = model.clone();
            tasks.push(tokio::spawn(
                async move { m.chat(req(&n.to_string())).await },
            ));
        }
        for t in tasks {
            t.await.unwrap().unwrap();
        }
        assert_eq!(gauge.peak.load(Ordering::SeqCst), 8, "{lane:?}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn the_task_marker_puts_a_call_in_the_background_lane_and_stays_on_its_task() {
    let gauge = Arc::new(Gauge::default());
    let limiter = RateLimiter::new(1);
    let model = chat(&gauge, &limiter);
    // The interactive call holds the only place; the marked call and an unmarked one queue.
    // Both must get through: the marked one by its lane, the unmarked one by its own.
    let holder = tokio::spawn({
        let m = model.clone();
        async move { m.chat(req("hold")).await }
    });
    let marked = tokio::spawn({
        let m = model.clone();
        background(async move {
            // A nested future inside the marked job.
            async { m.chat(req("marked")).await }.await
        })
    });
    let sibling = tokio::spawn({
        let m = model.clone();
        async move { m.chat(req("sibling")).await }
    });
    holder.await.unwrap().unwrap();
    marked.await.unwrap().unwrap();
    sibling.await.unwrap().unwrap();
    // One place, three calls, strictly one at a time.
    assert_eq!(gauge.peak.load(Ordering::SeqCst), 1);
    assert_eq!(gauge.finished.lock().unwrap().len(), 3);
}
