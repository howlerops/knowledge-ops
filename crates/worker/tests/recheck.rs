#![allow(clippy::unwrap_used)]
//! Spec 0199: the conflict re-check pass over statements that are already saved. Offline: a
//! mock model whose conflict judge can be switched off while statements are saved (a check that
//! failed at the time) and a memory queue. The Postgres queue variant is in `ko-api`'s
//! `tests/recheck.rs`.

mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use common::*;
use ko_conflict::STRUCTURAL_HINT;
use ko_conflict::recheck::{RecheckPass, RecheckStatus};
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, ModelError, Purpose, Usage};
use ko_store::Ref;
use ko_worker::{Job, JobQueue, JobRetry, MemoryQueue, RecheckStart, Worker};
use serde_json::{Value, json};

/// When the statements are saved.
fn saved_at() -> DateTime<Utc> {
    ts()
}

/// When a pass starts and runs: after every statement above was saved.
fn pass_at() -> DateTime<Utc> {
    ts() + Duration::hours(1)
}

fn ok(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage {
            input_tokens: INPUT,
            output_tokens: OUTPUT,
        },
        model: "mock".into(),
    })
}

struct Lab {
    e: Env,
    t: T,
    /// While true the conflict judge's replies are unusable (as when a check failed at save time).
    judge_down: Arc<AtomicBool>,
    /// While true the provider fails every conflict check with an error that is not a reply.
    provider_down: Arc<AtomicBool>,
    extractions: Arc<Mutex<VecDeque<Value>>>,
}

/// A judge that agrees with the structural rule, an extraction queue the test fills, and a
/// summary model for the packs.
async fn lab() -> Lab {
    let judge_down = Arc::new(AtomicBool::new(false));
    let provider_down = Arc::new(AtomicBool::new(false));
    let provider = provider_down.clone();
    let extractions: Arc<Mutex<VecDeque<Value>>> = Arc::default();
    let (down, queue) = (judge_down.clone(), extractions.clone());
    let chat = Arc::new(MockChat::new().with_handler(move |req| match req.purpose {
        Purpose::Extraction => match queue.lock().unwrap().pop_front() {
            Some(v) => ok(v),
            None => Err(ModelError::Scripted("no extraction reply queued".into())),
        },
        Purpose::ConflictCheck => {
            if provider.load(Ordering::SeqCst) {
                return Err(ModelError::Scripted("provider down".into()));
            }
            if down.load(Ordering::SeqCst) {
                return Err(ModelError::SchemaViolation("scripted: judge down".into()));
            }
            let results: Vec<Value> = req
                .messages
                .iter()
                .flat_map(|m| m.content.lines())
                .filter(|l| l.contains(STRUCTURAL_HINT))
                .filter_map(|l| l.strip_prefix('[')?.split_once(']')?.0.parse::<i64>().ok())
                .map(|i| json!({ "index": i, "relation": "contradicts", "explanation": "x" }))
                .collect();
            ok(json!({ "results": results }))
        }
        Purpose::Summary => ok(json!({ "summary": "Summary [1]" })),
        _ => Err(ModelError::Scripted("unexpected purpose".into())),
    }));
    let (e, _counting) = env().counted(chat);
    let t = e.tenant("acme-co").await;
    Lab {
        e,
        t,
        judge_down,
        provider_down,
        extractions,
    }
}

impl Lab {
    /// Saves "Acme <predicate> is <value>." the way a person's save is worked: a source, an
    /// extraction, the ingest job (with its conflict check).
    async fn save(&self, predicate: &str, value: &str) -> ClaimId {
        self.save_for(&self.t, predicate, value, None, saved_at())
            .await
    }

    async fn save_for(
        &self,
        t: &T,
        predicate: &str,
        value: &str,
        author: Option<PersonId>,
        now: DateTime<Utc>,
    ) -> ClaimId {
        let before: Vec<ClaimId> = t.claims().await.iter().map(|c| c.value.id).collect();
        let statement = format!("Acme {predicate} is {value}.");
        let src = t.source(&statement, author).await;
        self.extractions
            .lock()
            .unwrap()
            .push_back(extraction(vec![acme_claim(
                predicate, value, &statement, 1,
            )]));
        self.e
            .queue
            .enqueue(Job::Ingest {
                tenant: t.id(),
                sources: vec![src],
                cause: Cause::Human,
            })
            .await
            .unwrap();
        Worker::new(self.e.rt.clone()).run_until_idle(now).await;
        t.claims()
            .await
            .into_iter()
            .map(|c| c.value.id)
            .find(|id| !before.contains(id))
            .unwrap()
    }

    /// `pairs` statements about Acme that disagree two by two (30 and 60 days), saved while the
    /// judge is down, so nothing was ever compared.
    async fn missed(&self, pairs: usize) {
        self.judge_down.store(true, Ordering::SeqCst);
        for i in 0..pairs {
            self.save(&format!("term_{i}"), "30").await;
            self.save(&format!("term_{i}"), "60").await;
        }
        self.judge_down.store(false, Ordering::SeqCst);
    }

    async fn start(&self, t: &T, cap: Option<u64>) -> RecheckStart {
        t.rt.start_recheck(&t.admin_ctx(), cap, false, pass_at())
            .await
            .unwrap()
    }

    async fn run(&self) {
        Worker::new(self.e.rt.clone())
            .run_until_idle(pass_at())
            .await;
        assert!(self.e.queue.dead().await.is_empty());
    }

    /// Like `run`, a minute on: what is saved in it is asserted after the pass began.
    async fn run_later(&self) {
        Worker::new(self.e.rt.clone())
            .run_until_idle(pass_at() + Duration::minutes(1))
            .await;
        assert!(self.e.queue.dead().await.is_empty());
    }

    async fn pass(&self, t: &T) -> RecheckPass {
        t.rt.recheck_status(&t.admin_ctx()).await.unwrap().unwrap()
    }

    fn checks(&self) -> usize {
        self.e
            .chat
            .requests()
            .iter()
            .filter(|r| r.purpose == Purpose::ConflictCheck)
            .count()
    }
}

#[tokio::test]
async fn it_finds_a_contradiction_the_save_path_missed_because_the_model_failed() {
    let lab = lab().await;
    lab.missed(2).await;
    assert!(
        lab.t.all::<Conflict>().await.is_empty(),
        "missed at save time"
    );
    assert_eq!(lab.t.claims().await.len(), 4);
    let base = lab.checks();
    assert!(
        lab.t
            .rt
            .recheck_status(&lab.t.admin_ctx())
            .await
            .unwrap()
            .is_none(),
        "idle before the first pass"
    );

    let started = lab.start(&lab.t, None).await;
    let RecheckStart::Started(pass) = started else {
        panic!("{started:?}");
    };
    assert_eq!(
        (pass.total, pass.checked, pass.status),
        (4, 0, RecheckStatus::Running)
    );
    lab.run().await;

    let pass = lab.pass(&lab.t).await;
    assert_eq!(pass.status, RecheckStatus::Done);
    assert_eq!((pass.checked, pass.total), (4, 4));
    assert_eq!(pass.contradictions, 2);
    assert_eq!(pass.conflicts_opened, 2);
    assert!(pass.finished_at.is_some());
    assert_eq!(
        pass.model_calls, 3,
        "4 statements in one batch: the first has no one before it"
    );
    assert_eq!(
        pass.model_calls as usize,
        lab.checks() - base,
        "every check is counted"
    );
    let conflicts = lab.t.all::<Conflict>().await;
    assert_eq!(conflicts.len(), 2);
    assert!(
        conflicts
            .iter()
            .all(|c| c.value.status == ConflictStatus::Open)
    );
    // The same detection as a save: a question per conflict.
    assert_eq!(lab.t.all::<Question>().await.len(), 2);

    // A finished pass is nothing until asked again, and asking again finds nothing new.
    let calls = lab.checks();
    lab.run().await;
    assert_eq!(lab.checks(), calls);
    let RecheckStart::Started(second) = lab.start(&lab.t, None).await else {
        panic!("a finished pass may be started again");
    };
    assert_ne!(second.id, pass.id);
    lab.run().await;
    let again = lab.pass(&lab.t).await;
    assert_eq!(again.status, RecheckStatus::Done);
    assert_eq!((again.contradictions, again.conflicts_opened), (0, 0));
    assert_eq!(lab.t.all::<Conflict>().await.len(), 2);
}

#[tokio::test]
async fn a_known_pair_is_not_recorded_or_reopened_open_resolved_or_dismissed() {
    let lab = lab().await;
    let (a_open, b_open) = (lab.save("open", "30").await, lab.save("open", "60").await);
    let (a_res, _) = (
        lab.save("resolved", "30").await,
        lab.save("resolved", "60").await,
    );
    let (a_dis, _) = (
        lab.save("dismissed", "30").await,
        lab.save("dismissed", "60").await,
    );
    let conflicts = lab.t.all::<Conflict>().await;
    assert_eq!(conflicts.len(), 3, "the save path found all three");
    let id_of = |claim: ClaimId| {
        conflicts
            .iter()
            .find(|c| c.value.claims.contains(&claim))
            .unwrap()
            .value
            .id
    };
    lab.t
        .rt
        .resolve_conflict(
            &lab.t.admin_ctx(),
            id_of(a_res),
            Some(a_res),
            "30",
            saved_at(),
        )
        .await
        .unwrap();
    lab.t
        .rt
        .conflicts
        .resolve(
            &lab.t.admin_ctx(),
            &BranchName::main(),
            id_of(a_dis),
            None,
            "both",
            saved_at(),
        )
        .await
        .unwrap();
    Worker::new(lab.e.rt.clone())
        .run_until_idle(saved_at())
        .await;
    let snapshot = |cs: Vec<Record<Conflict>>| {
        let mut v: Vec<_> = cs
            .into_iter()
            .map(|c| (c.value.id, c.value.status, c.value.claims))
            .collect();
        v.sort_by_key(|(id, _, _)| *id);
        v
    };
    let before = snapshot(lab.t.all::<Conflict>().await);
    let questions = lab.t.all::<Question>().await.len();
    let statuses: Vec<_> = before.iter().map(|(_, s, _)| s.clone()).collect();
    for want in [
        ConflictStatus::Open,
        ConflictStatus::Resolved,
        ConflictStatus::Dismissed,
    ] {
        assert!(statuses.contains(&want), "{want:?}");
    }

    lab.start(&lab.t, None).await;
    lab.run().await;

    let pass = lab.pass(&lab.t).await;
    assert_eq!(pass.status, RecheckStatus::Done);
    assert_eq!(
        (pass.contradictions, pass.conflicts_opened),
        (0, 0),
        "{pass:?}"
    );
    assert_eq!(snapshot(lab.t.all::<Conflict>().await), before);
    assert_eq!(lab.t.all::<Question>().await.len(), questions);
    // The open pair really was looked at (it is two active claims), not skipped.
    assert!(pass.checked >= 4, "{pass:?}");
    let _ = (a_open, b_open);
}

#[tokio::test]
async fn it_carries_on_from_its_cursor_after_the_worker_that_ran_it_was_lost() {
    let lab = lab().await;
    lab.missed(10).await; // 20 statements: batches of 8, 8, 4
    let base = lab.checks();
    let RecheckStart::Started(pass) = lab.start(&lab.t, None).await else {
        panic!("started");
    };
    // One batch runs; its job for the next one is queued behind...
    assert!(Worker::new(lab.e.rt.clone()).run_once(pass_at()).await);
    let after_one = lab.pass(&lab.t).await;
    assert_eq!(after_one.status, RecheckStatus::Running);
    assert_eq!(after_one.checked, 8);
    assert!(after_one.cursor.is_some());
    assert_eq!(after_one.model_calls as usize, lab.checks() - base);
    // ... and the worker with its queue is lost (a restart on the memory queue loses its jobs).
    let queue = Arc::new(MemoryQueue::new());
    let rt2 = lab.e.runtime_with_queue(queue.clone());
    let t2 = rt2.tenant(lab.t.id()).await.unwrap();
    // Asking to start again carries the pass on rather than beginning another.
    let resumed = t2
        .start_recheck(&lab.t.admin_ctx(), None, false, pass_at())
        .await
        .unwrap();
    assert!(
        matches!(&resumed, RecheckStart::Resumed(p) if p.id == pass.id),
        "{resumed:?}"
    );
    Worker::new(rt2.clone()).run_until_idle(pass_at()).await;

    let done = t2
        .recheck_status(&lab.t.admin_ctx())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.id, pass.id);
    assert_eq!(done.status, RecheckStatus::Done);
    assert_eq!((done.checked, done.total), (20, 20));
    assert_eq!(done.contradictions, 10);
    // The first 8 were not checked again: every claim but the first of the pass (nothing comes
    // before it) was asked about exactly once.
    assert_eq!(lab.checks() - base, 19);
    assert_eq!(done.model_calls, 19);
    assert_eq!(lab.t.all::<Conflict>().await.len(), 10);
}

#[tokio::test]
async fn the_tick_gives_a_pass_without_a_job_its_next_batch() {
    let lab = lab().await;
    lab.missed(3).await;
    lab.start(&lab.t, None).await;
    // The job is lost with the process; nobody asks again. The next tick notices.
    let queue = Arc::new(MemoryQueue::new());
    let rt2 = lab.e.runtime_with_queue(queue.clone());
    queue
        .enqueue(Job::Tick { tenant: lab.t.id() })
        .await
        .unwrap();
    Worker::new(rt2.clone()).run_until_idle(pass_at()).await;
    let t2 = rt2.tenant(lab.t.id()).await.unwrap();
    let done = t2
        .recheck_status(&lab.t.admin_ctx())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.status, RecheckStatus::Done);
    assert_eq!(lab.t.all::<Conflict>().await.len(), 3);
}

#[tokio::test]
async fn a_running_pass_is_not_started_twice() {
    let lab = lab().await;
    lab.missed(1).await;
    assert!(matches!(
        lab.start(&lab.t, None).await,
        RecheckStart::Started(_)
    ));
    let second = lab.start(&lab.t, None).await;
    assert!(
        matches!(second, RecheckStart::AlreadyRunning(_)),
        "{second:?}"
    );
    // Still one job, not two.
    assert_eq!(lab.e.queue.pending().await, 1);
    lab.run().await;
    assert!(matches!(
        lab.start(&lab.t, None).await,
        RecheckStart::Started(_)
    ));
}

#[tokio::test]
async fn only_an_admin_starts_or_reads_a_pass() {
    let lab = lab().await;
    let member = lab.t.add_person("Bo", &[]).await;
    let ctx = lab.t.rt_ctx(member);
    assert!(
        lab.t
            .rt
            .start_recheck(&ctx, None, false, pass_at())
            .await
            .is_err()
    );
    assert!(lab.t.rt.recheck_status(&ctx).await.is_err());
    assert_eq!(lab.e.queue.pending().await, 0);
}

#[tokio::test]
async fn it_stops_at_the_ceiling_and_says_so() {
    let lab = lab().await;
    lab.missed(10).await; // 20 statements, one model call each
    let before = lab.checks();
    lab.start(&lab.t, Some(11)).await; // batches of 8 and then 3
    lab.run().await;

    let pass = lab.pass(&lab.t).await;
    assert_eq!(pass.status, RecheckStatus::StoppedAtCap);
    assert_eq!(pass.max_model_calls, 11);
    assert_eq!(pass.model_calls, 11);
    assert_eq!(
        lab.checks() - before,
        11,
        "not one request past the ceiling"
    );
    // Batches of 8 and 4 statements: the first one of the pass makes no call.
    assert_eq!(pass.checked, 12);
    assert!(pass.checked < pass.total);
    assert!(pass.finished_at.is_some());
    assert!(
        lab.e.queue.pending().await == 0,
        "no further batch is queued"
    );

    // Asking again begins a new pass with its own ceiling, from where the first one got to: only
    // the 8 statements it did not reach are looked at. What the first one recorded is not
    // recorded twice.
    let found_first = lab.t.all::<Conflict>().await.len();
    lab.start(&lab.t, Some(1_000)).await;
    lab.run().await;
    let second = lab.pass(&lab.t).await;
    assert_eq!(second.status, RecheckStatus::Done);
    assert_eq!((second.total, second.checked), (8, 8));
    assert_eq!(lab.t.all::<Conflict>().await.len(), 10);
    assert!(
        found_first < 10,
        "the first pass did not get to all of them"
    );
    assert_eq!(second.contradictions as usize, 10 - found_first);
}

#[tokio::test]
async fn a_ceiling_that_covers_everything_ends_done_not_stopped() {
    let lab = lab().await;
    lab.missed(2).await;
    // 4 statements in one batch: the first has nothing before it to be compared with, so 3 calls
    // of the 4 allowed.
    lab.start(&lab.t, Some(4)).await;
    lab.run().await;
    let pass = lab.pass(&lab.t).await;
    assert_eq!(pass.status, RecheckStatus::Done);
    assert_eq!(pass.model_calls, 3);
}

#[tokio::test]
async fn live_saves_wait_for_one_batch_at_most() {
    let mut lab = lab().await;
    // The bound of the lane: with the lane held for a batch's checks (`with_model_phase_in_flight`
    // 1, as before spec 0226). Beside the lane a save waits for none of a batch's model calls:
    // `model_calls_beside_lane.rs::a_save_goes_ahead_while_a_recheck_batch_waits_for_the_model`.
    lab.e.rt = lab.e.rt.clone().with_model_phase_in_flight(1);
    lab.missed(10).await; // 20 statements: three batches
    lab.start(&lab.t, None).await;
    // A person saves while the pass is queued behind nothing but itself.
    let live = lab.t.source("Acme live_fact is yes.", None).await;
    lab.extractions
        .lock()
        .unwrap()
        .push_back(extraction(vec![acme_claim(
            "live_fact",
            "yes",
            "Acme live_fact is yes.",
            1,
        )]));
    lab.e
        .queue
        .enqueue(Job::Ingest {
            tenant: lab.t.id(),
            sources: vec![live],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    let marker = lab.e.chat.requests().len();

    lab.run_later().await;

    let log: Vec<Purpose> = lab.e.chat.requests()[marker..]
        .iter()
        .map(|r| r.purpose)
        .collect();
    let extraction_at = log.iter().position(|p| *p == Purpose::Extraction).unwrap();
    let checks_before = log[..extraction_at]
        .iter()
        .filter(|p| **p == Purpose::ConflictCheck)
        .count();
    assert_eq!(
        checks_before,
        ko_conflict::recheck::DEFAULT_BATCH - 1, // the first statement of the pass makes no call
        "the save was worked after the first batch, before the second"
    );
    let pass = lab.pass(&lab.t).await;
    assert_eq!(pass.status, RecheckStatus::Done);
    assert_eq!(pass.contradictions, 10);
    // The statement saved during the pass belongs to the save path, not to the pass: it was
    // asserted after the pass began.
    assert_eq!(pass.total, 20);
    assert_eq!(pass.checked, 20);
}

#[tokio::test]
async fn erased_statements_are_skipped() {
    let lab = lab().await;
    let author = lab.t.add_person("Cy", &[]).await;
    lab.judge_down.store(true, Ordering::SeqCst);
    let a = lab.save("secret", "30").await;
    lab.save_for(&lab.t, "secret", "60", Some(author), saved_at())
        .await;
    lab.save("open", "30").await;
    lab.save("open", "60").await;
    lab.judge_down.store(false, Ordering::SeqCst);
    // The second side's author is erased: their statement is retracted and made unreadable.
    lab.t
        .rt
        .erase_person(&lab.t.admin_ctx(), author, saved_at())
        .await
        .unwrap();
    Worker::new(lab.e.rt.clone())
        .run_until_idle(saved_at())
        .await;
    let marker = lab.e.chat.requests().len();

    lab.start(&lab.t, None).await;
    lab.run().await;

    let pass = lab.pass(&lab.t).await;
    assert_eq!(pass.status, RecheckStatus::Done);
    assert_eq!(pass.total, 3, "the erased statement is not covered");
    assert_eq!(pass.checked, 3);
    // Only the open pair is a contradiction now; the erased side is never put to the model.
    assert_eq!(pass.contradictions, 1);
    let prompts: String = lab.e.chat.requests()[marker..]
        .iter()
        .filter(|r| r.purpose == Purpose::ConflictCheck)
        .flat_map(|r| r.messages.iter().map(|m| m.content.clone()))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!prompts.contains("secret is 60"), "{prompts}");
    assert!(
        prompts.contains("secret is 30"),
        "its other side is still a statement"
    );
    let conflicts = lab.t.all::<Conflict>().await;
    assert_eq!(conflicts.len(), 1);
    assert!(!conflicts[0].value.claims.contains(&a));
}

#[tokio::test]
async fn another_tenant_is_untouched() {
    let lab = lab().await;
    let other = lab.e.tenant("beta-co").await;
    lab.judge_down.store(true, Ordering::SeqCst);
    lab.save_for(&lab.t, "terms", "30", None, saved_at()).await;
    lab.save_for(&lab.t, "terms", "60", None, saved_at()).await;
    lab.save_for(&other, "terms", "30", None, saved_at()).await;
    lab.save_for(&other, "terms", "60", None, saved_at()).await;
    lab.judge_down.store(false, Ordering::SeqCst);
    let head_other = ko_store::Store::resolve(&*other.store(), &other.sys(), &Ref::main())
        .await
        .unwrap();
    let marker = lab.e.chat.requests().len();

    lab.start(&lab.t, None).await;
    lab.run().await;

    assert_eq!(lab.t.all::<Conflict>().await.len(), 1);
    assert!(other.all::<Conflict>().await.is_empty());
    assert_eq!(
        ko_store::Store::resolve(&*other.store(), &other.sys(), &Ref::main())
            .await
            .unwrap(),
        head_other,
        "nothing was written to the other tenant"
    );
    assert!(
        other
            .rt
            .recheck_status(&other.admin_ctx())
            .await
            .unwrap()
            .is_none()
    );
    // And it never asked a model about the other tenant's statements: 2 statements, 1 call (the
    // first of a batch has nothing before it to be compared with).
    assert_eq!(lab.checks() - marker_checks(&lab, marker), 1);
    // Its own pass is its own.
    lab.start(&other, None).await;
    lab.run().await;
    assert_eq!(other.all::<Conflict>().await.len(), 1);
    assert_eq!(lab.t.all::<Conflict>().await.len(), 1);
}

/// ConflictCheck requests made before `marker` requests.
fn marker_checks(lab: &Lab, marker: usize) -> usize {
    lab.e.chat.requests()[..marker]
        .iter()
        .filter(|r| r.purpose == Purpose::ConflictCheck)
        .count()
}

#[tokio::test]
async fn a_batch_that_keeps_failing_ends_the_pass_as_failed() {
    let lab = lab().await;
    lab.missed(1).await;
    lab.start(&lab.t, None).await;
    // The provider fails with an error that is not an unusable reply: the queue retries the batch
    // and gives up on the third failure; the pass says so instead of staying running.
    lab.provider_down.store(true, Ordering::SeqCst);
    let no_waiting = JobRetry {
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        ..JobRetry::default()
    };
    Worker::new(lab.e.rt.clone().with_job_retry(no_waiting))
        .run_until_idle(pass_at())
        .await;
    assert_eq!(lab.e.queue.dead().await.len(), 1);
    let pass = lab.pass(&lab.t).await;
    assert_eq!(pass.status, RecheckStatus::Failed);
    assert!(pass.finished_at.is_some());
    assert_eq!(pass.checked, 0, "nothing of the failed batch was counted");
    // A failed pass may be started again.
    lab.provider_down.store(false, Ordering::SeqCst);
    assert!(matches!(
        lab.start(&lab.t, None).await,
        RecheckStart::Started(_)
    ));
}

/// Starts a pass at `now` and works it through.
async fn pass_at_time(lab: &Lab, cap: Option<u64>, full: bool, now: DateTime<Utc>) -> RecheckPass {
    let started = lab
        .t
        .rt
        .start_recheck(&lab.t.admin_ctx(), cap, full, now)
        .await
        .unwrap();
    assert!(matches!(started, RecheckStart::Started(_)), "{started:?}");
    Worker::new(lab.e.rt.clone()).run_until_idle(now).await;
    assert!(lab.e.queue.dead().await.is_empty());
    lab.pass(&lab.t).await
}

#[tokio::test]
async fn a_second_pass_on_unchanged_data_makes_no_model_call() {
    let lab = lab().await;
    lab.missed(3).await;
    let first = pass_at_time(&lab, None, false, pass_at()).await;
    assert_eq!(first.status, RecheckStatus::Done);
    assert_eq!(first.contradictions, 3);
    let calls = lab.checks();

    let second = pass_at_time(&lab, None, false, pass_at() + Duration::hours(1)).await;
    assert_eq!(second.status, RecheckStatus::Done);
    assert_ne!(second.id, first.id);
    assert_eq!(
        (second.total, second.checked, second.model_calls),
        (0, 0, 0)
    );
    assert_eq!(lab.checks(), calls, "nothing was asked");
    assert!(!second.full);
    assert_eq!(lab.t.all::<Conflict>().await.len(), 3);
}

#[tokio::test]
async fn after_one_new_statement_a_pass_makes_only_that_statements_calls() {
    let lab = lab().await;
    lab.missed(3).await;
    pass_at_time(&lab, None, false, pass_at()).await;
    let conflicts = lab.t.all::<Conflict>().await.len();

    // A new statement whose check fails when it is saved, a day later.
    let saved = ts() + Duration::days(1);
    lab.judge_down.store(true, Ordering::SeqCst);
    lab.save_for(&lab.t, "term_0", "90", None, saved).await;
    lab.judge_down.store(false, Ordering::SeqCst);
    let calls = lab.checks();

    let pass = pass_at_time(&lab, None, false, saved + Duration::hours(1)).await;
    assert_eq!(pass.status, RecheckStatus::Done);
    assert_eq!((pass.total, pass.checked), (1, 1));
    assert_eq!(pass.model_calls, 1);
    assert_eq!(
        lab.checks() - calls,
        1,
        "one request, for the new statement"
    );
    // It disagrees with the 30 and the 60 of its matter: two pairs, joining that matter's
    // conflict.
    assert_eq!(pass.contradictions, 2);
    assert_eq!(lab.t.all::<Conflict>().await.len(), conflicts);
}

#[tokio::test]
async fn full_looks_at_everything_again() {
    let lab = lab().await;
    lab.missed(3).await; // 6 statements, 5 calls in a pass
    let first = pass_at_time(&lab, None, false, pass_at()).await;
    assert_eq!(first.model_calls, 5);
    let calls = lab.checks();

    let full = pass_at_time(&lab, None, true, pass_at() + Duration::hours(1)).await;
    assert!(full.full);
    assert_eq!(full.status, RecheckStatus::Done);
    assert_eq!((full.total, full.checked), (6, 6));
    assert_eq!(full.model_calls, 5, "the same calls as the first pass");
    assert_eq!(lab.checks() - calls, 5);
    // The pairs were known: nothing recorded or opened again.
    assert_eq!((full.contradictions, full.conflicts_opened), (0, 0));
    assert_eq!(lab.t.all::<Conflict>().await.len(), 3);
}

#[tokio::test]
async fn statements_the_model_gave_no_answer_for_are_looked_at_by_the_next_pass() {
    let lab = lab().await;
    lab.missed(2).await; // 4 statements
    // The judge is still down during the pass: nothing usable comes back.
    lab.judge_down.store(true, Ordering::SeqCst);
    let first = pass_at_time(&lab, None, false, pass_at()).await;
    assert_eq!(first.status, RecheckStatus::Done);
    assert_eq!(first.contradictions, 0);
    assert_eq!(
        first.unchecked, 3,
        "the first of them had nothing to be asked about"
    );
    assert!(first.hold.is_some());
    lab.judge_down.store(false, Ordering::SeqCst);

    // The pass after it starts from the first one it could not judge, though it ended `done`.
    let second = pass_at_time(&lab, None, false, pass_at() + Duration::hours(1)).await;
    assert_eq!(second.status, RecheckStatus::Done);
    assert_eq!(second.contradictions, 2);
    assert_eq!(second.unchecked, 0);
    assert!(second.total >= 3);
    let third = pass_at_time(&lab, None, false, pass_at() + Duration::hours(2)).await;
    assert_eq!(
        (third.total, third.model_calls),
        (0, 0),
        "now it is all covered"
    );
}

#[tokio::test]
async fn a_pass_that_stopped_at_its_ceiling_is_finished_by_the_next_one_only() {
    let lab = lab().await;
    lab.missed(5).await; // 10 statements
    let first = pass_at_time(&lab, Some(4), false, pass_at()).await;
    assert_eq!(first.status, RecheckStatus::StoppedAtCap);
    let done_by_first = first.checked;
    let calls = lab.checks();
    let second = pass_at_time(&lab, None, false, pass_at() + Duration::hours(1)).await;
    assert_eq!(second.status, RecheckStatus::Done);
    assert_eq!(second.total, 10 - done_by_first);
    assert_eq!(lab.t.all::<Conflict>().await.len(), 5);
    assert!(lab.checks() - calls <= (10 - done_by_first) as usize);
}
