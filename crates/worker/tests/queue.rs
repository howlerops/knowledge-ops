#![allow(clippy::unwrap_used)]

use ko_kernel::*;
use ko_worker::{Job, JobQueue, MemoryQueue};

fn gaps() -> Job {
    Job::FindGaps {
        tenant: TenantId::new(),
    }
}

#[tokio::test]
async fn queue_fifo_retry_and_dead_letter() {
    let q = MemoryQueue::new();
    assert!(q.next().await.is_none());
    let a = q.enqueue(gaps()).await.unwrap();
    let b = q.enqueue(gaps()).await.unwrap();
    let c = q.enqueue(gaps()).await.unwrap();
    assert!(a < b && b < c);
    assert_eq!(q.pending().await, 3);

    // FIFO, and leasing removes from pending.
    let ja = q.next().await.unwrap();
    assert_eq!((ja.id, ja.attempts), (a, 0));
    assert_eq!(q.pending().await, 2);
    let jb = q.next().await.unwrap();
    assert_eq!(jb.id, b);

    // A leased job is not handed out again until it fails.
    q.done(b).await;
    let jc = q.next().await.unwrap();
    assert_eq!(jc.id, c);
    assert!(q.next().await.is_none());

    // Failure requeues at the back with attempts + 1.
    q.failed(a, "boom".into()).await;
    assert_eq!(q.pending().await, 1);
    q.failed(c, "bang".into()).await;
    assert_eq!(q.pending().await, 2);
    let again = q.next().await.unwrap();
    assert_eq!((again.id, again.attempts), (a, 1));
    assert_eq!(again.job, ja.job);
    let again_c = q.next().await.unwrap();
    assert_eq!((again_c.id, again_c.attempts), (c, 1));

    // Second failure requeues, third dead-letters with the last error.
    q.failed(a, "boom 2".into()).await;
    let again = q.next().await.unwrap();
    assert_eq!(again.attempts, 2);
    assert!(q.dead().await.is_empty());
    q.failed(a, "boom 3".into()).await;
    let dead = q.dead().await;
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].0.id, a);
    assert_eq!(dead[0].0.attempts, 3);
    assert_eq!(dead[0].1, "boom 3");

    // c is still leased; completing unknown or finished ids is harmless.
    assert_eq!(q.pending().await, 0);
    q.done(a).await;
    q.done(999).await;
    q.failed(999, "nothing".into()).await;
    assert_eq!(q.dead().await.len(), 1);

    // Clones share state.
    let shared = q.clone();
    shared.enqueue(gaps()).await.unwrap();
    assert_eq!(q.pending().await, 1);
}

/// Spec 0136: `has_unfinished` is the tenant's slice of `unfinished`: queued and leased count,
/// done and dead do not, and another tenant's jobs are not seen.
#[tokio::test]
async fn has_unfinished_answers_for_one_tenant() {
    let q = MemoryQueue::new();
    let (mine, other) = (TenantId::new(), TenantId::new());
    assert!(!q.has_unfinished(mine).await);
    q.enqueue(Job::FindGaps { tenant: other }).await.unwrap();
    assert!(
        !q.has_unfinished(mine).await,
        "only another tenant has jobs"
    );
    assert!(q.has_unfinished(other).await);

    let id = q.enqueue(Job::FindGaps { tenant: mine }).await.unwrap();
    assert!(q.has_unfinished(mine).await, "queued");
    q.next().await.unwrap(); // other's job
    let leased = q.next().await.unwrap();
    assert_eq!(leased.id, id);
    assert!(q.has_unfinished(mine).await, "leased");
    q.done(id).await;
    assert!(!q.has_unfinished(mine).await, "done");

    let id = q.enqueue(Job::FindGaps { tenant: mine }).await.unwrap();
    for _ in 0..3 {
        let j = q.next().await.unwrap();
        assert_eq!(j.id, id);
        q.failed(id, "boom".into()).await;
    }
    assert_eq!(q.dead().await.len(), 1);
    assert!(!q.has_unfinished(mine).await, "dead");
}
