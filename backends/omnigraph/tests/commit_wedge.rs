//! Spec 0113: a commit future dropped (or failed) between the data commit and the index commit
//! must not leave the tenant unreadable or unwritable.
//!
//! Spec 0117: a commit on `main` is one engine commit now (its index row is written by the next
//! commit on `main`), so the tests on `main` below drop the commit after that one commit instead;
//! they hold the head without an index row, which is now the normal state. The two-commit path,
//! and the repair of spec 0113, are what commits on a branch still use: the `*_on_a_branch`
//! tests at the end are the ones that exercise the original window.
//!
//! Before the fix, `main` stayed on a commit with no index row, `Graph::rec` of that head
//! failed with `CommitNotFound`, and every later commit (which reads the head's record) and
//! every read of the head's record failed until the process restarted (spike 0112, limit 3).
//! The tests run on the simulated bucket; the hook makes the drop point deterministic.
#![recursion_limit = "512"]
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitMeta, LabelSet, Node, NodeId, Region, TenantCtx, TenantId,
    TypeName,
};
use ko_store::{ChangeSet, Commit, Ref, Store, StoreError};
use ko_store_omnigraph::{CommitHook, OmnigraphConfig, OmnigraphStore};
use omnigraph_storage::simulated_bucket::{BucketNames, Provider, SimulatedBucket};
use tokio::sync::Notify;

struct Bucket {
    _sim: Arc<SimulatedBucket>,
    root: String,
    _names: BucketNames,
}

fn bucket(test: &str) -> Bucket {
    let sim = SimulatedBucket::new(Provider::S3);
    let name = format!("ko-wedge-{test}");
    let names = sim.answer_to(&[&name]).unwrap();
    Bucket {
        _sim: sim,
        root: format!("s3://{name}/kb"),
        _names: names,
    }
}

async fn open(b: &Bucket) -> OmnigraphStore {
    OmnigraphStore::open(OmnigraphConfig::new(b.root.clone()))
        .await
        .unwrap()
}

fn ctx_of(t: TenantId) -> TenantCtx {
    TenantCtx::new(t, Region::new("us-east"), Actor::System)
}

fn meta(s: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{s}"),
        derived_from: vec![],
        at: Utc.timestamp_opt(1_700_000_000 + s, 0).unwrap(),
    }
}

fn one_node() -> ChangeSet {
    let mut c = ChangeSet::new();
    c.put_node(Node {
        id: NodeId::new(),
        ty: TypeName::new("Doc"),
        props: Default::default(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    });
    c
}

tokio::task_local! {
    /// Set around a commit that must stop at the hook: the hook wakes the test and then waits
    /// forever, so the test drops the commit future with its first engine commit in place.
    static STOP_AT_HOOK: Arc<Notify>;
}

/// A hook that stops (forever) the commits that run inside `STOP_AT_HOOK` and lets others pass.
fn stopping_hook() -> CommitHook {
    Arc::new(|_point| {
        Box::pin(async {
            if let Ok(n) = STOP_AT_HOOK.try_with(Arc::clone) {
                n.notify_one();
                std::future::pending::<()>().await;
            }
            Ok(())
        })
    })
}

/// Runs one commit to the hook and drops it there.
async fn commit_dropped_at_hook(store: &OmnigraphStore, ctx: &TenantCtx) {
    let n = Arc::new(Notify::new());
    let main = BranchName::main();
    let fut = STOP_AT_HOOK.scope(
        Arc::clone(&n),
        store.commit(ctx, &main, None, one_node(), meta(1)),
    );
    tokio::select! {
        r = fut => panic!("the commit must have stopped at the hook: {r:?}"),
        () = n.notified() => {}
    }
    // `fut` is dropped here, between the two engine commits.
}

async fn assert_usable(store: &OmnigraphStore, ctx: &TenantCtx) -> Commit {
    let head = store.resolve(ctx, &Ref::main()).await.unwrap();
    store.get_commit(ctx, &head).await.unwrap();
    let log = store.log(ctx, &Ref::main(), 10_000).await.unwrap();
    assert_eq!(log[0].id, head);
    let next = store
        .commit(ctx, &BranchName::main(), None, one_node(), meta(99))
        .await
        .unwrap();
    assert_eq!(next.parents, vec![head]);
    assert_eq!(store.resolve(ctx, &Ref::main()).await.unwrap(), next.id);
    next
}

/// The reproduction: drop the commit between its two engine commits, in a running process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_between_the_two_engine_commits_does_not_wedge_writes() {
    let b = bucket("write");
    let store = open(&b).await;
    let ctx = ctx_of(TenantId::new());
    let root = store.create_graph(&ctx, meta(0)).await.unwrap();
    store.set_commit_hook(Some(stopping_hook()));
    commit_dropped_at_hook(&store, &ctx).await;
    store.set_commit_hook(None);

    // The dropped commit happened in full: the head moved and its record is readable.
    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
    assert_ne!(head, root.id);
    let next = assert_usable(&store, &ctx).await;
    let log = store.log(&ctx, &Ref::main(), 10).await.unwrap();
    assert_eq!(log.len(), 3, "root, the dropped commit, the next one");
    assert_eq!(log[0].id, next.id);
    assert_eq!(log[1].id, head);
}

/// Reads alone (no writer yet) work after the drop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_between_the_two_engine_commits_does_not_wedge_reads() {
    let b = bucket("read");
    let store = open(&b).await;
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    store.set_commit_hook(Some(stopping_hook()));
    commit_dropped_at_hook(&store, &ctx).await;
    store.set_commit_hook(None);

    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
    assert_eq!(store.get_commit(&ctx, &head).await.unwrap().id, head);
    assert_eq!(store.log(&ctx, &Ref::main(), 10).await.unwrap().len(), 2);
}

/// A commit whose index step fails is not left behind as a wedge either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_between_the_two_engine_commits_does_not_wedge() {
    let b = bucket("failed");
    let store = open(&b).await;
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    store.set_commit_hook(Some(Arc::new(|_| {
        Box::pin(async { Err("boom".to_owned()) })
    })));
    let err = store
        .commit(&ctx, &BranchName::main(), None, one_node(), meta(1))
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::Backend(_)), "{err:?}");
    store.set_commit_hook(None);
    assert_usable(&store, &ctx).await;
}

/// Kill the process between the two steps: the tenant opens on the same bucket, reads, writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reopen_after_a_kill_between_the_two_steps() {
    let b = bucket("kill");
    let ctx = ctx_of(TenantId::new());
    let head = {
        let store = open(&b).await;
        store.create_graph(&ctx, meta(0)).await.unwrap();
        store.set_commit_hook(Some(stopping_hook()));
        commit_dropped_at_hook(&store, &ctx).await;
        // The process dies here: nothing else runs on this store.
        store.resolve(&ctx, &Ref::main()).await.unwrap()
    };
    let store = open(&b).await;
    assert_eq!(store.resolve(&ctx, &Ref::main()).await.unwrap(), head);
    assert_eq!(store.get_commit(&ctx, &head).await.unwrap().id, head);
    assert_usable(&store, &ctx).await;
}

/// A small fixed-seed generator (xorshift64*): the test needs no randomness crate.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// 16 tasks commit to one tenant; a seeded third of the commit futures are dropped at the hook
/// and another third after a seeded number of polls. Every acknowledged commit is readable, the
/// head resolves and a further commit succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixteen_writers_with_dropped_commits() {
    let b = bucket("sixteen");
    let store = Arc::new(open(&b).await);
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    store.set_commit_hook(Some(stopping_hook()));

    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut tasks = Vec::new();
    for t in 0..16u64 {
        let plan: Vec<(u64, u64)> = (0..4).map(|_| (rng.next() % 3, rng.next() % 40)).collect();
        let (store, ctx) = (Arc::clone(&store), ctx.clone());
        tasks.push(tokio::spawn(async move {
            let (mut acked, mut at_hook) = (Vec::new(), 0usize);
            for (i, (mode, polls)) in plan.into_iter().enumerate() {
                let m = meta((t * 10 + i as u64) as i64 + 1);
                let main = BranchName::main();
                match mode {
                    0 => acked.push(
                        store
                            .commit(&ctx, &main, None, one_node(), m)
                            .await
                            .unwrap(),
                    ),
                    1 => {
                        // Stops at the hook, where the test drops it.
                        let n = Arc::new(Notify::new());
                        let fut = STOP_AT_HOOK.scope(
                            Arc::clone(&n),
                            store.commit(&ctx, &main, None, one_node(), m),
                        );
                        tokio::select! {
                            r = fut => panic!("must stop at the hook: {r:?}"),
                            () = n.notified() => at_hook += 1,
                        }
                    }
                    _ => {
                        // Dropped after a seeded number of polls, wherever that falls.
                        let fut = store.commit(&ctx, &main, None, one_node(), m);
                        let stop = async {
                            for _ in 0..polls {
                                tokio::task::yield_now().await;
                            }
                        };
                        tokio::select! {
                            biased;
                            () = stop => {}
                            r = fut => { let _ = r.unwrap(); }
                        }
                    }
                }
            }
            (acked, at_hook)
        }));
    }
    let (mut acked, mut at_hook) = (Vec::new(), 0usize);
    for t in tasks {
        let (a, h) = t.await.unwrap();
        acked.extend(a);
        at_hook += h;
    }
    store.set_commit_hook(None);
    assert!(
        !acked.is_empty() && at_hook > 0,
        "the seed must exercise both"
    );

    for c in &acked {
        assert_eq!(&store.get_commit(&ctx, &c.id).await.unwrap(), c);
    }
    let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
    store.get_commit(&ctx, &head).await.unwrap();
    let log = store.log(&ctx, &Ref::main(), 10_000).await.unwrap();
    // Everything that was acknowledged or stopped at the hook is in the history, in full.
    assert!(log.len() > acked.len() + at_hook);
    for c in &acked {
        assert!(log.iter().any(|l| l.id == c.id));
    }
    assert_usable(&store, &ctx).await;

    // And the same after a restart on the same bucket.
    let again = open(&b).await;
    for c in &acked {
        assert_eq!(&again.get_commit(&ctx, &c.id).await.unwrap(), c);
    }
    assert_usable(&again, &ctx).await;
}

/// Runs one commit on `branch` to the hook and drops it there.
async fn commit_dropped_at_hook_on(store: &OmnigraphStore, ctx: &TenantCtx, branch: &BranchName) {
    let n = Arc::new(Notify::new());
    let fut = STOP_AT_HOOK.scope(
        Arc::clone(&n),
        store.commit(ctx, branch, None, one_node(), meta(1)),
    );
    tokio::select! {
        r = fut => panic!("the commit must have stopped at the hook: {r:?}"),
        () = n.notified() => {}
    }
}

/// The original window of spec 0113, on a branch: dropped between the data commit and the index
/// commit, the branch head has no index row. Reads and the next write repair it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_between_the_two_engine_commits_on_a_branch_does_not_wedge() {
    let b = bucket("branch-write");
    let store = open(&b).await;
    let ctx = ctx_of(TenantId::new());
    store.create_graph(&ctx, meta(0)).await.unwrap();
    let topic = BranchName::new("topic").unwrap();
    store
        .create_branch(&ctx, &topic, &Ref::main())
        .await
        .unwrap();
    store.set_commit_hook(Some(stopping_hook()));
    commit_dropped_at_hook_on(&store, &ctx, &topic).await;
    store.set_commit_hook(None);

    let head = store
        .resolve(&ctx, &Ref::Branch(topic.clone()))
        .await
        .unwrap();
    assert_eq!(store.get_commit(&ctx, &head).await.unwrap().id, head);
    let next = store
        .commit(&ctx, &topic, None, one_node(), meta(2))
        .await
        .unwrap();
    assert_eq!(next.parents, vec![head.clone()]);
    let log = store.log(&ctx, &Ref::Branch(topic), 10).await.unwrap();
    assert_eq!(log.len(), 3, "root, the dropped commit, the next one");
    assert_eq!(log[1].id, head);
}

/// The same with reads alone after the drop, and then after a kill (a reopen of the bucket).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_on_a_branch_then_a_kill_leaves_a_usable_tenant() {
    let b = bucket("branch-kill");
    let ctx = ctx_of(TenantId::new());
    let topic = BranchName::new("topic").unwrap();
    let head = {
        let store = open(&b).await;
        store.create_graph(&ctx, meta(0)).await.unwrap();
        store
            .create_branch(&ctx, &topic, &Ref::main())
            .await
            .unwrap();
        store.set_commit_hook(Some(stopping_hook()));
        commit_dropped_at_hook_on(&store, &ctx, &topic).await;
        store.set_commit_hook(None);
        // Reads with no writer in flight repair it too.
        let head = store
            .resolve(&ctx, &Ref::Branch(topic.clone()))
            .await
            .unwrap();
        assert_eq!(store.get_commit(&ctx, &head).await.unwrap().id, head);
        head
    };
    let store = open(&b).await;
    assert_eq!(
        store
            .resolve(&ctx, &Ref::Branch(topic.clone()))
            .await
            .unwrap(),
        head
    );
    assert_eq!(store.get_commit(&ctx, &head).await.unwrap().id, head);
    let next = store
        .commit(&ctx, &topic, None, one_node(), meta(3))
        .await
        .unwrap();
    assert_eq!(next.parents, vec![head]);
}
