#![allow(clippy::unwrap_used)]
//! Spec 0168: the words the Postgres queue promotes and holds back on (`ko-control-pg` cannot
//! name `ko_worker::Job`) are the ones the jobs really carry, and a due pack refresh is leased
//! first through the queues the servers use. The database part needs `KO_TEST_DATABASE_URL`
//! (skipped, saying so, without it) and works in a schema of its own that it drops.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ko_control_pg::{ERASURE_PAYLOAD_KEYS, PROMOTED_KINDS, PgQueue};
use ko_kernel::{CommitId, TenantId};
use ko_worker::{Job, JobQueue};

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap() + Duration::seconds(secs)
}

fn refresh(tenant: TenantId, generation: u32) -> Job {
    Job::PackRefresh {
        tenant,
        after: CommitId::new("ab"),
        due: at(0),
        generation,
    }
}

#[test]
fn the_queues_words_are_the_jobs_words() {
    let t = TenantId::new();
    assert_eq!(PROMOTED_KINDS, [refresh(t, 0).kind(), refresh(t, 1).kind()]);
    for job in [refresh(t, 0), refresh(t, 3)] {
        assert!(job.is_pack_refresh());
        assert!(PROMOTED_KINDS.contains(&job.kind()));
    }
    let erasure = [
        Job::Settle {
            tenant: t,
            commit: CommitId::new("ab"),
        },
        Job::PurgeErased { tenant: t },
    ];
    for job in &erasure {
        assert!(job.is_erasure());
        let value = serde_json::to_value(job).unwrap();
        let key = value.as_object().unwrap().keys().next().unwrap().clone();
        assert!(ERASURE_PAYLOAD_KEYS.contains(&key.as_str()), "{key}");
    }
    assert_eq!(ERASURE_PAYLOAD_KEYS.len(), erasure.len());
    // No other job is an erasure job or a refresh.
    assert!(!Job::FindGaps { tenant: t }.is_erasure());
    assert!(!Job::FindGaps { tenant: t }.is_pack_refresh());
}

async fn schema_pool(base: &str, schema: &str) -> sqlx::PgPool {
    let admin = sqlx::PgPool::connect(base).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let mut url = url::Url::parse(base).unwrap();
    url.query_pairs_mut()
        .append_pair("options", &format!("-c search_path={schema}"));
    let pool = ko_control_pg::connect(url.as_str()).await.unwrap();
    ko_control_pg::migrate(&pool).await.unwrap();
    pool
}

async fn lease(q: &dyn JobQueue, tenants: &[TenantId], secs: i64) -> Option<Job> {
    let leased = q.next_for_at(tenants, at(secs)).await?;
    q.done(leased.id).await;
    Some(leased.job)
}

async fn due_refresh_goes_first(queue: Arc<dyn JobQueue>) {
    let (a, b) = (TenantId::new(), TenantId::new());
    let repair = Job::Repair { tenant: a };
    let gaps = Job::FindGaps { tenant: a };
    let reindex = Job::Reindex { tenant: b };
    let settle = Job::Settle {
        tenant: a,
        commit: CommitId::new("ab"),
    };
    let held = Job::PackRefresh {
        tenant: a,
        after: CommitId::new("ab"),
        due: at(30),
        generation: 0,
    };
    for job in [&repair, &gaps, &reindex] {
        queue.enqueue(job.clone()).await.unwrap();
    }
    queue.enqueue_once(held.clone()).await.unwrap();
    queue.enqueue(settle.clone()).await.unwrap();
    // Before its time: queue order.
    assert_eq!(lease(&*queue, &[a, b], 29).await, Some(repair));
    // At its time it goes before the older job of its tenant, not before the next tenant's;
    // the settle was queued after it and waits behind the jobs queued before the settle.
    assert_eq!(lease(&*queue, &[a, b], 30).await, Some(held));
    assert_eq!(lease(&*queue, &[a, b], 30).await, Some(gaps));
    assert_eq!(lease(&*queue, &[a, b], 30).await, Some(reindex));
    assert_eq!(lease(&*queue, &[a, b], 30).await, Some(settle));
    assert_eq!(lease(&*queue, &[a, b], 30).await, None);
}

#[tokio::test]
async fn a_due_refresh_goes_first_through_the_queues_the_servers_use() {
    let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
        eprintln!(
            "SKIPPED a_due_refresh_goes_first_through_the_queues_the_servers_use: \
             KO_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let schema = format!("ko_w168_{}", uuid::Uuid::new_v4().simple());
    let pool = schema_pool(&base, &schema).await;
    let inner = Arc::new(PgQueue::new(pool.clone()));
    due_refresh_goes_first(Arc::new(ko_api::PgJobQueue::new(inner.clone()))).await;
    due_refresh_goes_first(Arc::new(ko_api::SharedJobQueue::new(inner))).await;
    pool.close().await;
    let admin = sqlx::PgPool::connect(&base).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
}
