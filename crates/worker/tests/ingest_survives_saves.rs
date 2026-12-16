#![allow(clippy::unwrap_used)]
//! Spec 0172: an ingest job does not redo its work when a save lands.
//!
//! The store runs another writer just before each commit an ingest job makes
//! (`CountingStore::ingest_racers`), so the commit finds the head moved. The writers here are the
//! real thing: `TenantRuntime::save_capture`, the API's save of a chat capture, which also queues
//! the save's own `Ingest` job. A save costs the running job one more commit and nothing else
//! (one lease, one run, the same model calls); a writer that changes what the job read, or
//! writers that never stop, end in the worker's own rerun and the queue's failure rule.
//! Nothing sleeps; the gate is the store's racer.
mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use common::*;
use ko_answer::CollectSteps;
use ko_chat::ProposalId;
use ko_kernel::*;
use ko_worker::{Job, JobQueue, JobRetry, Worker};
use serde_json::json;

fn no_waiting(head_moved_retries: u32) -> JobRetry {
    JobRetry {
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        head_moved_retries,
        ..JobRetry::default()
    }
}

struct World {
    e: Env,
    t: T,
    counting: Arc<CountingStore>,
}

async fn world(head_moved_retries: u32) -> World {
    world_with(head_moved_retries, ko_worker::DEFAULT_MODEL_PHASE_IN_FLIGHT).await
}

/// The ingest whole on the lane (`with_model_phase_in_flight(1)`): extraction plans and commits
/// in one call (`Extractor::extract`), re-pinned over saves only (spec 0172). Beside the lane
/// (spec 0225) a window's write checks what its request was built from instead: see
/// `extract_beside_lane.rs`.
async fn world_on_lane(head_moved_retries: u32) -> World {
    world_with(head_moved_retries, 1).await
}

async fn world_with(head_moved_retries: u32, in_flight: usize) -> World {
    let mut e = env();
    let counting = CountingStore::new(e.store.clone());
    e.rt = e
        .runtime_over(counting.clone(), Setup::default())
        .with_job_retry(no_waiting(head_moved_retries))
        .with_model_phase_in_flight(in_flight);
    let t = e.tenant("acme-co").await;
    World { e, t, counting }
}

/// What the job wrote: statements with their status, and the conflicts' sides.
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
        .map(|c| {
            format!(
                "{} | {:?} | belief {:.6}",
                c.value.statement,
                c.value.status,
                c.value.belief.value()
            )
        })
        .collect();
    for c in t.all::<Conflict>().await {
        let mut sides: Vec<String> = c.value.claims.iter().map(statement).collect();
        sides.sort();
        out.push(format!("conflict {:?} {sides:?}", c.value.status));
    }
    out.sort();
    out
}

fn group_extraction() -> serde_json::Value {
    extraction(vec![
        acme_claim("payment_terms", "net30", "Acme pays net 30.", 1),
        acme_claim("payment_terms", "net60", "Acme pays net 60.", 2),
    ])
}

async fn queue_group(w: &World) -> Vec<SourceId> {
    let ids = vec![
        w.t.source("Acme pays net 30", None).await,
        w.t.source("Acme pays net 60", None).await,
    ];
    w.e.queue
        .enqueue(Job::Ingest {
            tenant: w.t.id(),
            sources: ids.clone(),
            cause: Cause::Human,
        })
        .await
        .unwrap();
    ids
}

/// Offered captures: `n` statements the chat noticed, none saved yet.
async fn offers(w: &World, n: usize) -> Vec<ProposalId> {
    let ctx = w.t.admin_ctx();
    let thread = w.t.rt.chat.create_thread(&ctx, None, ts()).await.unwrap();
    let sink = CollectSteps::new();
    let mut out = Vec::new();
    for i in 0..n {
        *w.e.router_reply.lock().unwrap() = json!({
            "ack": "Noted.", "plan": "answer", "clarifying_question": null,
            "search_terms": [], "types": [],
            "standalone_question": "", "intent": "statement",
            "noted": format!("Gamma pays net {}.", 40 + i)
        });
        let asked =
            w.t.rt
                .chat_ask(
                    &ctx,
                    thread.id,
                    &format!("Gamma pays net {}.", 40 + i),
                    &sink,
                    &ko_chat::Stop::new(),
                    ts(),
                )
                .await
                .unwrap();
        out.push(asked.capture.unwrap().id);
    }
    // The asks queued their own jobs; they are not the job under test.
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    w.e.script.lock().unwrap().clear();
    out
}

/// A racer that saves an offered capture the way the API does.
fn save(w: &World, proposal: ProposalId) -> Racer {
    let runtime = w.e.rt.clone();
    let tenant = w.t.id();
    let ctx = w.t.admin_ctx();
    Box::new(move || {
        Box::pin(async move {
            let rt = runtime.tenant(tenant).await.unwrap();
            rt.save_capture(&ctx, proposal, false, ts()).await.unwrap();
        })
    })
}

/// A writer that adds a claim about Acme.
fn claim_on_acme(w: &World, statement: &str) -> Racer {
    let graph = w.t.graph().clone();
    let sys = w.t.sys();
    let statement = statement.to_owned();
    Box::new(move || {
        Box::pin(async move {
            let store = graph.system_store(&sys).unwrap();
            let acme = store
                .nodes_by_type(&sys, &ko_store::Ref::main(), &TypeName::new("Company"))
                .await
                .unwrap()
                .into_iter()
                .next()
                .unwrap()
                .id;
            let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
            let sid = tx
                .add_source(Record::new(Source {
                    id: SourceId::new(),
                    kind: SourceKind::Message,
                    uri: None,
                    content: SourceContent::Inline {
                        text: statement.clone(),
                        language: "en".to_owned(),
                    },
                    author: None,
                    captured_at: ts(),
                }))
                .unwrap();
            tx.assert_claim(
                Claim {
                    id: ClaimId::new(),
                    subject: acme,
                    predicate: "payment_terms".to_owned(),
                    object: ClaimObject::Value(json!("net45")),
                    statement,
                    kind: ClaimKind::Fact,
                    status: ClaimStatus::Active,
                    belief: LogOdds::ZERO,
                    confidential: false,
                    asserted_at: ts(),
                },
                &[sid],
                None,
                &[],
            )
            .unwrap();
            tx.commit_at(Cause::Human, "racing claim", vec![sid], ts())
                .await
                .unwrap();
        })
    })
}

fn calls(w: &World, purpose: &str) -> usize {
    calls_by_purpose(&w.e.chat)
        .get(purpose)
        .copied()
        .unwrap_or(0)
}

#[tokio::test]
async fn real_saves_landing_during_an_ingest_job_cost_it_commits_and_nothing_else() {
    // The same job with nobody saving.
    let quiet = world(100).await;
    queue_group(&quiet).await;
    quiet.e.script_ok(group_extraction());
    assert!(Worker::new(quiet.e.rt.clone()).run_once(ts()).await);
    let expected = written(&quiet.t).await;
    assert!(expected.iter().any(|l| l.starts_with("conflict Open")));
    let (extractions, checks) = (calls(&quiet, "Extraction"), calls(&quiet, "ConflictCheck"));
    assert_eq!(extractions, 1);
    assert!(checks >= 1);

    for saves in [1usize, 6, 25] {
        let w = world(100).await;
        let proposals = offers(&w, saves).await;
        let before = (calls(&w, "Extraction"), calls(&w, "ConflictCheck"));
        let ids = queue_group(&w).await;
        w.e.script_ok(group_extraction());
        {
            let mut racers = w.counting.ingest_racers.lock().unwrap();
            for p in &proposals {
                racers.push_back(save(&w, *p));
            }
        }

        // One lease, one run of the job.
        let worker = Worker::new(w.e.rt.clone());
        assert!(worker.run_once(ts()).await);
        assert!(
            w.counting.ingest_racers.lock().unwrap().is_empty(),
            "every save landed"
        );
        assert_eq!(
            w.counting.ingest_attempts_of("extract knowledge"),
            saves + 1,
            "{saves} saves: the extraction commit was written again for each"
        );

        // Handled once: no model call again, nothing extracted again.
        assert_eq!(calls(&w, "Extraction") - before.0, extractions, "{saves}");
        assert_eq!(calls(&w, "ConflictCheck") - before.1, checks, "{saves}");
        assert!(w.e.queue.dead().await.is_empty());
        // The job is done; what is left in the queue is the saves' own jobs.
        let left = w.e.queue.unfinished().await;
        assert_eq!(left.len(), saves, "{left:?}");
        assert!(left.iter().all(|q| match &q.job {
            Job::Ingest { sources, .. } => sources.iter().all(|s| !ids.contains(s)),
            _ => false,
        }));
        assert!(left.iter().all(|q| q.attempts == 0));

        // The whole result is the quiet one's.
        assert_eq!(written(&w.t).await, expected, "{saves} saves");
    }
}

#[tokio::test]
async fn a_writer_that_changes_what_the_job_read_is_the_workers_rerun() {
    // The run that started after the writer.
    let after = world_on_lane(100).await;
    after.e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net20",
        "Acme pays net 20.",
        1,
    )]));
    let first = after.t.source("Acme pays net 20", None).await;
    after
        .e
        .queue
        .enqueue(Job::Ingest {
            tenant: after.t.id(),
            sources: vec![first],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    Worker::new(after.e.rt.clone()).run_until_idle(ts()).await;
    (claim_on_acme(&after, "Acme pays net 45."))().await;
    queue_group(&after).await;
    after.e.script_ok(group_extraction());
    Worker::new(after.e.rt.clone()).run_until_idle(ts()).await;
    let expected = written(&after.t).await;

    let w = world_on_lane(100).await;
    w.e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net20",
        "Acme pays net 20.",
        1,
    )]));
    let first = w.t.source("Acme pays net 20", None).await;
    w.e.queue
        .enqueue(Job::Ingest {
            tenant: w.t.id(),
            sources: vec![first],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    let asked = calls(&w, "Extraction");
    queue_group(&w).await;
    // Planned once, lost to a claim about Acme, planned again by the worker.
    w.e.script_ok(group_extraction());
    w.e.script_ok(group_extraction());
    w.counting
        .ingest_racers
        .lock()
        .unwrap()
        .push_back(claim_on_acme(&w, "Acme pays net 45."));
    assert!(Worker::new(w.e.rt.clone()).run_once(ts()).await);

    assert_eq!(
        calls(&w, "Extraction") - asked,
        2,
        "one plan lost, one plan again"
    );
    assert!(w.e.queue.dead().await.is_empty());
    assert_eq!(written(&w.t).await, expected);
}

#[tokio::test]
async fn writers_that_never_stop_end_the_lease_after_the_workers_bound_and_write_nothing() {
    // The worker's bound is unchanged: `head_moved_retries` reruns, then the ordinary rule.
    let w = world_on_lane(3).await;
    w.e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net20",
        "Acme pays net 20.",
        1,
    )]));
    let first = w.t.source("Acme pays net 20", None).await;
    w.e.queue
        .enqueue(Job::Ingest {
            tenant: w.t.id(),
            sources: vec![first],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    let asked = calls(&w, "Extraction");
    let before = w.t.claims().await.len();
    let attempted = w.counting.ingest_attempts_of("extract knowledge");

    let ids = queue_group(&w).await;
    for n in 0..10 {
        w.e.script_ok(group_extraction());
        w.counting
            .ingest_racers
            .lock()
            .unwrap()
            .push_back(claim_on_acme(&w, &format!("Acme pays net {}.", 100 + n)));
    }
    assert!(Worker::new(w.e.rt.clone()).run_once(ts()).await);

    // 1 run and 3 reruns, each planned from nothing; each lost to a writer that changed Acme.
    assert_eq!(calls(&w, "Extraction") - asked, 4);
    assert_eq!(
        w.counting.ingest_attempts_of("extract knowledge") - attempted,
        4
    );
    // Nothing of the job was written: only the writers' claims.
    let claims = w.t.claims().await;
    assert_eq!(claims.len(), before + 4);
    assert!(
        claims
            .iter()
            .all(|c| c.value.statement != "Acme pays net 30.")
    );
    // The job went back to the queue as an ordinary failure, not dead and not lost.
    let left = w.e.queue.unfinished().await;
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].attempts, 1);
    assert!(
        matches!(&left[0].job, Job::Ingest { sources, .. } if sources.iter().collect::<BTreeSet<_>>() == ids.iter().collect())
    );
    assert!(w.e.queue.dead().await.is_empty());
}

#[tokio::test]
async fn saves_that_never_stop_fall_to_the_workers_rerun_past_the_commits_bound() {
    // More saves than one commit is written again for (`MAX_REPINS`): the commit gives up, the
    // worker runs the job again (the model is asked again, as before 0172) and the next run finds
    // the rest of the saves within its own bound.
    let max = ko_conflict::repin::MAX_REPINS;
    let saves = max + 5;
    let w = world(100).await;
    let proposals = offers(&w, saves).await;
    let asked = calls(&w, "Extraction");
    queue_group(&w).await;
    w.e.script_ok(group_extraction());
    w.e.script_ok(group_extraction());
    {
        let mut racers = w.counting.ingest_racers.lock().unwrap();
        for p in &proposals {
            racers.push_back(save(&w, *p));
        }
    }
    assert!(Worker::new(w.e.rt.clone()).run_once(ts()).await);
    assert!(w.counting.ingest_racers.lock().unwrap().is_empty());
    // First run: the commit and its `max` writes again, each beaten by a save (`max + 1`
    // attempts); the worker's rerun: the last four saves and the commit that landed.
    assert_eq!(
        w.counting.ingest_attempts_of("extract knowledge"),
        saves + 1
    );
    assert_eq!(calls(&w, "Extraction") - asked, 2);
    assert!(w.e.queue.dead().await.is_empty());
    assert_eq!(
        w.t.claims()
            .await
            .iter()
            .filter(|c| c.value.statement.starts_with("Acme pays"))
            .count(),
        2,
        "written once"
    );
}

// ---- a chat exchange landing while the job runs (spec 0176) --------------------------------

/// A thread with `turns` turns, so that the next question folds old turns into the thread
/// summary (the chat keeps the newest 6 turns and summarises once there are more than 12).
async fn seeded_thread(w: &World, turns: usize) -> ko_chat::ThreadId {
    let ctx = w.t.admin_ctx();
    // Every question is a statement the chat notes (an offered capture): the exchange then
    // writes a turn, the thread, a proposal and the person's private scope (the first time) and
    // queues no unanswered question, which is the answer step's own write.
    *w.e.router_reply.lock().unwrap() = json!({
        "ack": "Noted.", "plan": "answer", "clarifying_question": null,
        "search_terms": [], "types": [],
        "standalone_question": "", "intent": "statement",
        "noted": "Gamma pays net 40."
    });
    let thread = w.t.rt.chat.create_thread(&ctx, None, ts()).await.unwrap();
    let sink = CollectSteps::new();
    for i in 0..turns {
        w.t.rt
            .chat_ask(
                &ctx,
                thread.id,
                &format!("Question {i}?"),
                &sink,
                &ko_chat::Stop::new(),
                ts(),
            )
            .await
            .unwrap();
    }
    // The asks queued their own jobs (memories); they are not the job under test.
    Worker::new(w.e.rt.clone()).run_until_idle(ts()).await;
    w.e.script.lock().unwrap().clear();
    thread.id
}

/// A real chat writer: a new thread (which writes its own scope), or one more question in
/// `thread` (a turn, then the thread summary written the first time and rewritten after).
fn chat_exchange(w: &World, thread: ko_chat::ThreadId, n: usize) -> Racer {
    let runtime = w.e.rt.clone();
    let tenant = w.t.id();
    let ctx = w.t.admin_ctx();
    Box::new(move || {
        Box::pin(async move {
            let rt = runtime.tenant(tenant).await.unwrap();
            if n.is_multiple_of(3) {
                rt.chat.create_thread(&ctx, None, ts()).await.unwrap();
            } else {
                rt.chat_ask(
                    &ctx,
                    thread,
                    &format!("And {n}?"),
                    &CollectSteps::new(),
                    &ko_chat::Stop::new(),
                    ts(),
                )
                .await
                .unwrap();
            }
        })
    })
}

fn committed(w: &World, message: &str) -> usize {
    w.counting
        .commits()
        .iter()
        .filter(|(_, m)| m == message)
        .count()
}

#[tokio::test]
async fn a_chat_exchange_landing_during_an_ingest_job_costs_it_commits_and_nothing_else() {
    let quiet = world(100).await;
    queue_group(&quiet).await;
    quiet.e.script_ok(group_extraction());
    assert!(Worker::new(quiet.e.rt.clone()).run_once(ts()).await);
    let expected = written(&quiet.t).await;
    let (extractions, checks) = (calls(&quiet, "Extraction"), calls(&quiet, "ConflictCheck"));

    for racers in [1usize, 6, 25] {
        let w = world(100).await;
        let thread = seeded_thread(&w, 12).await;
        let (summaries, creates) = (
            committed(&w, "summarise chat thread"),
            committed(&w, "create chat thread"),
        );
        let before = (calls(&w, "Extraction"), calls(&w, "ConflictCheck"));
        let attempted = w.counting.ingest_attempts_of("extract knowledge");
        let ids = queue_group(&w).await;
        w.e.script_ok(group_extraction());
        {
            let mut queue = w.counting.ingest_racers.lock().unwrap();
            for n in 0..racers {
                queue.push_back(chat_exchange(&w, thread, n));
            }
        }

        // One lease, one run of the job.
        assert!(Worker::new(w.e.rt.clone()).run_once(ts()).await);
        assert!(w.counting.ingest_racers.lock().unwrap().is_empty());
        assert_eq!(
            w.counting.ingest_attempts_of("extract knowledge") - attempted,
            racers + 1,
            "{racers} chat exchanges: the extraction commit was written again for each"
        );
        // The racers were what the spec names: summaries written and rewritten, threads made.
        let asks = (0..racers).filter(|n| !n.is_multiple_of(3)).count();
        assert_eq!(committed(&w, "summarise chat thread") - summaries, asks);
        assert_eq!(committed(&w, "create chat thread") - creates, racers - asks);

        // Handled once: no model call again, nothing extracted again, the same result.
        assert_eq!(calls(&w, "Extraction") - before.0, extractions, "{racers}");
        assert_eq!(calls(&w, "ConflictCheck") - before.1, checks, "{racers}");
        assert_eq!(written(&w.t).await, expected, "{racers}");
        assert!(w.e.queue.dead().await.is_empty());
        let left = w.e.queue.unfinished().await;
        assert!(
            left.iter().all(|q| q.attempts == 0
                && match &q.job {
                    Job::Ingest { sources, .. } => sources.iter().all(|s| !ids.contains(s)),
                    _ => true,
                }),
            "{left:?}"
        );
    }
}
