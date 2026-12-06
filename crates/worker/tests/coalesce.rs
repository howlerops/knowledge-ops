#![allow(clippy::unwrap_used)]
//! Spec 0110: what one saved fact costs, and what coalescing changes. Counted, never timed.
mod common;

use common::*;
use ko_kernel::*;
use ko_worker::{Job, JobQueue, Worker};

async fn queue_facts(t: &T, e: &Env, from: usize, n: usize) -> Vec<SourceId> {
    let mut ids = Vec::new();
    for k in from..from + n {
        let id = t
            .source(&format!("Fact {k}: Acme attr_{k} is value_{k}."), None)
            .await;
        e.queue
            .enqueue(Job::Ingest {
                tenant: t.id(),
                sources: vec![id],
                cause: Cause::Human,
            })
            .await
            .unwrap();
        ids.push(id);
    }
    ids
}

fn delta(
    now: &std::collections::BTreeMap<String, usize>,
    before: &std::collections::BTreeMap<String, usize>,
) -> std::collections::BTreeMap<String, usize> {
    now.iter()
        .map(|(k, v)| (k.clone(), v - before.get(k).copied().unwrap_or(0)))
        .collect()
}

#[tokio::test]
async fn measure_one_saved_fact_and_forty() {
    let (e, counting) = env().counted(fact_chat());
    let t = e.tenant("acme-co").await;
    queue_facts(&t, &e, 0, 1).await;
    counting.reset();
    let c0 = calls_by_purpose(&e.chat);
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    println!("FIRST FACT commits {:?}", counting.commits_by_step());
    println!(
        "FIRST FACT calls {:?}",
        delta(&calls_by_purpose(&e.chat), &c0)
    );

    queue_facts(&t, &e, 1, 1).await;
    counting.reset();
    let c0 = calls_by_purpose(&e.chat);
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    println!("SECOND FACT commits {:?}", counting.commits_by_step());
    println!(
        "SECOND FACT calls {:?}",
        delta(&calls_by_purpose(&e.chat), &c0)
    );

    queue_facts(&t, &e, 2, 40).await;
    counting.reset();
    let c0 = calls_by_purpose(&e.chat);
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    println!(
        "40 FACTS commits {} {:?}",
        counting.commit_count(),
        counting.commits_by_step()
    );
    println!(
        "40 FACTS calls {:?}",
        delta(&calls_by_purpose(&e.chat), &c0)
    );
    println!("claims {}", t.claims().await.len());
}
