#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_control::Metric;
use ko_kernel::*;
use ko_models::Purpose;
use ko_worker::{Job, JobQueue, Worker};

#[tokio::test]
async fn complete_interview_enqueues_ingest_and_meters() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let ctx = t.admin_ctx();

    let iv =
        t.rt.sessions
            .self_start(&ctx, "Payment terms", InterviewMode::Text, "en", ts())
            .await
            .unwrap();
    let id = iv.value.id;
    t.rt.sessions.start(&ctx, id, false, ts()).await.unwrap();
    for (n, text) in ["Acme pays net 30", "Acme is in Berlin"].iter().enumerate() {
        let at = ts() + chrono::Duration::seconds(n as i64 + 1);
        t.rt.sessions
            .reply(&ctx, id, text, "en", false, at)
            .await
            .unwrap();
    }
    assert_eq!(e.queue.pending().await, 0);

    let done = t.rt.complete_interview(&ctx, id, ts()).await.unwrap();
    assert_eq!(done.sources.len(), 2);

    let job = e.queue.next().await.unwrap();
    assert_eq!(
        job.job,
        Job::Ingest {
            tenant: t.id(),
            sources: done.sources.clone(),
            cause: Cause::Interview(id),
        }
    );
    assert!(e.queue.next().await.is_none());
    assert_eq!(e.totals(t.id()).await[&Metric::InterviewTurns], 2);
    // Interview turns cost tokens too, metered through the wrapped chat.
    assert!(e.totals(t.id()).await[&Metric::InputTokens] > 0);

    // An interview with no replies queues nothing and meters nothing.
    let quiet =
        t.rt.sessions
            .self_start(&ctx, "Nothing said", InterviewMode::Text, "en", ts())
            .await
            .unwrap()
            .value
            .id;
    t.rt.sessions.start(&ctx, quiet, false, ts()).await.unwrap();
    let done = t.rt.complete_interview(&ctx, quiet, ts()).await.unwrap();
    assert!(done.sources.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    assert_eq!(e.totals(t.id()).await[&Metric::InterviewTurns], 2);

    // Errors from the session pass through and queue nothing.
    assert!(t.rt.complete_interview(&ctx, id, ts()).await.is_err());
    assert_eq!(e.queue.pending().await, 0);
}

#[tokio::test]
async fn worker_ingest_job_builds_knowledge() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let ctx = t.admin_ctx();
    let worker = Worker::new(e.rt.clone());

    let iv =
        t.rt.sessions
            .self_start(&ctx, "Payment terms", InterviewMode::Text, "en", ts())
            .await
            .unwrap()
            .value
            .id;
    t.rt.sessions.start(&ctx, iv, false, ts()).await.unwrap();
    for (n, text) in ["Acme pays net 30", "Acme invoices monthly"]
        .iter()
        .enumerate()
    {
        let at = ts() + chrono::Duration::seconds(n as i64 + 1);
        t.rt.sessions
            .reply(&ctx, iv, text, "en", false, at)
            .await
            .unwrap();
    }
    t.rt.complete_interview(&ctx, iv, ts()).await.unwrap();
    e.script_ok(extraction(vec![
        acme_claim("payment_terms", "net30", "Acme pays net 30.", 1),
        acme_claim("invoicing", "monthly", "Acme invoices monthly.", 2),
    ]));

    assert!(t.claims().await.is_empty());
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    assert_eq!(e.queue.pending().await, 0);
    assert!(e.queue.dead().await.is_empty());

    let claims = t.claims().await;
    assert_eq!(claims.len(), 2);
    assert!(claims.iter().all(|c| c.value.belief.value().abs() > 1e-9));
    assert!(!t.all::<Pack>().await.is_empty());
    assert_eq!(e.totals(t.id()).await[&Metric::SourcesIngested], 2);

    // Nothing left to do.
    assert!(!worker.run_once(ts()).await);
    assert_eq!(worker.run_until_idle(ts()).await, 0);

    // Re-running the same ingest is harmless (idempotent handler).
    let sources: Vec<SourceId> = t
        .all::<Source>()
        .await
        .into_iter()
        .map(|s| s.value.id)
        .collect();
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
        1,
    )]));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: sources[..1].to_vec(),
            cause: Cause::Human,
        })
        .await
        .unwrap();
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    assert_eq!(t.claims().await.len(), 2);
}

#[tokio::test]
async fn find_gaps_job_runs() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone());
    e.queue
        .enqueue(Job::FindGaps { tenant: t.id() })
        .await
        .unwrap();
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    assert!(e.queue.dead().await.is_empty());
}

#[tokio::test]
async fn failed_job_retries_then_dead_letters() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone());
    let src = t.source("Acme pays net 30", Some(t.admin)).await;
    let job = Job::Ingest {
        tenant: t.id(),
        sources: vec![src],
        cause: Cause::Human,
    };

    // The model fails on every attempt: three runs, then the dead list.
    let id = e.queue.enqueue(job.clone()).await.unwrap();
    e.script_err("model down");
    e.script_err("model down");
    e.script_err("model down");
    assert_eq!(worker.run_until_idle(ts()).await, 3);
    assert_eq!(e.queue.pending().await, 0);
    let dead = e.queue.dead().await;
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].0.id, id);
    assert_eq!(dead[0].0.attempts, 3);
    assert!(dead[0].1.contains("model down"), "{}", dead[0].1);
    assert!(t.claims().await.is_empty());
    assert!(
        !e.totals(t.id())
            .await
            .contains_key(&Metric::SourcesIngested)
    );
    let extraction_calls = e
        .chat
        .requests()
        .iter()
        .filter(|r| r.purpose == Purpose::Extraction)
        .count();
    assert_eq!(extraction_calls, 3);

    // One transient failure: the retry succeeds and nothing is dead-lettered.
    e.queue.enqueue(job).await.unwrap();
    e.script_err("blip");
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        "net30",
        "Acme pays net 30.",
        1,
    )]));
    assert_eq!(worker.run_until_idle(ts()).await, 2);
    assert_eq!(e.queue.dead().await.len(), 1);
    assert_eq!(t.claims().await.len(), 1);
    assert_eq!(e.totals(t.id()).await[&Metric::SourcesIngested], 1);

    // A job for a suspended tenant fails instead of running.
    e.rt.registry()
        .set_status(t.id(), ko_control::TenantStatus::Suspended)
        .await
        .unwrap();
    e.queue
        .enqueue(Job::FindGaps { tenant: t.id() })
        .await
        .unwrap();
    assert_eq!(worker.run_until_idle(ts()).await, 3);
    let dead = e.queue.dead().await;
    assert_eq!(dead.len(), 2);
    assert!(dead[1].1.contains("not active"), "{}", dead[1].1);
}
