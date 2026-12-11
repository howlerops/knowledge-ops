#![allow(clippy::unwrap_used)]
//! Spec 0192 (ADR 0020): the conflict checks of an ingest run beside the tenant's lane.
//!
//! The model is gated: a check does not return until the test lets it. Everything is counted
//! or awaited on the gate, never timed; the interleavings are the test's own.
mod common;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use ko_kernel::*;
use ko_models::{ChatModel, ChatRequest, ChatResponse, ModelError, ModelSet, Purpose};
use ko_worker::{Job, JobQueue, Worker};
use tokio::sync::Semaphore;

/// The env's mock model with the conflict checks held at a gate.
struct Gate {
    inner: Arc<dyn ChatModel>,
    /// Checks wait for a permit while this is set.
    closed: AtomicBool,
    permits: Semaphore,
    entered: AtomicUsize,
    prompts: Mutex<Vec<String>>,
}

impl Gate {
    fn release(&self) {
        self.closed.store(false, Ordering::SeqCst);
        self.permits.add_permits(10_000);
    }
    fn entered(&self) -> usize {
        self.entered.load(Ordering::SeqCst)
    }
    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

#[async_trait]
impl ChatModel for Gate {
    fn info(&self) -> ko_models::ProviderInfo {
        self.inner.info()
    }
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        if request.purpose == Purpose::ConflictCheck {
            self.entered.fetch_add(1, Ordering::SeqCst);
            self.prompts.lock().unwrap().push(
                request
                    .messages
                    .iter()
                    .map(|m| m.content.clone())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            if self.closed.load(Ordering::SeqCst) {
                self.permits.acquire().await.unwrap().forget();
            }
        }
        self.inner.chat(request).await
    }
}

struct World {
    e: Env,
    t: T,
    gate: Arc<Gate>,
}

async fn world(cap: usize) -> World {
    let mut e = env();
    let gate = Arc::new(Gate {
        inner: e.chat.clone(),
        closed: AtomicBool::new(false),
        permits: Semaphore::new(0),
        entered: AtomicUsize::new(0),
        prompts: Mutex::default(),
    });
    e.models = ModelSet::offline(gate.clone());
    e.rt = e.runtime(Setup::default()).with_model_phase_in_flight(cap);
    let t = e.tenant("acme-co").await;
    World { e, t, gate }
}

fn net(k: usize) -> serde_json::Value {
    extraction(vec![acme_claim(
        "payment_terms",
        &format!("net{k}"),
        &format!("Acme pays net {k}."),
        1,
    )])
}

/// Queues an ingest job for a new source whose extraction is `net(k)`.
async fn save(w: &World, k: usize) -> (SourceId, u64) {
    let source = w.t.source(&format!("Acme pays net {k}"), None).await;
    w.e.script_ok(net(k));
    let id =
        w.e.queue
            .enqueue(Job::Ingest {
                tenant: w.t.id(),
                sources: vec![source],
                cause: Cause::Human,
            })
            .await
            .unwrap();
    (source, id)
}

/// The tenant's work, without ids: claims with status, conflicts by their sides. (Beliefs are
/// not compared: a belief is scored from the beliefs of the claims it is linked to, so it depends
/// on how many scoring passes ran and in which order, as it does with coalescing.)
async fn written(t: &T) -> Vec<String> {
    let claims = t.claims().await;
    let statement = |id: &ClaimId| {
        claims
            .iter()
            .find(|c| c.value.id == *id)
            .map(|c| c.value.statement.clone())
            .unwrap_or_default()
    };
    let mut out: Vec<String> = claims
        .iter()
        .map(|c| format!("{} | {:?}", c.value.statement, c.value.status))
        .collect();
    for c in t.all::<Conflict>().await {
        let mut sides: Vec<String> = c.value.claims.iter().map(statement).collect();
        sides.sort();
        out.push(format!("conflict {:?} {sides:?}", c.value.status));
    }
    out.sort();
    out
}

/// Polls (yielding to the other futures of the test) until `f`; a bound turns a hang into a
/// failure.
async fn until<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..200_000 {
        if f().await {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("never happened: {what}");
}

async fn no_trouble(w: &World) {
    assert!(
        w.e.queue.dead().await.is_empty(),
        "{:?}",
        w.e.queue.dead().await
    );
    assert!(w.e.queue.unfinished().await.is_empty());
}

/// An existing Acme claim, so each save has something to check against.
async fn seed(w: &World) {
    save(w, 30).await;
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    no_trouble(w).await;
    assert_eq!(w.t.claims().await.len(), 1);
}

#[tokio::test]
async fn the_work_is_the_same_with_the_checks_beside_the_lane_and_without() {
    let mut results = Vec::new();
    for cap in [0usize, 1, 2, 4] {
        let w = world(cap).await;
        seed(&w).await;
        for k in [60, 90, 45, 15] {
            save(&w, k).await;
        }
        Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
        no_trouble(&w).await;
        let got = written(&w.t).await;
        assert_eq!(w.t.claims().await.len(), 5, "cap {cap}");
        assert!(got.iter().any(|l| l.starts_with("conflict")), "cap {cap}");
        results.push((cap, got));
    }
    for (cap, got) in &results[1..] {
        assert_eq!(got, &results[0].1, "cap {cap}");
    }
}

#[tokio::test]
async fn while_a_groups_checks_wait_the_lane_takes_the_next_save_but_not_its_checks() {
    let w = world(2).await;
    seed(&w).await;
    save(&w, 60).await;
    save(&w, 90).await;
    w.gate.closed.store(true, Ordering::SeqCst);

    let worker = Worker::new(w.e.rt.clone());
    let drain = worker.run_until_idle(ts());
    let driver = async {
        until("the first group's checks start", || async {
            w.gate.entered() == 1
        })
        .await;
        // The lane is free: the second save is extracted and committed while the first's checks
        // are still out.
        until("the second save is extracted", || async {
            w.t.claims().await.len() == 3
        })
        .await;
        // Its checks do not start before the first group has ended.
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert_eq!(w.gate.entered(), 1, "one group's checks at a time");
        w.gate.release();
    };
    tokio::join!(drain, driver);
    no_trouble(&w).await;

    // The second group's checks saw the first group's claim: it is among their candidates.
    let prompts = w.gate.prompts();
    let second: Vec<_> = prompts
        .iter()
        .filter(|p| p.contains("Acme pays net 90."))
        .collect();
    assert!(!second.is_empty());
    assert!(
        second.iter().any(|p| p.contains("Acme pays net 60.")),
        "{second:?}"
    );
    let conflicts = written(&w.t)
        .await
        .into_iter()
        .filter(|l| l.starts_with("conflict"))
        .collect::<Vec<_>>();
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    for k in [30, 60, 90] {
        assert!(
            conflicts[0].contains(&format!("Acme pays net {k}.")),
            "{conflicts:?}"
        );
    }
}

#[tokio::test]
async fn a_claim_erased_while_its_conflicts_were_being_checked_is_not_recorded() {
    let w = world(2).await;
    let (old_src, _) = save(&w, 30).await;
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    let old = w.t.claims().await[0].value.id;
    save(&w, 60).await;
    w.gate.closed.store(true, Ordering::SeqCst);

    let worker = Worker::new(w.e.rt.clone());
    let drain = worker.run_until_idle(ts());
    let driver = async {
        until("the checks start", || async { w.gate.entered() >= 1 }).await;
        let erased =
            w.t.rt
                .erase_source(&w.t.admin_ctx(), old_src, ts())
                .await
                .unwrap();
        assert_eq!(erased.retracted_claims, vec![old]);
        w.gate.release();
    };
    tokio::join!(drain, driver);
    no_trouble(&w).await;

    // The plan that named the erased claim was thrown away and made again without it.
    for c in w.t.all::<Conflict>().await {
        assert!(!c.value.claims.contains(&old), "{c:?}");
    }
    // Nothing is left to check the new claim against, so the second plan asks nothing.
    assert_eq!(w.gate.entered(), 1);
    assert!(w.t.all::<Conflict>().await.is_empty());
    assert!(
        written(&w.t)
            .await
            .iter()
            .any(|l| l.contains("Acme pays net 60.") && l.contains("Active"))
    );
}

#[tokio::test]
async fn a_drain_dropped_with_checks_out_leaves_its_jobs_to_the_next_worker() {
    let w = world(2).await;
    seed(&w).await;
    save(&w, 60).await;
    save(&w, 90).await;
    w.gate.closed.store(true, Ordering::SeqCst);

    {
        let worker = Worker::new(w.e.rt.clone());
        let drain = worker.run_until_idle(ts());
        let driver = async {
            until("checks are out", || async { w.gate.entered() >= 1 }).await;
            until("both saves extracted", || async {
                w.t.claims().await.len() == 3
            })
            .await;
        };
        tokio::select! {
            _ = drain => panic!("the drain cannot end while the model waits"),
            _ = driver => {}
        }
    }
    // Dropped: both jobs are back in the queue, the extracted claims are on the branch.
    assert_eq!(w.e.queue.pending().await, 2);
    w.gate.release();
    w.e.script_ok(net(60));
    w.e.script_ok(net(90));
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    no_trouble(&w).await;

    // Again: ingesting a source twice adds nothing.
    let statements: Vec<String> =
        w.t.claims()
            .await
            .iter()
            .map(|c| c.value.statement.clone())
            .collect();
    let unique: BTreeSet<_> = statements.iter().collect();
    assert_eq!(unique.len(), statements.len(), "{statements:?}");
    assert_eq!(statements.len(), 3);
}

#[tokio::test]
async fn a_second_tenant_is_not_held_by_the_first_tenants_checks() {
    let w = world(2).await;
    seed(&w).await;
    save(&w, 60).await;
    let other = w.e.tenant("globex").await;
    let src = other.source("Globex renews in May", None).await;
    w.e.script_ok(extraction(vec![acme_claim(
        "renewal",
        "may",
        "Globex renews in May.",
        1,
    )]));
    w.e.queue
        .enqueue(Job::Ingest {
            tenant: other.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    w.gate.closed.store(true, Ordering::SeqCst);

    let worker = Worker::new(w.e.rt.clone());
    let drain = worker.run_until_idle(ts());
    let driver = async {
        until("the first tenant's checks are out", || async {
            w.gate.entered() == 1
        })
        .await;
        // The other tenant's save goes through the lane while the first one's checks are out.
        until("the other tenant's claim is stored", || async {
            other.claims().await.len() == 1
        })
        .await;
        w.gate.release();
    };
    tokio::join!(drain, driver);
    no_trouble(&w).await;
}
