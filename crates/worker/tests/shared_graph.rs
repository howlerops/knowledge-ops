#![allow(clippy::unwrap_used)]
//! Spec 0110: every job's model calls are in the background lane, and the runtime keeps one
//! scope cache for all the graph handles it builds. Counted, never timed.
mod common;

use common::*;
use ko_kernel::*;
use ko_models::Lane;
use ko_worker::{Job, JobQueue, Worker};

#[tokio::test]
async fn a_model_call_deep_inside_a_job_is_in_the_background_lane() {
    let (chat, lanes) = fact_chat_observed();
    let (e, _) = env().counted(chat);
    let t = e.tenant("acme-co").await;
    let source = t.source("Fact 1: Acme attr_1 is value_1.", None).await;
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![source],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    assert_eq!(Worker::new(e.rt.clone()).run_until_idle(ts()).await, 1);

    let seen = lanes.lock().unwrap().clone();
    let purposes: std::collections::BTreeSet<&str> = seen.iter().map(|(p, _)| p.as_str()).collect();
    // Extraction in the pipeline, and the pack summaries (several at once) far below it.
    assert!(purposes.contains("Extraction"), "{purposes:?}");
    assert!(purposes.contains("Summary"), "{purposes:?}");
    assert!(
        seen.iter().all(|(_, lane)| *lane == Lane::Background),
        "{seen:?}"
    );
    // Outside a job nothing is marked.
    assert_eq!(ko_models::current_lane(), Lane::Interactive);
}

#[tokio::test]
async fn fifty_jobs_of_one_tenant_at_an_unchanged_commit_load_the_scope_table_once() {
    let (e, counting) = env().counted(fact_chat());
    let t = e.tenant("acme-co").await;
    let worker = Worker::new(e.rt.clone());
    // The first gap search writes its questions; after it the head stays where it is.
    e.queue
        .enqueue(Job::FindGaps { tenant: t.id() })
        .await
        .unwrap();
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    // Jobs that read the graph (a view and a transaction each) and write nothing.
    for i in 0..50 {
        let job = if i % 2 == 0 {
            Job::Detect {
                tenant: t.id(),
                claims: Vec::new(),
            }
        } else {
            Job::FindGaps { tenant: t.id() }
        };
        e.queue.enqueue(job).await.unwrap();
    }
    let head = t
        .store()
        .resolve(&t.sys(), &ko_store::Ref::main())
        .await
        .unwrap();
    counting.reset();
    assert_eq!(worker.run_until_idle(ts()).await, 50);
    assert_eq!(counting.commit_count(), 0, "nothing was written");
    assert_eq!(
        t.store()
            .resolve(&t.sys(), &ko_store::Ref::main())
            .await
            .unwrap(),
        head
    );
    // Before: one load per view and per transaction, so at least 50.
    assert!(
        counting.scope_loads(t.id()) <= 1,
        "{} loads",
        counting.scope_loads(t.id())
    );
    assert!(e.queue.dead().await.is_empty());
}
