#![allow(clippy::unwrap_used)]
//! Spec 0110: waiting `Ingest` jobs of a tenant are ingested together. Counted, never timed;
//! the model is a mock and nothing sleeps.
mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::*;
use ko_kernel::*;
use ko_worker::{
    Job, JobQueue, JobRetry, MAX_ATTEMPTS, MAX_COALESCED_SOURCES, MemoryQueue, Worker,
};

type Counts = BTreeMap<String, usize>;

/// A fact source ("Fact K: ...") of the tenant, and an `Ingest` job queued for it alone.
async fn save(t: &T, e: &Env, text: &str, cause: Cause) -> (SourceId, u64) {
    let source = t.source(text, None).await;
    let id = e
        .queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![source],
            cause,
        })
        .await
        .unwrap();
    (source, id)
}

async fn save_facts(t: &T, e: &Env, range: std::ops::Range<usize>) -> Vec<(SourceId, u64)> {
    let mut out = Vec::new();
    for k in range {
        let text = format!("Fact {k}: Acme attr_{k} is value_{k}.");
        out.push(save(t, e, &text, Cause::Human).await);
    }
    out
}

fn delta(now: &Counts, before: &Counts) -> Counts {
    now.iter()
        .map(|(k, v)| (k.clone(), v - before.get(k).copied().unwrap_or(0)))
        .collect()
}

/// A worker with coalescing on, as the server runs it.
fn grouped(rt: ko_worker::Runtime) -> Worker {
    Worker::new(rt).with_max_coalesced(MAX_COALESCED_SOURCES)
}

fn no_waiting() -> JobRetry {
    JobRetry {
        sleeper: Some(Arc::new(|_| Box::pin(async {}))),
        ..JobRetry::default()
    }
}

struct Run {
    jobs: usize,
    commits: usize,
    steps: Counts,
    calls: Counts,
    statements: Vec<String>,
}

/// `facts` one-line saves of one tenant, after one warm-up save (so entities exist and the
/// numbers are the steady state), run to idle with at most `max` sources per ingest.
async fn run_facts(facts: usize, max: usize) -> Run {
    let (e, counting) = env().counted(fact_chat());
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone().with_job_retry(no_waiting())).with_max_coalesced(max);
    save_facts(&t, &e, 0..1).await;
    worker.run_until_idle(ts()).await;

    save_facts(&t, &e, 1..facts + 1).await;
    counting.reset();
    let before = calls_by_purpose(&e.chat);
    let jobs = worker.run_until_idle(ts()).await;
    assert!(e.queue.dead().await.is_empty());
    assert!(e.queue.unfinished().await.is_empty());
    let mut statements: Vec<String> = t
        .claims()
        .await
        .into_iter()
        .map(|c| c.value.statement)
        .collect();
    statements.sort();
    Run {
        jobs,
        commits: counting.commit_count(),
        steps: counting.commits_by_step().into_iter().collect(),
        calls: delta(&calls_by_purpose(&e.chat), &before),
        statements,
    }
}

#[tokio::test]
async fn forty_saves_are_ingested_in_two_jobs_with_a_twentieth_of_the_commits() {
    let alone = run_facts(40, 1).await;
    let together = run_facts(40, MAX_COALESCED_SOURCES).await;
    println!(
        "40 saves, one by one: jobs {} commits {} {:?} model calls {:?}",
        alone.jobs, alone.commits, alone.steps, alone.calls
    );
    println!(
        "40 saves, coalesced:  jobs {} commits {} {:?} model calls {:?}",
        together.jobs, together.commits, together.steps, together.calls
    );

    assert_eq!(alone.jobs, 40);
    assert_eq!(MAX_COALESCED_SOURCES, 20);
    assert_eq!(together.jobs, 2, "20 sources per job");
    // Every fact is readable, once, in both runs: the same claims.
    assert_eq!(together.statements.len(), 41);
    assert_eq!(together.statements, alone.statements);
    for k in 0..=40 {
        assert!(
            together
                .statements
                .contains(&format!("Acme attr_{k} is value_{k}.")),
            "fact {k}"
        );
    }
    // The stated factor: at least 10 times fewer commits (measured: about 19).
    assert!(
        together.commits * 10 <= alone.commits,
        "{} commits against {}",
        together.commits,
        alone.commits
    );
    // And model calls: extraction, conflict check and pack summaries are per group.
    let calls = |r: &Run| r.calls.values().sum::<usize>();
    // The conflict check is one call per claim (ko-conflict), so calls fall less than commits.
    assert!(calls(&together) * 5 <= calls(&alone));
}

#[tokio::test]
async fn the_limit_is_in_sources_and_never_passed() {
    let (e, _) = env().counted(fact_chat());
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone()).with_max_coalesced(7);
    save_facts(&t, &e, 0..15).await;
    // 7 + 7 + 1.
    assert_eq!(worker.run_until_idle(ts()).await, 3);
    assert_eq!(t.claims().await.len(), 15);

    // A job with several sources counts all of them.
    let mut sources = Vec::new();
    for k in 15..21 {
        sources.push(
            t.source(&format!("Fact {k}: Acme attr_{k} is value_{k}."), None)
                .await,
        );
    }
    for pair in sources.chunks(2) {
        e.queue
            .enqueue(Job::Ingest {
                tenant: t.id(),
                sources: pair.to_vec(),
                cause: Cause::Human,
            })
            .await
            .unwrap();
    }
    // 2 + 2 + 2 sources fit under 7: one job.
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    assert_eq!(t.claims().await.len(), 21);
}

#[tokio::test]
async fn other_causes_other_kinds_and_other_tenants_are_not_taken() {
    let (e, _) = env().counted(fact_chat());
    let a = e.tenant("acme-co").await;
    let b = e.tenant("beta-co").await;
    let worker = grouped(e.rt.clone());
    save(&a, &e, "Fact 1: Acme attr_1 is value_1.", Cause::Human).await;
    save(
        &a,
        &e,
        "Fact 2: Acme attr_2 is value_2.",
        Cause::System {
            job: "repair".to_owned(),
        },
    )
    .await;
    save(&b, &e, "Fact 3: Acme attr_3 is value_3.", Cause::Human).await;
    e.queue
        .enqueue(Job::FindGaps { tenant: a.id() })
        .await
        .unwrap();
    save(&a, &e, "Fact 4: Acme attr_4 is value_4.", Cause::Human).await;

    // First job: a's Human ingest takes the later Human ingest of a, and nothing else.
    assert!(worker.run_once(ts()).await);
    assert_eq!(e.queue.pending().await, 3);
    let waiting = e.queue.unfinished().await;
    assert!(
        waiting
            .iter()
            .any(|j| matches!(j.job, Job::FindGaps { .. }))
    );
    assert_eq!(a.claims().await.len(), 2);
    assert_eq!(b.claims().await.len(), 0);
    assert_eq!(worker.run_until_idle(ts()).await, 3);
    assert_eq!(a.claims().await.len(), 3);
    assert_eq!(b.claims().await.len(), 1);
}

#[tokio::test]
async fn a_failing_source_in_a_group_dead_letters_only_itself() {
    let (e, _) = env().counted(fact_chat());
    let t = e.tenant("acme-co").await;
    let worker = grouped(e.rt.clone().with_job_retry(no_waiting()));
    let mut ids = Vec::new();
    for k in 0..6 {
        let text = if k == 2 {
            format!("Fact {k}: Acme attr_{k} is value_{k}. POISON")
        } else {
            format!("Fact {k}: Acme attr_{k} is value_{k}.")
        };
        ids.push(save(&t, &e, &text, Cause::Human).await.1);
    }
    let calls_before = calls_by_purpose(&e.chat);

    // First run: the group of six fails, then the jobs run one by one: five are done, the
    // sixth has failed once and is back in the queue with its attempts counted.
    assert!(worker.run_once(ts()).await);
    let left = e.queue.unfinished().await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, ids[2]);
    assert_eq!(
        left[0].attempts, 1,
        "the group's failure is nobody's failure"
    );
    assert!(e.queue.dead().await.is_empty());
    let claims = t.claims().await;
    assert_eq!(claims.len(), 5, "the five others are stored, once each");

    // The bad one now runs alone (never again in a group) and follows the attempts rule.
    assert_eq!(worker.run_until_idle(ts()).await, MAX_ATTEMPTS as usize - 1);
    let dead = e.queue.dead().await;
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].0.id, ids[2]);
    assert_eq!(dead[0].0.attempts, MAX_ATTEMPTS);
    assert!(e.queue.unfinished().await.is_empty());
    assert_eq!(t.claims().await.len(), 5);
    let extraction = delta(&calls_by_purpose(&e.chat), &calls_before)["Extraction"];
    println!("extraction requests with one poisoned source of 6: {extraction}");
}

#[tokio::test]
async fn a_poisoned_leader_does_not_stop_the_others() {
    let (e, _) = env().counted(fact_chat());
    let t = e.tenant("acme-co").await;
    let worker = grouped(e.rt.clone().with_job_retry(no_waiting()));
    let (_, bad) = save(
        &t,
        &e,
        "Fact 0: Acme attr_0 is value_0. POISON",
        Cause::Human,
    )
    .await;
    save_facts(&t, &e, 1..4).await;
    worker.run_until_idle(ts()).await;
    let dead = e.queue.dead().await;
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].0.id, bad);
    assert_eq!(t.claims().await.len(), 3);
}

#[tokio::test]
async fn dropping_the_runner_gives_every_job_of_the_group_back() {
    let (e, counting) = env().counted(fact_chat());
    let t = e.tenant("acme-co").await;
    let ids: Vec<u64> = save_facts(&t, &e, 0..5)
        .await
        .into_iter()
        .map(|(_, id)| id)
        .collect();
    counting
        .hang
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let worker = grouped(e.rt.clone());
    let runner = tokio::spawn(async move { worker.run_once(ts()).await });
    // All five leased: none waiting, none finished.
    while e.queue.pending().await > 0 {
        tokio::task::yield_now().await;
    }
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert!(!runner.is_finished(), "the group is hanging");
    assert_eq!(e.queue.unfinished().await.len(), 5);

    runner.abort();
    assert!(runner.await.unwrap_err().is_cancelled());

    assert_eq!(e.queue.pending().await, 5);
    let back = e.queue.unfinished().await;
    assert_eq!(
        back.iter().map(|j| j.id).collect::<Vec<_>>(),
        ids,
        "in order"
    );
    assert!(back.iter().all(|j| j.attempts == 0));
    assert!(e.queue.dead().await.is_empty());

    // And they run, together, once the store answers.
    counting
        .hang
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let worker = grouped(e.rt.clone());
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    assert_eq!(t.claims().await.len(), 5);
}

#[tokio::test]
async fn a_job_that_already_failed_runs_alone() {
    let (e, _) = env().counted(fact_chat());
    let t = e.tenant("acme-co").await;
    let worker = grouped(e.rt.clone().with_job_retry(no_waiting()));
    let (_, bad) = save(
        &t,
        &e,
        "Fact 0: Acme attr_0 is value_0. POISON",
        Cause::Human,
    )
    .await;
    // It fails alone (nothing waits with it) and goes back with one failure.
    assert!(worker.run_once(ts()).await);
    assert_eq!(e.queue.unfinished().await[0].attempts, 1);
    save_facts(&t, &e, 1..4).await;
    // Queue now: the poisoned job (one failure), then three good ones. The poisoned one is
    // leased first and takes nobody along; after its second failure it is taken by the group
    // of good ones and given back, never run with them.
    let before = calls_by_purpose(&e.chat);
    worker.run_until_idle(ts()).await;
    // The good three were one request: the group never failed because of the bad job.
    let good = calls_by_purpose(&e.chat)["Summary"] - before.get("Summary").copied().unwrap_or(0);
    assert_eq!(good, 6, "one group of three: six packs, summarised once");
    assert_eq!(e.queue.dead().await.len(), 1);
    assert_eq!(e.queue.dead().await[0].0.id, bad);
    assert_eq!(t.claims().await.len(), 3);
}

#[tokio::test]
async fn take_waiting_of_the_memory_queue() {
    let q = MemoryQueue::new();
    let a = TenantId::new();
    let b = TenantId::new();
    let ingest = |tenant: TenantId, n: usize| Job::Ingest {
        tenant,
        sources: vec![SourceId::new(); n],
        cause: Cause::Human,
    };
    let first = q.enqueue(ingest(a, 1)).await.unwrap();
    let other_tenant = q.enqueue(ingest(b, 1)).await.unwrap();
    let gaps = q.enqueue(Job::FindGaps { tenant: a }).await.unwrap();
    let two = q.enqueue(ingest(a, 2)).await.unwrap();
    let three = q.enqueue(ingest(a, 3)).await.unwrap();

    let lead = q.next().await.unwrap();
    assert_eq!(lead.id, first);
    // Only `a`, only what `pick` accepts, oldest first, at most `max`.
    let taken = q
        .take_waiting(a, 1, &|j| matches!(j, Job::Ingest { .. }))
        .await;
    assert_eq!(taken.iter().map(|j| j.id).collect::<Vec<_>>(), vec![two]);
    let taken = q.take_waiting(a, 5, &|_| false).await;
    assert!(taken.is_empty());
    assert_eq!(q.pending().await, 3, "a leased job is not pending");
    let taken = q
        .take_waiting(a, 5, &|j| matches!(j, Job::Ingest { .. }))
        .await;
    assert_eq!(taken.iter().map(|j| j.id).collect::<Vec<_>>(), vec![three]);
    let rest: Vec<u64> = {
        let mut ids = Vec::new();
        while let Some(j) = q.next().await {
            ids.push(j.id);
        }
        ids
    };
    assert_eq!(rest, vec![other_tenant, gaps]);
    assert_eq!(q.unfinished().await.len(), 5, "all still leased, none lost");

    // They are leases like any other: abandon puts one back, done ends one.
    q.abandon(two);
    q.done(three).await;
    assert_eq!(q.pending().await, 1);
}

#[tokio::test]
async fn coalescing_is_off_until_the_runtime_or_the_worker_asks_for_it() {
    let (e, _) = env().counted(fact_chat());
    let t = e.tenant("acme-co").await;
    save_facts(&t, &e, 0..4).await;
    // Default: one job each, as before the spec.
    assert_eq!(Worker::new(e.rt.clone()).run_until_idle(ts()).await, 4);

    save_facts(&t, &e, 4..8).await;
    let rt = e.rt.clone().with_ingest_coalescing(MAX_COALESCED_SOURCES);
    assert_eq!(Worker::new(rt.clone()).run_until_idle(ts()).await, 1);

    // The worker's own limit wins over the runtime's.
    save_facts(&t, &e, 8..12).await;
    assert_eq!(
        Worker::new(rt)
            .with_max_coalesced(1)
            .run_until_idle(ts())
            .await,
        4
    );
    assert_eq!(t.claims().await.len(), 12);
}
