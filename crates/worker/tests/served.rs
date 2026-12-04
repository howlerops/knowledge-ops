//! Spec 0075: a process only takes the jobs of tenants whose graph it holds, and says so when
//! it leaves one queued. Two runtimes share a registry and a queue (what two server processes
//! on one Postgres share) but each has its own store (what each holds in memory).
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use common::*;
use ko_kernel::{Region, TenantId};
use ko_store::MemoryStore;
use ko_worker::{Job, JobQueue, NewTenant, Runtime, Unserved, Worker};

/// A second process: the same registry, meter and queue, a store of its own.
fn other_process(env: &Env) -> Runtime {
    env.runtime_over(Arc::new(MemoryStore::new()), Setup::default())
}

async fn provision_on(rt: &Runtime, slug: &str) -> TenantId {
    let admin = admin_person("Bea");
    rt.provision(
        NewTenant {
            slug: slug.to_owned(),
            name: slug.to_owned(),
            region: Region::new("us-east"),
            domains: vec![format!("{slug}.example")],
            regulated: false,
            admin,
        },
        ts(),
    )
    .await
    .unwrap()
    .id
}

fn gaps(tenant: TenantId) -> Job {
    Job::FindGaps { tenant }
}

#[tokio::test]
async fn a_job_is_not_leased_by_a_process_that_cannot_serve_its_tenant() {
    let env = env();
    let a_runtime = env.rt.clone();
    let b_runtime = other_process(&env);
    let held_by_a = env.tenant("acme").await.id();
    let held_by_b = provision_on(&b_runtime, "birch").await;

    // Each process serves exactly the tenants whose graph it holds.
    assert_eq!(a_runtime.served_tenants().await, vec![held_by_a]);
    assert_eq!(b_runtime.served_tenants().await, vec![held_by_b]);

    let job_a = env.queue.enqueue(gaps(held_by_a)).await.unwrap();
    let job_b = env.queue.enqueue(gaps(held_by_b)).await.unwrap();

    // B runs its own job and leaves A's alone, however often it looks.
    let b = Worker::new(b_runtime);
    assert!(b.run_once(ts()).await);
    assert!(!b.run_once(ts()).await);
    assert!(!b.run_once(ts()).await);
    let left = env.queue.unfinished().await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, job_a);
    assert_eq!(left[0].attempts, 0, "no attempt was spent on A's job");
    assert!(env.queue.dead().await.is_empty());
    assert_ne!(left[0].id, job_b);

    // A takes it, and it completes there.
    assert_eq!(Worker::new(a_runtime).run_until_idle(ts()).await, 1);
    assert_eq!(env.queue.pending().await, 0);
    assert!(env.queue.unfinished().await.is_empty());
    assert!(env.queue.dead().await.is_empty());
}

#[tokio::test]
async fn a_job_nobody_can_serve_stays_queued_and_is_reported() {
    let env = env();
    let tenant = env.tenant("acme").await.id();
    // Only B runs; A, which holds the graph, is down.
    let b = Worker::new(other_process(&env));
    let reindex = Job::Reindex { tenant };
    env.queue.enqueue(gaps(tenant)).await.unwrap();
    env.queue.enqueue(gaps(tenant)).await.unwrap();
    env.queue.enqueue(reindex.clone()).await.unwrap();

    // Many ticks later (three attempts would have dead-lettered each job) nothing was lost.
    for _ in 0..5 {
        let drain = b.drain(ts()).await;
        assert_eq!(drain.ran, 0);
        assert_eq!(
            drain.left,
            vec![
                Unserved {
                    tenant,
                    kind: "find_gaps",
                    count: 2
                },
                Unserved {
                    tenant,
                    kind: "reindex",
                    count: 1
                },
            ],
            "reported with the tenant and the kind of job, once per kind"
        );
    }
    assert_eq!(env.queue.pending().await, 3);
    assert!(env.queue.dead().await.is_empty());
    assert!(env.queue.unfinished().await.iter().all(|j| j.attempts == 0));

    // When a process that holds the graph appears, the work is still there to run.
    let drain = Worker::new(env.rt.clone()).drain(ts()).await;
    assert_eq!(drain.ran, 3);
    assert!(drain.left.is_empty());
    assert!(env.queue.unfinished().await.is_empty());
}

#[tokio::test]
async fn a_suspended_tenants_job_still_runs_here_and_fails_on_the_active_gate() {
    let env = env();
    let tenant = env.tenant("acme").await.id();
    env.rt
        .registry()
        .set_status(tenant, ko_control::TenantStatus::Suspended)
        .await
        .unwrap();
    // The graph is here, so this process serves it; the job then fails as it always did.
    assert_eq!(env.rt.served_tenants().await, vec![tenant]);
    env.queue.enqueue(gaps(tenant)).await.unwrap();
    assert!(Worker::new(env.rt.clone()).run_once(ts()).await);
    assert_eq!(
        env.queue.pending().await,
        1,
        "requeued with an attempt spent"
    );
}

#[tokio::test]
async fn a_tenant_nobody_registered_is_not_served() {
    let env = env();
    let _ = env.tenant("acme").await;
    let stranger = TenantId::new();
    env.queue.enqueue(gaps(stranger)).await.unwrap();
    let drain = Worker::new(env.rt.clone()).drain(ts()).await;
    assert_eq!(drain.ran, 0);
    assert_eq!(drain.left.len(), 1);
    assert_eq!(env.queue.pending().await, 1);
}
