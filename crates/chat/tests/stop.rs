#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0229: an ask can be stopped until its turn begins to be stored.

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use ko_answer::{AnswerConfig, AnswerEngine, CollectSteps, Step, StepSink};
use ko_chat::{ChatConfig, ChatEngine, ChatError, Stop, TurnView};
use ko_graph::ROLE_MEMBER;
use ko_kernel::*;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, MockChat, ModelError, ModelSet, ProviderInfo, Purpose,
};
use serde_json::Value;
use tokio::sync::Notify;

/// The test's mock model, with an Answer call that can be held (asynchronously, so a stop can
/// race it) and a stop given during the Summary call (which comes after the turn is stored).
struct Gated {
    inner: Arc<MockChat>,
    /// While set, an Answer call announces itself on `entered` and waits for `release`.
    hold: Mutex<bool>,
    entered: Notify,
    release: Notify,
    /// A Summary call stops this and records whether the stop counted.
    stop_on_summary: Mutex<Option<Stop>>,
    summary_stop_counted: Mutex<Option<bool>>,
}

impl Gated {
    fn new(inner: Arc<MockChat>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            hold: Mutex::new(false),
            entered: Notify::new(),
            release: Notify::new(),
            stop_on_summary: Mutex::new(None),
            summary_stop_counted: Mutex::new(None),
        })
    }
}

#[async_trait]
impl ChatModel for Gated {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        if request.purpose == Purpose::Answer && *self.hold.lock().unwrap() {
            self.entered.notify_one();
            self.release.notified().await;
        }
        if request.purpose == Purpose::Summary {
            let stop = self.stop_on_summary.lock().unwrap().take();
            if let Some(stop) = stop {
                *self.summary_stop_counted.lock().unwrap() = Some(stop.try_stop());
            }
        }
        self.inner.chat(request).await
    }
}

fn engine(w: &W, model: Arc<Gated>, config: ChatConfig) -> ChatEngine {
    let models = ModelSet::offline(model);
    let answers = AnswerEngine::new(w.graph.clone(), models.clone(), AnswerConfig::default());
    ChatEngine::new(w.graph.clone(), models, answers, config)
}

async fn world() -> (W, PersonId) {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    w.script().router = Box::new(|m| router_reply(m, "question", Value::Null, &["Acme", "renews"]));
    (w, mia)
}

async fn turn_count(w: &W, engine: &ChatEngine, who: PersonId, thread: ko_chat::ThreadId) -> usize {
    engine
        .thread(&w.ctx(who), thread)
        .await
        .unwrap()
        .turns
        .len()
}

/// Stops the ask when a step of the given kind passes.
struct StopOn {
    seen: CollectSteps,
    stop: Stop,
    on_answer: bool,
}

#[async_trait]
impl StepSink for StopOn {
    async fn emit(&self, step: Step) {
        if self.on_answer && matches!(step, Step::Answer(_)) {
            self.stop.stop();
        }
        self.seen.emit(step).await;
    }
}

#[tokio::test]
async fn stop_before_the_answer_stores_nothing() {
    let (w, mia) = world().await;
    let model = Gated::new(w.chat.clone());
    let engine = engine(&w, model.clone(), ChatConfig::default());
    let t = w.thread(mia).await;
    let ctx = w.ctx(mia);

    // 1. Stopped while the answer model is still working: the ask ends without waiting for it.
    *model.hold.lock().unwrap() = true;
    let stop = Stop::new();
    let sink = CollectSteps::new();
    let (asked, ()) = tokio::join!(
        engine.ask_stoppable(&ctx, t.id, "When does Acme renew?", &sink, &stop, ts(5)),
        async {
            model.entered.notified().await;
            assert!(stop.try_stop(), "a stop before storing counts");
        }
    );
    assert!(matches!(asked, Err(ChatError::Stopped)), "{asked:?}");
    assert!(stop.is_stopped());
    assert!(!stop.is_storing());
    // The steps so far were sent; the answer never was.
    let steps = sink.steps();
    assert!(matches!(steps.first(), Some(Step::Ack { .. })), "{steps:?}");
    assert!(!steps.iter().any(|s| matches!(s, Step::Answer(_))));
    assert_eq!(turn_count(&w, &engine, mia, t.id).await, 0);
    assert!(w.nodes("Turn").await.is_empty());
    // The thread was not touched either (no title from the question).
    let view = engine.thread(&ctx, t.id).await.unwrap();
    assert!(view.thread.title.is_empty());
    *model.hold.lock().unwrap() = false;
    model.release.notify_waiters();

    // 2. Stopped after the answer engine returned, before storing began: still nothing stored.
    let sink = StopOn {
        seen: CollectSteps::new(),
        stop: Stop::new(),
        on_answer: true,
    };
    let asked = engine
        .ask_stoppable(
            &ctx,
            t.id,
            "When does Acme renew?",
            &sink,
            &sink.stop,
            ts(6),
        )
        .await;
    assert!(matches!(asked, Err(ChatError::Stopped)), "{asked:?}");
    assert!(
        sink.seen
            .steps()
            .iter()
            .any(|s| matches!(s, Step::Answer(_)))
    );
    assert_eq!(turn_count(&w, &engine, mia, t.id).await, 0);
    assert!(w.nodes("Turn").await.is_empty());

    // 3. Stopped before the ask began: no model call at all.
    let stop = Stop::new();
    stop.stop();
    let mark = w.request_count();
    let asked = engine
        .ask_stoppable(
            &ctx,
            t.id,
            "When does Acme renew?",
            &CollectSteps::new(),
            &stop,
            ts(7),
        )
        .await;
    assert!(matches!(asked, Err(ChatError::Stopped)));
    assert_eq!(w.request_count(), mark);
    assert!(w.nodes("Turn").await.is_empty());

    // The thread still works afterwards.
    let asked = engine
        .ask_stoppable(
            &ctx,
            t.id,
            "When does Acme renew?",
            &CollectSteps::new(),
            &Stop::new(),
            ts(8),
        )
        .await
        .unwrap();
    assert_eq!(asked.turn.index, 0);
    assert_eq!(turn_count(&w, &engine, mia, t.id).await, 1);
}

#[tokio::test]
async fn stop_after_storing_began_keeps_the_turn() {
    let (w, mia) = world().await;
    let model = Gated::new(w.chat.clone());
    // One turn of history: from the third turn on, every ask summarises after storing.
    let config = ChatConfig {
        history_turns: 1,
        ..ChatConfig::default()
    };
    let engine = engine(&w, model.clone(), config);
    let t = w.thread(mia).await;
    let ctx = w.ctx(mia);
    for i in 0..3 {
        engine
            .ask_stoppable(
                &ctx,
                t.id,
                &format!("When does Acme renew, take {i}?"),
                &CollectSteps::new(),
                &Stop::new(),
                ts(10 + i),
            )
            .await
            .unwrap();
    }

    // The stop arrives while the ask summarises, after its turn was stored.
    let stop = Stop::new();
    *model.stop_on_summary.lock().unwrap() = Some(stop.clone());
    let asked = engine
        .ask_stoppable(
            &ctx,
            t.id,
            "When does Acme renew, finally?",
            &CollectSteps::new(),
            &stop,
            ts(20),
        )
        .await
        .expect("a late stop does not fail the ask");
    assert_eq!(*model.summary_stop_counted.lock().unwrap(), Some(false));
    assert!(stop.is_storing());
    assert!(!stop.is_stopped());
    assert_eq!(asked.turn.index, 3);
    let view = engine.thread(&ctx, t.id).await.unwrap();
    assert_eq!(view.turns.len(), 4);
    assert!(matches!(
        view.turns.last(),
        Some(TurnView::Visible(turn)) if turn.message == "When does Acme renew, finally?"
    ));

    // A stop after the point of no return never counts, however often it is given.
    let late = Stop::new();
    assert!(late.begin_storing());
    assert!(!late.try_stop());
    late.stop();
    assert!(!late.is_stopped());
    // And storing cannot begin after a stop counted.
    let early = Stop::new();
    assert!(early.try_stop());
    assert!(!early.begin_storing());
    // `stopped` resolves for a counted stop, also on a clone.
    early.clone().stopped().await;
}

#[tokio::test]
async fn ask_is_ask_stoppable_without_a_stop() {
    let (w, mia) = world().await;
    w.script().cite = "renews".into();
    let one = w.thread(mia).await;
    let two = w.thread(mia).await;
    let ctx = w.ctx(mia);

    let mark = w.request_count();
    let plain_sink = CollectSteps::new();
    let plain = w
        .engine
        .ask(&ctx, one.id, "When does Acme renew?", &plain_sink, ts(30))
        .await
        .unwrap();
    let plain_requests: Vec<Purpose> = w.chat.requests()[mark..]
        .iter()
        .map(|r| r.purpose)
        .collect();

    let mark = w.request_count();
    let stop = Stop::new();
    let stoppable_sink = CollectSteps::new();
    let stoppable = w
        .engine
        .ask_stoppable(
            &ctx,
            two.id,
            "When does Acme renew?",
            &stoppable_sink,
            &stop,
            ts(30),
        )
        .await
        .unwrap();
    let stoppable_requests: Vec<Purpose> = w.chat.requests()[mark..]
        .iter()
        .map(|r| r.purpose)
        .collect();

    assert_eq!(plain_requests, stoppable_requests);
    assert_eq!(plain_sink.steps(), stoppable_sink.steps());
    assert_eq!(plain.turn.outcome, stoppable.turn.outcome);
    assert_eq!(plain.turn.steps, stoppable.turn.steps);
    assert_eq!(plain.turn.message, stoppable.turn.message);
    assert_eq!(plain.turn.index, stoppable.turn.index);
    assert_eq!(plain.turn.intent, stoppable.turn.intent);
    assert_eq!(plain.capture.is_some(), stoppable.capture.is_some());
    assert_eq!(cited(&plain), vec!["Acme renews every January"]);
    assert_eq!(cited(&plain), cited(&stoppable));
    // The unused stop is left marked as past storing, never as stopped.
    assert!(stop.is_storing());
    assert!(!stop.is_stopped());
    // Errors are the same too.
    let plain_err = w
        .engine
        .ask(&ctx, one.id, "   ", &CollectSteps::new(), ts(31))
        .await;
    let stoppable_err = w
        .engine
        .ask_stoppable(
            &ctx,
            one.id,
            "   ",
            &CollectSteps::new(),
            &Stop::new(),
            ts(31),
        )
        .await;
    assert!(matches!(plain_err, Err(ChatError::EmptyMessage)));
    assert!(matches!(stoppable_err, Err(ChatError::EmptyMessage)));
}
