#![allow(clippy::unwrap_used)]

mod common;
use common::TestDb;

use std::collections::BTreeSet;
use std::time::Duration;

use ko_control_pg::{JsonJobQueue, MAX_ATTEMPTS, PgQueue};
use ko_kernel::TenantId;
use serde_json::{Value, json};

fn job(n: u32) -> Value {
    json!({ "Tick": { "n": n } })
}

#[tokio::test]
async fn fifo_lease_done() {
    let Some(db) = TestDb::migrated("fifo_lease_done").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let t = TenantId::new();
    let mut ids = Vec::new();
    for n in 0..5 {
        ids.push(q.enqueue(t, job(n)).await.unwrap());
    }
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(q.pending().await.unwrap(), 5);

    for (n, id) in ids.iter().enumerate() {
        let leased = q.next().await.unwrap().unwrap();
        assert_eq!(leased.id, *id);
        assert_eq!(leased.job, job(n as u32));
        assert_eq!(leased.tenant, t);
        assert_eq!(leased.attempts, 0);
    }
    // All leased: none waiting, none to lease.
    assert_eq!(q.pending().await.unwrap(), 0);
    assert!(q.next().await.unwrap().is_none());
    for id in ids {
        q.done(id).await.unwrap();
    }
    assert!(q.next().await.unwrap().is_none());
    assert!(q.dead().await.unwrap().is_empty());
    // done twice, or for a job that never existed, is harmless.
    q.done(999_999).await.unwrap();
    db.cleanup().await;
}

#[tokio::test]
async fn failed_requeues_at_back_then_dead_letters_after_three() {
    let Some(db) = TestDb::migrated("failed_requeues_at_back_then_dead_letters_after_three").await
    else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let t = TenantId::new();
    let a = q.enqueue(t, job(1)).await.unwrap();
    let b = q.enqueue(t, job(2)).await.unwrap();

    let first = q.next().await.unwrap().unwrap();
    assert_eq!(first.id, a);
    q.failed(a, "boom 1".into()).await.unwrap();
    assert_eq!(q.pending().await.unwrap(), 2);
    // `a` went to the back: `b` is next, then `a` again with one failure counted.
    assert_eq!(q.next().await.unwrap().unwrap().id, b);
    let again = q.next().await.unwrap().unwrap();
    assert_eq!((again.id, again.attempts), (a, 1));
    q.failed(a, "boom 2".into()).await.unwrap();
    let third = q.next().await.unwrap().unwrap();
    assert_eq!((third.id, third.attempts), (a, 2));
    assert!(q.dead().await.unwrap().is_empty());
    q.failed(a, "boom 3".into()).await.unwrap();

    // Third failure: dead-lettered with the last error, never offered again.
    let dead = q.dead().await.unwrap();
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].0.id, a);
    assert_eq!(dead[0].0.attempts, MAX_ATTEMPTS);
    assert_eq!(dead[0].0.job, job(1));
    assert_eq!(dead[0].1, "boom 3");
    assert!(q.next().await.unwrap().is_none());
    // `failed` for a job that is not leased changes nothing.
    q.failed(a, "late".into()).await.unwrap();
    q.failed(b, "b is leased, this counts".into())
        .await
        .unwrap();
    assert_eq!(q.dead().await.unwrap().len(), 1);
    db.cleanup().await;
}

#[tokio::test]
async fn an_expired_lease_is_redelivered() {
    let Some(db) = TestDb::migrated("an_expired_lease_is_redelivered").await else {
        return;
    };
    let t = TenantId::new();
    // A live lease hides the job from other workers.
    let q = PgQueue::with_lease(db.pool.clone(), Duration::from_secs(3600));
    let id = q.enqueue(t, job(1)).await.unwrap();
    assert_eq!(q.next().await.unwrap().unwrap().id, id);
    assert!(q.next().await.unwrap().is_none());
    assert_eq!(q.pending().await.unwrap(), 0);

    // A zero lease has already expired by the next call: the "crashed worker" case.
    let q0 = PgQueue::with_lease(db.pool.clone(), Duration::ZERO);
    let crashed = q0.next().await.unwrap();
    assert!(crashed.is_none(), "the hour-long lease is still live");
    q.done(id).await.unwrap();

    let id = q0.enqueue(t, job(2)).await.unwrap();
    let first = q0.next().await.unwrap().unwrap();
    assert_eq!((first.id, first.attempts), (id, 0));
    assert_eq!(q0.pending().await.unwrap(), 1); // expired: waiting again
    let second = q0.next().await.unwrap().unwrap();
    assert_eq!((second.id, second.attempts), (id, 1));
    q0.done(id).await.unwrap();
    assert!(q0.next().await.unwrap().is_none());
    db.cleanup().await;
}

#[tokio::test]
async fn a_job_that_keeps_expiring_is_dead_lettered() {
    let Some(db) = TestDb::migrated("a_job_that_keeps_expiring_is_dead_lettered").await else {
        return;
    };
    let q = PgQueue::with_lease(db.pool.clone(), Duration::ZERO);
    let t = TenantId::new();
    let id = q.enqueue(t, job(1)).await.unwrap();
    let healthy = q.enqueue(t, job(2)).await.unwrap();
    for expected in 0..MAX_ATTEMPTS {
        let leased = q.next().await.unwrap().unwrap();
        assert_eq!((leased.id, leased.attempts), (id, expected));
        // Another job queued behind it is leased on the following call, then expires too;
        // finish it so only the poison job remains.
        if expected == 0 {
            q.done(healthy).await.unwrap();
        }
    }
    assert!(q.next().await.unwrap().is_none());
    let dead = q.dead().await.unwrap();
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].0.id, id);
    assert_eq!(dead[0].1, "lease expired");
    db.cleanup().await;
}

#[tokio::test]
async fn concurrent_workers_never_get_the_same_job() {
    let Some(db) = TestDb::migrated("concurrent_workers_never_get_the_same_job").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let t = TenantId::new();
    let mut expected = BTreeSet::new();
    for n in 0..60 {
        expected.insert(q.enqueue(t, job(n)).await.unwrap());
    }
    let mut workers = Vec::new();
    for _ in 0..8 {
        let q = q.clone();
        workers.push(tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(j) = q.next().await.unwrap() {
                got.push(j.id);
            }
            got
        }));
    }
    let mut all = Vec::new();
    for w in workers {
        all.extend(w.await.unwrap());
    }
    let unique: BTreeSet<u64> = all.iter().copied().collect();
    assert_eq!(all.len(), unique.len(), "a job was leased twice");
    assert_eq!(unique, expected, "every job was leased exactly once");
    db.cleanup().await;
}

#[tokio::test]
async fn two_workers_racing_for_one_job() {
    let Some(db) = TestDb::migrated("two_workers_racing_for_one_job").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let t = TenantId::new();
    for round in 0..20 {
        let id = q.enqueue(t, job(round)).await.unwrap();
        let (a, b) = tokio::join!(q.next(), q.next());
        let got: Vec<u64> = [a.unwrap(), b.unwrap()]
            .into_iter()
            .flatten()
            .map(|j| j.id)
            .collect();
        assert_eq!(got, vec![id], "round {round}");
        q.done(id).await.unwrap();
    }
    db.cleanup().await;
}

#[tokio::test]
async fn jobs_survive_a_reconnect() {
    let Some(db) = TestDb::migrated("jobs_survive_a_reconnect").await else {
        return;
    };
    let t = TenantId::new();
    let q = PgQueue::new(db.pool.clone());
    // One job fails three times and is dead-lettered.
    let dead = q.enqueue(t, job(8)).await.unwrap();
    for _ in 0..MAX_ATTEMPTS {
        assert_eq!(q.next().await.unwrap().unwrap().id, dead);
        q.failed(dead, "e".into()).await.unwrap();
    }
    // Another has failed once and is waiting.
    let queued = q.enqueue(t, job(7)).await.unwrap();
    assert_eq!(q.next().await.unwrap().unwrap().id, queued);
    q.failed(queued, "e".into()).await.unwrap();
    drop(q);

    let fresh = PgQueue::new(db.reconnect().await);
    assert_eq!(fresh.dead().await.unwrap().len(), 1);
    let still = fresh.next().await.unwrap().unwrap();
    assert_eq!(still.id, queued);
    assert_eq!(still.job, job(7));
    assert_eq!(still.attempts, 1);
    db.cleanup().await;
}

#[tokio::test]
async fn one_tenant_never_sees_anothers_jobs() {
    let Some(db) = TestDb::migrated("one_tenant_never_sees_anothers_jobs").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let (a, b) = (TenantId::new(), TenantId::new());
    q.enqueue(a, job(1)).await.unwrap();
    q.enqueue(a, job(2)).await.unwrap();
    let b_job = q.enqueue(b, job(3)).await.unwrap();
    assert_eq!(q.pending_for(a).await.unwrap(), 2);
    assert_eq!(q.pending_for(b).await.unwrap(), 1);
    assert_eq!(q.pending_for(TenantId::new()).await.unwrap(), 0);

    // Dead-letter b's job; a sees nothing dead, b sees exactly its own.
    for _ in 0..MAX_ATTEMPTS {
        let mut leased = Vec::new();
        while let Some(j) = q.next().await.unwrap() {
            leased.push(j);
        }
        for j in leased {
            // Fail only b's job; return a's to the queue untouched by finishing it.
            if j.tenant == b {
                q.failed(j.id, "b failed".into()).await.unwrap();
            } else {
                q.done(j.id).await.unwrap();
                q.enqueue(a, j.job).await.unwrap();
            }
        }
    }
    assert!(q.dead_for(a).await.unwrap().is_empty());
    let b_dead = q.dead_for(b).await.unwrap();
    assert_eq!(b_dead.len(), 1);
    assert_eq!(b_dead[0].0.id, b_job);
    assert_eq!(b_dead[0].0.tenant, b);
    assert!(q.dead_for(TenantId::new()).await.unwrap().is_empty());
    assert_eq!(q.pending_for(b).await.unwrap(), 0);
    db.cleanup().await;
}

/// Spec 0136: `has_unfinished` is true for a tenant with a queued or a leased job, false with
/// only dead ones (or none), and false when only another tenant has jobs.
#[tokio::test]
async fn has_unfinished_is_per_tenant() {
    let Some(db) = TestDb::migrated("has_unfinished_is_per_tenant").await else {
        return;
    };
    let q = PgQueue::new(db.pool.clone());
    let (mine, other) = (TenantId::new(), TenantId::new());
    assert!(!q.has_unfinished(mine).await.unwrap());

    q.enqueue(other, job(0)).await.unwrap();
    assert!(
        !q.has_unfinished(mine).await.unwrap(),
        "only another tenant"
    );
    assert!(q.has_unfinished(other).await.unwrap());

    let id = q.enqueue(mine, job(1)).await.unwrap();
    assert!(q.has_unfinished(mine).await.unwrap(), "queued");
    // Lease both (other's first, FIFO): mine is leased now.
    q.next().await.unwrap().unwrap();
    assert_eq!(q.next().await.unwrap().unwrap().id, id);
    assert!(q.has_unfinished(mine).await.unwrap(), "leased");

    // Fail it to the limit: dead-lettered, so no longer unfinished.
    for _ in 0..MAX_ATTEMPTS {
        q.failed(id, "boom".into()).await.unwrap();
        if q.has_unfinished(mine).await.unwrap() {
            assert_eq!(q.next_for(&[mine]).await.unwrap().unwrap().id, id);
        }
    }
    assert_eq!(q.dead_for(mine).await.unwrap().len(), 1);
    assert!(!q.has_unfinished(mine).await.unwrap(), "dead");

    // Done jobs are deleted.
    let id = q.enqueue(mine, job(2)).await.unwrap();
    assert!(q.has_unfinished(mine).await.unwrap());
    q.done(id).await.unwrap();
    assert!(!q.has_unfinished(mine).await.unwrap(), "done");
    db.cleanup().await;
}

/// Spec 0136: the plan for the per-tenant question reads the `(tenant_id, state)` index and
/// never scans the table, whatever other tenants have queued.
#[tokio::test]
async fn has_unfinished_plan_uses_the_tenant_index() {
    let Some(db) = TestDb::migrated("has_unfinished_plan_uses_the_tenant_index").await else {
        return;
    };
    // 20,000 queued jobs of other tenants (500 tenants), one job of ours.
    sqlx::query(
        "INSERT INTO jobs (tenant_id, payload)
         SELECT ('00000000-0000-4000-8000-' || lpad((n % 500)::text, 12, '0'))::uuid, '{}'::jsonb
         FROM generate_series(1, 20000) n",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let mine = TenantId::new();
    PgQueue::new(db.pool.clone())
        .enqueue(mine, job(0))
        .await
        .unwrap();
    sqlx::query("ANALYZE jobs").execute(&db.pool).await.unwrap();

    let literal = format!(
        "EXPLAIN SELECT EXISTS (SELECT 1 FROM jobs WHERE tenant_id = '{}' AND state IN ('queued', 'leased'))",
        mine.as_uuid()
    );
    let rows: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(literal))
        .fetch_all(&db.pool)
        .await
        .unwrap();
    let plan: String = rows.into_iter().map(|r| r.0 + "\n").collect();
    eprintln!("{plan}");
    assert!(plan.contains("Index"), "{plan}");
    assert!(!plan.contains("Seq Scan"), "{plan}");
    db.cleanup().await;
}
