#![allow(clippy::unwrap_used)]
//! Spec 0176: the conflict checks of one group go out together. They do not depend on one
//! another (each reads the stored head and its own candidates; the verdicts are applied in
//! claim order afterwards), so up to the engine's cap are in flight at once and the model
//! limiter, not the engine, decides how many reach the provider.
//!
//! The model here holds every call at a gate the test opens, once it sees the number of calls it
//! expects in flight: nothing sleeps and nothing depends on timing.

mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use common::*;
use ko_conflict::{ConflictEngine, ConflictError, DetectConfig, MAX_CONCURRENT_CHECKS};
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::{ChatModel, ChatRequest, ChatResponse, MockChat, ModelError, ProviderInfo};
use ko_policy::{Authorizer, PolicySet};
use ko_store::MemoryStore;
use serde_json::json;

/// "bad" fails softly, "down1" and "down2" fail hard with different statuses, anything else
/// contradicts every candidate of the same customer. A call waits at the gate while it is
/// closed.
struct Gated {
    in_flight: AtomicUsize,
    peak: AtomicUsize,
    open: AtomicBool,
    calls: Mutex<Vec<String>>,
}

impl Gated {
    fn new(open: bool) -> Arc<Self> {
        Arc::new(Self {
            in_flight: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            open: AtomicBool::new(open),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn sorted_calls(&self) -> Vec<String> {
        let mut calls = self.calls.lock().unwrap().clone();
        calls.sort();
        calls
    }
}

#[async_trait]
impl ChatModel for Gated {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "gated".into(),
            model: "gated".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        while !self.open.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        tokio::task::yield_now().await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        let prompt = &request.messages[0].content;
        let new = prompt.lines().nth(1).unwrap_or_default().trim().to_owned();
        self.calls.lock().unwrap().push(new.clone());
        if new.contains("bad") {
            return Err(ModelError::SchemaViolation("no results".into()));
        }
        for (word, status) in [("down1", 502), ("down2", 503)] {
            if new.contains(word) {
                return Err(ModelError::Status {
                    status,
                    body: String::new(),
                });
            }
        }
        let customer = new.split_whitespace().next().unwrap_or_default().to_owned();
        let results: Vec<_> = candidates_of(&request)
            .into_iter()
            .filter(|(_, text)| text.starts_with(&customer))
            .map(|(i, _)| json!({"index": i, "relation": "contradicts", "explanation": "x"}))
            .collect();
        Ok(reply(json!({ "results": results })))
    }
}

async fn world_over(model: Arc<Gated>, concurrency: Option<usize>) -> World {
    let graph = Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".into(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    graph
        .bootstrap(
            &TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(admin_id)),
            admin,
        )
        .await
        .unwrap();
    let mut engine = ConflictEngine::new(graph.clone(), model, DetectConfig::default());
    if let Some(n) = concurrency {
        engine = engine.with_check_concurrency(n);
    }
    World {
        graph,
        tenant,
        admin: admin_id,
        model: Arc::new(MockChat::new()),
        engine,
    }
}

/// One existing claim and one new claim per customer. Returns the new claims in call order and
/// the existing ones.
async fn customers(w: &World, names: &[String]) -> (Vec<ClaimId>, Vec<ClaimId>) {
    let (mut news, mut olds) = (Vec::new(), Vec::new());
    for name in names {
        let s = w.subject(name, None).await;
        let text = format!("{name} sells in Europe");
        olds.push(w.assert(claim(s, "markets", "eu", &text)).await);
    }
    for (name, old) in names.iter().zip(&olds) {
        let subject = w.claim_rec(*old).await.value.subject;
        let text = format!("{name} sells worldwide");
        news.push(w.assert(claim(subject, "reach", "global", &text)).await);
    }
    (news, olds)
}

fn customer_names(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("Cust{i:02}")).collect()
}

/// Runs `detect` and opens the gate once `expect` calls are in flight (or after a bounded
/// number of turns, when fewer ever are). Returns what was in flight when it opened.
async fn detect_opening_at(
    w: &World,
    model: &Arc<Gated>,
    news: &[ClaimId],
    expect: usize,
) -> (Result<ko_conflict::Detection, ConflictError>, usize) {
    let (sys, branch) = (w.sys(), main());
    let detect = w.engine.detect(&sys, &branch, news, ts());
    let gate = async {
        for _ in 0..100_000 {
            if model.in_flight.load(Ordering::SeqCst) >= expect {
                break;
            }
            tokio::task::yield_now().await;
        }
        let seen = model.in_flight.load(Ordering::SeqCst);
        model.open.store(true, Ordering::SeqCst);
        seen
    };
    let (result, seen) = tokio::join!(detect, gate);
    (result, seen)
}

#[tokio::test]
async fn a_group_under_the_cap_is_in_flight_together() {
    // One round: every call is waiting at the gate at the same time.
    let model = Gated::new(false);
    let w = world_over(model.clone(), None).await;
    let names = customer_names(24);
    assert!(names.len() < MAX_CONCURRENT_CHECKS);
    let (news, _) = customers(&w, &names).await;
    let (result, seen) = detect_opening_at(&w, &model, &news, names.len()).await;
    assert_eq!(seen, names.len());
    assert_eq!(result.unwrap().conflicts.len(), names.len());
    assert_eq!(model.peak.load(Ordering::SeqCst), names.len());
    assert_eq!(model.calls.lock().unwrap().len(), names.len());
}

#[tokio::test]
async fn a_larger_group_is_held_at_the_cap() {
    let model = Gated::new(false);
    let w = world_over(model.clone(), None).await;
    let names = customer_names(MAX_CONCURRENT_CHECKS + 8);
    let (news, _) = customers(&w, &names).await;
    let (result, seen) = detect_opening_at(&w, &model, &news, names.len()).await;
    assert_eq!(seen, MAX_CONCURRENT_CHECKS, "no more than the cap at once");
    assert_eq!(result.unwrap().conflicts.len(), names.len());
    assert_eq!(model.peak.load(Ordering::SeqCst), MAX_CONCURRENT_CHECKS);
    assert_eq!(model.in_flight.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_engines_own_cap_is_the_bound() {
    for cap in [1usize, 5] {
        let model = Gated::new(false);
        let w = world_over(model.clone(), Some(cap)).await;
        let names = customer_names(12);
        let (news, _) = customers(&w, &names).await;
        let (result, seen) = detect_opening_at(&w, &model, &news, names.len()).await;
        assert_eq!(seen, cap);
        assert_eq!(result.unwrap().conflicts.len(), 12);
        assert_eq!(model.peak.load(Ordering::SeqCst), cap);
    }
}

/// What a run leaves behind, by position of the claim in the group (the ids differ between
/// worlds): whether each new claim is in a conflict with its old one, the question texts, the
/// calls made, how many conflicts and questions the detection reported, and the claims the next
/// settle pass checks again (the unusable-reply counters).
type Outcome = (Vec<bool>, Vec<String>, Vec<String>, usize, usize);

async fn outcome(
    w: &World,
    model: &Gated,
    news: &[ClaimId],
    olds: &[ClaimId],
    detection: &ko_conflict::Detection,
) -> Outcome {
    let confs = w.conflicts().await;
    let shape: Vec<bool> = news
        .iter()
        .zip(olds)
        .map(|(n, o)| confs.iter().any(|c| c.value.claims == vec![*o, *n]))
        .collect();
    let mut questions: Vec<String> = w
        .questions()
        .await
        .iter()
        .map(|q| q.value.text.clone())
        .collect();
    questions.sort();
    let calls = model.sorted_calls();
    let sweep = w.engine.sweep(&w.sys(), &main(), ts()).await.unwrap();
    (
        shape,
        questions,
        calls,
        detection.conflicts.len() + detection.questions.len(),
        sweep.rechecked.len(),
    )
}

#[tokio::test]
async fn together_gives_the_result_of_one_call_at_a_time() {
    // A soft failure in the middle (an unusable reply) and plain contradictions around it.
    let mut names = customer_names(11);
    names.insert(4, "Zed bad".to_owned());
    let mut results: Vec<Outcome> = Vec::new();
    for cap in [Some(1usize), None] {
        let model = Gated::new(true);
        let w = world_over(model.clone(), cap).await;
        let (news, olds) = customers(&w, &names).await;
        let detection = w
            .engine
            .detect(&w.sys(), &main(), &news, ts())
            .await
            .unwrap();
        let peak = model.peak.load(Ordering::SeqCst);
        assert_eq!(peak > 1, cap.is_none(), "cap {cap:?}: peak {peak}");
        let out = outcome(&w, &model, &news, &olds, &detection).await;
        // 11 conflicts; the claim with the unusable reply has none and the next settle pass
        // checks it again.
        assert_eq!(out.0.iter().filter(|c| **c).count(), 11);
        assert!(!out.0[4]);
        assert_eq!(out.4, 1);
        results.push(out);
    }
    assert_eq!(results[0], results[1]);
}

#[tokio::test]
async fn the_error_is_the_first_in_claim_order_and_every_call_is_made_either_way() {
    let mut names = customer_names(10);
    names.insert(2, "Yan down1".to_owned());
    names.insert(7, "Xi down2".to_owned());
    let mut seen = Vec::new();
    for cap in [Some(1usize), None] {
        let model = Gated::new(true);
        let w = world_over(model.clone(), cap).await;
        let (news, _) = customers(&w, &names).await;
        let before = w.head().await;
        let err = w
            .engine
            .detect(&w.sys(), &main(), &news, ts())
            .await
            .unwrap_err();
        assert!(matches!(err, ConflictError::Model(_)), "{err:?}");
        assert_eq!(w.head().await, before, "nothing is written");
        seen.push((err.to_string(), model.sorted_calls()));
    }
    assert!(seen[0].0.contains("502"), "{}", seen[0].0);
    assert_eq!(seen[0], seen[1]);
    assert_eq!(seen[0].1.len(), names.len());
}
