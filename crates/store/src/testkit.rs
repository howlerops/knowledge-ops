//! Conformance kit for `Store` implementations (feature `testkit`).
//!
//! One case per behaviour rule of spec 0004. Cases use only the `Store` trait, never panic
//! (a panic is caught and reported as a failure) and need no runtime beyond the executor that
//! polls them. Every backend must pass every case; a backend that cannot lists the case in its
//! own known-gaps table instead of the kit being edited.
//!
//! ```ignore
//! let make: MakeStore = Arc::new(|| Box::pin(async { Arc::new(MemoryStore::new()) as Arc<dyn Store> }));
//! for (name, result) in run_all(make).await { /* ... */ }
//! ```

use std::collections::BTreeSet;
use std::fmt::Debug;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use chrono::{DateTime, Utc};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, CommitMeta, Edge, EdgeId, Goal, KernelError, Label,
    LabelSet, Node, NodeId, Record, Region, Role, RoleId, ScopeId, Team, TeamId, TenantCtx,
    TenantId, TypeName,
};
use serde_json::{Value, json};

use crate::{
    ChangeSet, Choice, Commit, Item, ItemValue, MergeConflict, MergeOutcome, MergeResolution,
    Purge, Ref, Replacement, Store, StoreError, VersionPurge, get_record, records_of,
};

/// A boxed, sendable future.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Makes a fresh, empty store for one test.
pub type MakeStore = Arc<dyn Fn() -> BoxFuture<'static, Arc<dyn Store>> + Send + Sync>;

/// One conformance case.
pub struct Case {
    pub name: &'static str,
    pub run: fn(MakeStore) -> BoxFuture<'static, Result<(), String>>,
}

type R = Result<(), String>;

// ---------------------------------------------------------------------------------------------
// Assertion helpers
// ---------------------------------------------------------------------------------------------

macro_rules! ensure {
    ($c:expr, $($m:tt)+) => {
        let ok: bool = $c;
        if !ok {
            return Err(format!("{}:{}: {}", file!(), line!(), format!($($m)+)));
        }
    };
}

macro_rules! ensure_eq {
    ($a:expr, $b:expr) => {{
        let (a, b) = (&$a, &$b);
        if a != b {
            return Err(format!(
                "{}:{}: {} != {}\n  left:  {:?}\n  right: {:?}",
                file!(),
                line!(),
                stringify!($a),
                stringify!($b),
                a,
                b
            ));
        }
    }};
}

macro_rules! expect_err {
    ($r:expr, $p:pat) => {
        match $r {
            Err($p) => {}
            other => {
                return Err(format!(
                    "{}:{}: expected {}, got {:?}",
                    file!(),
                    line!(),
                    stringify!($p),
                    other.map(|_| "Ok(..)")
                ));
            }
        }
    };
}

trait Must<T> {
    fn must(self) -> Result<T, String>;
}

impl<T, E: Debug> Must<T> for Result<T, E> {
    #[track_caller]
    fn must(self) -> Result<T, String> {
        self.map_err(|e| {
            let at = std::panic::Location::caller();
            format!("{}:{}: unexpected error {e:?}", at.file(), at.line())
        })
    }
}

trait MustSome<T> {
    fn some(self) -> Result<T, String>;
}

impl<T> MustSome<T> for Option<T> {
    #[track_caller]
    fn some(self) -> Result<T, String> {
        self.ok_or_else(|| {
            let at = std::panic::Location::caller();
            format!("{}:{}: unexpected None", at.file(), at.line())
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

fn ctx() -> TenantCtx {
    TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System)
}

fn ctx_for(tenant: TenantId) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), Actor::System)
}

fn ts(secs: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(1_700_000_000 + secs, 0).unwrap_or_default()
}

fn meta(secs: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{secs}"),
        derived_from: vec![],
        at: ts(secs),
    }
}

fn node(ty: &str, props: &[(&str, Value)]) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: props
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn label(s: &str) -> Result<Label, String> {
    Label::new(s).must()
}

fn cs(f: impl FnOnce(&mut ChangeSet)) -> ChangeSet {
    let mut c = ChangeSet::new();
    f(&mut c);
    c
}

fn main_b() -> BranchName {
    BranchName::main()
}

fn br(name: &str) -> Result<BranchName, String> {
    BranchName::new(name).must()
}

fn setprop(n: &Node, key: &str, v: Value) -> Node {
    let mut n = n.clone();
    n.props.insert(key.to_owned(), v);
    n
}

/// A store with a graph and `main` at the root.
async fn setup(make: &MakeStore) -> Result<(Arc<dyn Store>, TenantCtx), String> {
    let store = make().await;
    let ctx = ctx();
    store.create_graph(&ctx, meta(0)).await.must()?;
    Ok((store, ctx))
}

async fn put(
    store: &Arc<dyn Store>,
    ctx: &TenantCtx,
    branch: &BranchName,
    t: i64,
    f: impl FnOnce(&mut ChangeSet),
) -> Result<Commit, String> {
    store.commit(ctx, branch, None, cs(f), meta(t)).await.must()
}

/// `names` branched from main after committing `base` to main.
async fn base_with_branches(
    make: &MakeStore,
    base: Node,
    names: &[&str],
) -> Result<(Arc<dyn Store>, TenantCtx), String> {
    let (store, ctx) = setup(make).await?;
    put(&store, &ctx, &main_b(), 1, |c| {
        c.put_node(base);
    })
    .await?;
    for n in names {
        store
            .create_branch(&ctx, &br(n)?, &Ref::main())
            .await
            .must()?;
    }
    Ok((store, ctx))
}

async fn head(store: &Arc<dyn Store>, ctx: &TenantCtx, b: &BranchName) -> Result<CommitId, String> {
    store.resolve(ctx, &Ref::Branch(b.clone())).await.must()
}

fn merged(o: MergeOutcome) -> Result<Commit, String> {
    match o {
        MergeOutcome::Merged(c) => Ok(c),
        other => Err(format!("expected Merged, got {other:?}")),
    }
}

fn conflicts(o: MergeOutcome) -> Result<Vec<MergeConflict>, String> {
    match o {
        MergeOutcome::Conflicts(c) => Ok(c),
        other => Err(format!("expected Conflicts, got {other:?}")),
    }
}

fn sorted<T: Ord + Clone>(v: &[T]) -> Vec<T> {
    let mut s = v.to_vec();
    s.sort();
    s
}

// ---------------------------------------------------------------------------------------------
// Concurrency and panic containment (no runtime dependency)
// ---------------------------------------------------------------------------------------------

struct JoinAll<T> {
    futs: Vec<Option<BoxFuture<'static, T>>>,
    out: Vec<Option<T>>,
}

impl<T> Unpin for JoinAll<T> {}

impl<T> Future for JoinAll<T> {
    type Output = Vec<T>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Vec<T>> {
        let this = &mut *self;
        let mut pending = false;
        for (slot, out) in this.futs.iter_mut().zip(this.out.iter_mut()) {
            if let Some(f) = slot {
                match f.as_mut().poll(cx) {
                    Poll::Ready(v) => {
                        *out = Some(v);
                        *slot = None;
                    }
                    Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            Poll::Pending
        } else {
            Poll::Ready(this.out.iter_mut().filter_map(Option::take).collect())
        }
    }
}

fn join_all<T>(futs: Vec<BoxFuture<'static, T>>) -> JoinAll<T> {
    let out = futs.iter().map(|_| None).collect();
    JoinAll {
        futs: futs.into_iter().map(Some).collect(),
        out,
    }
}

struct Contain(BoxFuture<'static, R>);

impl Future for Contain {
    type Output = R;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<R> {
        match catch_unwind(AssertUnwindSafe(|| self.0.as_mut().poll(cx))) {
            Ok(p) => p,
            Err(payload) => {
                let text = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "non-string panic".to_owned());
                Poll::Ready(Err(format!("panicked: {text}")))
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

/// Rule 1: tenant isolation.
async fn tenant_isolation(make: MakeStore) -> R {
    let store = make().await;
    let (a, b) = (ctx(), ctx());
    ensure!(!store.graph_exists(&a).await.must()?, "no graph yet");
    expect_err!(store.branches(&a).await, StoreError::GraphNotFound);
    expect_err!(
        store.get_node(&a, &Ref::main(), NodeId::new()).await,
        StoreError::GraphNotFound
    );
    expect_err!(
        store
            .commit(
                &a,
                &main_b(),
                None,
                cs(|c| {
                    c.delete_node(NodeId::new());
                }),
                meta(1)
            )
            .await,
        StoreError::GraphNotFound
    );
    let ra = store.create_graph(&a, meta(0)).await.must()?;
    expect_err!(
        store.resolve(&b, &Ref::main()).await,
        StoreError::GraphNotFound
    );
    let rb = store.create_graph(&b, meta(0)).await.must()?;
    ensure!(ra.id != rb.id, "root commit ids must differ across tenants");

    // Same node and edge ids under both tenants.
    let mut n1 = node("Doc", &[("t", json!("alpha secret"))]);
    let n2 = node("Doc", &[]);
    let mut e = Edge::new("about", n1.id, n2.id);
    let ca = put(&store, &a, &main_b(), 1, |c| {
        c.put_node(n1.clone())
            .put_node(n2.clone())
            .put_edge(e.clone());
    })
    .await?;
    n1.props.insert("t".into(), json!("beta"));
    e.props.insert("k".into(), json!(1));
    let cb = put(&store, &b, &main_b(), 1, |c| {
        c.put_node(n1.clone());
    })
    .await?;
    let at = Ref::main();
    let got = store.get_node(&b, &at, n1.id).await.must()?.some()?;
    ensure_eq!(got.props["t"], json!("beta"));
    ensure!(
        store.get_node(&b, &at, n2.id).await.must()?.is_none(),
        "n2 leaked"
    );
    ensure!(
        store.get_edge(&b, &at, e.id).await.must()?.is_none(),
        "edge leaked"
    );
    ensure!(
        store.get_edge(&a, &at, e.id).await.must()?.is_some(),
        "edge missing in a"
    );
    ensure_eq!(
        store
            .nodes_by_type(&b, &at, &TypeName::new("Doc"))
            .await
            .must()?
            .len(),
        1
    );
    ensure!(
        store
            .edges_from(&b, &at, n1.id, None)
            .await
            .must()?
            .is_empty(),
        "edges_from leaked"
    );
    ensure!(
        store
            .edges_to(&b, &at, n2.id, None)
            .await
            .must()?
            .is_empty(),
        "edges_to leaked"
    );
    ensure!(
        store
            .search_text(&b, &at, "alpha", None, 10)
            .await
            .must()?
            .is_empty(),
        "search leaked"
    );
    ensure_eq!(
        store
            .search_text(&a, &at, "alpha", None, 10)
            .await
            .must()?
            .len(),
        1
    );
    // Commit ids and history do not cross tenants.
    expect_err!(
        store.get_commit(&b, &ca.id).await,
        StoreError::CommitNotFound(_)
    );
    expect_err!(
        store.resolve(&b, &Ref::Commit(ca.id.clone())).await,
        StoreError::CommitNotFound(_)
    );
    expect_err!(
        store.diff(&b, &Ref::Commit(ca.id.clone()), &at).await,
        StoreError::CommitNotFound(_)
    );
    let log_b = store.log(&b, &at, 100).await.must()?;
    ensure_eq!(log_b.len(), 2);
    ensure!(
        log_b.iter().all(|c| c.id != ca.id && c.id != ra.id),
        "log leaked a commit of tenant a"
    );
    ensure_eq!(log_b[0].id, cb.id);
    // Branches are per tenant.
    store
        .create_branch(&a, &br("only-a")?, &Ref::main())
        .await
        .must()?;
    ensure_eq!(store.branches(&b).await.must()?.len(), 1);
    expect_err!(
        store.delete_branch(&b, &br("only-a")?).await,
        StoreError::BranchNotFound(_)
    );
    Ok(())
}

/// Rule 2: graph creation and the root commit.
async fn create_graph_and_root(make: MakeStore) -> R {
    let store = make().await;
    let ctx = ctx();
    let root = store.create_graph(&ctx, meta(0)).await.must()?;
    ensure!(store.graph_exists(&ctx).await.must()?, "graph_exists");
    ensure!(root.parents.is_empty(), "root has parents");
    ensure!(
        root.changed_nodes.is_empty() && root.changed_edges.is_empty(),
        "root has changes"
    );
    let branches = store.branches(&ctx).await.must()?;
    ensure_eq!(branches.len(), 1);
    ensure_eq!(branches[0].name, main_b());
    ensure_eq!(branches[0].head, root.id);
    ensure_eq!(store.resolve(&ctx, &Ref::main()).await.must()?, root.id);
    ensure_eq!(store.get_commit(&ctx, &root.id).await.must()?, root);
    expect_err!(
        store.create_graph(&ctx, meta(1)).await,
        StoreError::GraphExists
    );
    // The failed second create changed nothing.
    ensure_eq!(store.resolve(&ctx, &Ref::main()).await.must()?, root.id);
    Ok(())
}

/// Rule 3: commit and read.
async fn commit_and_read(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let root = store.resolve(&ctx, &Ref::main()).await.must()?;
    let (a, b) = (node("Doc", &[("x", json!(1))]), node("Doc", &[]));
    let other = node("Other", &[]);
    let e1 = Edge::new("about", a.id, b.id);
    let e2 = Edge::new("supports", b.id, a.id);
    let c = store
        .commit(
            &ctx,
            &main_b(),
            Some(&root),
            cs(|c| {
                c.put_node(a.clone())
                    .put_node(b.clone())
                    .put_node(other.clone())
                    .put_edge(e1.clone())
                    .put_edge(e2.clone());
            }),
            meta(1),
        )
        .await
        .must()?;
    ensure_eq!(c.parents, vec![root.clone()]);
    ensure_eq!(store.resolve(&ctx, &Ref::main()).await.must()?, c.id);
    ensure_eq!(c.changed_nodes, sorted(&[a.id, b.id, other.id]));
    ensure_eq!(c.changed_edges, sorted(&[e1.id, e2.id]));
    ensure_eq!(store.get_commit(&ctx, &c.id).await.must()?, c);

    let at = Ref::main();
    ensure_eq!(
        store.get_node(&ctx, &at, a.id).await.must()?,
        Some(a.clone())
    );
    ensure_eq!(
        store.get_edge(&ctx, &at, e1.id).await.must()?,
        Some(e1.clone())
    );
    ensure!(
        store
            .get_node(&ctx, &at, NodeId::new())
            .await
            .must()?
            .is_none(),
        "unknown node present"
    );
    let docs = store
        .nodes_by_type(&ctx, &at, &TypeName::new("Doc"))
        .await
        .must()?;
    let ids: Vec<NodeId> = docs.iter().map(|n| n.id).collect();
    ensure_eq!(ids, sorted(&[a.id, b.id]));
    ensure_eq!(
        store.edges_from(&ctx, &at, a.id, None).await.must()?,
        vec![e1.clone()]
    );
    ensure!(
        store
            .edges_from(&ctx, &at, a.id, Some("supports"))
            .await
            .must()?
            .is_empty(),
        "type filter on edges_from"
    );
    ensure_eq!(
        store
            .edges_to(&ctx, &at, a.id, Some("supports"))
            .await
            .must()?,
        vec![e2.clone()]
    );
    ensure_eq!(
        store.edges_to(&ctx, &at, a.id, None).await.must()?,
        vec![e2.clone()]
    );

    // Replace, delete edge, delete node in one commit; deleting a missing item is a no-op.
    let a2 = setprop(&a, "x", json!(2));
    let c2 = put(&store, &ctx, &main_b(), 2, |c| {
        c.put_node(a2.clone())
            .delete_edge(e1.id)
            .delete_edge(e2.id)
            .delete_node(b.id)
            .delete_node(NodeId::new());
    })
    .await?;
    ensure!(
        c2.changed_nodes.contains(&b.id),
        "deletion not in changed_nodes"
    );
    ensure_eq!(store.get_node(&ctx, &at, a.id).await.must()?, Some(a2));
    ensure!(
        store.get_node(&ctx, &at, b.id).await.must()?.is_none(),
        "b not deleted"
    );
    ensure!(
        store.get_edge(&ctx, &at, e1.id).await.must()?.is_none(),
        "e1 not deleted"
    );
    // Unknown branch.
    expect_err!(
        store
            .commit(
                &ctx,
                &br("nope")?,
                None,
                cs(|c| {
                    c.delete_node(a.id);
                }),
                meta(3)
            )
            .await,
        StoreError::BranchNotFound(_)
    );
    Ok(())
}

/// Rule 3: an empty change set is rejected and writes nothing.
async fn empty_commit_rejected(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let h = store.resolve(&ctx, &Ref::main()).await.must()?;
    expect_err!(
        store
            .commit(&ctx, &main_b(), None, ChangeSet::new(), meta(1))
            .await,
        StoreError::EmptyCommit
    );
    ensure_eq!(store.resolve(&ctx, &Ref::main()).await.must()?, h);
    Ok(())
}

/// Rule 3: `expected_head` is checked.
async fn head_moved_rejected(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let root = store.resolve(&ctx, &Ref::main()).await.must()?;
    let first = put(&store, &ctx, &main_b(), 1, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await?;
    let n = node("Doc", &[]);
    let r = store
        .commit(
            &ctx,
            &main_b(),
            Some(&root),
            cs(|c| {
                c.put_node(n.clone());
            }),
            meta(2),
        )
        .await;
    match r {
        Err(StoreError::HeadMoved { expected, actual }) => {
            ensure_eq!(expected, root.as_str());
            ensure_eq!(actual, first.id.as_str());
        }
        other => return Err(format!("expected HeadMoved, got {:?}", other.map(|_| "Ok"))),
    }
    ensure_eq!(store.resolve(&ctx, &Ref::main()).await.must()?, first.id);
    ensure!(
        store
            .get_node(&ctx, &Ref::main(), n.id)
            .await
            .must()?
            .is_none(),
        "rejected commit was applied"
    );
    store
        .commit(
            &ctx,
            &main_b(),
            Some(&first.id),
            cs(|c| {
                c.put_node(n.clone());
            }),
            meta(2),
        )
        .await
        .must()?;
    Ok(())
}

/// Rule 4: referential integrity.
async fn dangling_edge_rejected(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let (a, b) = (node("Doc", &[]), node("Doc", &[]));
    let h = store.resolve(&ctx, &Ref::main()).await.must()?;
    let e = Edge::new("about", a.id, b.id);
    let r = store
        .commit(
            &ctx,
            &main_b(),
            None,
            cs(|c| {
                c.put_node(a.clone()).put_edge(e.clone());
            }),
            meta(1),
        )
        .await;
    match r {
        Err(StoreError::DanglingEdge { edge, missing }) => {
            ensure_eq!(edge, e.id);
            ensure_eq!(missing, b.id);
        }
        other => {
            return Err(format!(
                "expected DanglingEdge, got {:?}",
                other.map(|_| "Ok")
            ));
        }
    }
    ensure_eq!(store.resolve(&ctx, &Ref::main()).await.must()?, h);
    ensure!(
        store
            .get_node(&ctx, &Ref::main(), a.id)
            .await
            .must()?
            .is_none(),
        "partial write after DanglingEdge"
    );
    // Endpoints may arrive in the same change set, in any order.
    put(&store, &ctx, &main_b(), 2, |c| {
        c.put_edge(e.clone())
            .put_node(a.clone())
            .put_node(b.clone());
    })
    .await?;
    // Deleting a node without its edge is rejected; with it, accepted.
    let r = store
        .commit(
            &ctx,
            &main_b(),
            None,
            cs(|c| {
                c.delete_node(b.id);
            }),
            meta(3),
        )
        .await;
    ensure!(
        matches!(r, Err(StoreError::DanglingEdge { missing, .. }) if missing == b.id),
        "expected DanglingEdge on node delete, got {:?}",
        r.map(|_| "Ok")
    );
    ensure!(
        store
            .get_node(&ctx, &Ref::main(), b.id)
            .await
            .must()?
            .is_some(),
        "node deleted despite rejection"
    );
    put(&store, &ctx, &main_b(), 3, |c| {
        c.delete_node(b.id).delete_edge(e.id);
    })
    .await?;
    ensure!(
        store
            .get_node(&ctx, &Ref::main(), b.id)
            .await
            .must()?
            .is_none(),
        "node not deleted"
    );
    Ok(())
}

/// Rule 5: commit ids are content hashes, deterministic and tenant-scoped.
async fn commit_ids_deterministic_and_tenant_scoped(make: MakeStore) -> R {
    let tenant = TenantId::new();
    let n = node("Doc", &[("k", json!({"b": 1, "a": [1, 2]}))]);
    let run = |tenant: TenantId| {
        let (n, make) = (n.clone(), make.clone());
        async move {
            let store = make().await;
            let ctx = ctx_for(tenant);
            let root = store.create_graph(&ctx, meta(0)).await.must()?;
            let c = store
                .commit(
                    &ctx,
                    &main_b(),
                    None,
                    cs(|c| {
                        c.put_node(n);
                    }),
                    meta(1),
                )
                .await
                .must()?;
            Ok::<_, String>((root.id, c.id))
        }
    };
    let (r1, c1) = run(tenant).await?;
    let (r2, c2) = run(tenant).await?;
    ensure_eq!((&r1, &c1), (&r2, &c2));
    ensure_eq!(c1.as_str().len(), 64);
    ensure!(
        c1.as_str()
            .chars()
            .all(|c| matches!(c, '0'..='9' | 'a'..='f')),
        "commit id is not lowercase hex: {}",
        c1.as_str()
    );
    let (r3, c3) = run(TenantId::new()).await?;
    ensure!(r1 != r3, "root ids equal across tenants");
    ensure!(c1 != c3, "commit ids equal across tenants");

    // Different meta gives a different id.
    let (store, ctx) = setup(&make).await?;
    let a = put(&store, &ctx, &main_b(), 1, |c| {
        c.put_node(n.clone());
    })
    .await?;
    let (store2, ctx2) = (make().await, ctx.clone());
    store2.create_graph(&ctx2, meta(0)).await.must()?;
    let b = put(&store2, &ctx2, &main_b(), 2, |c| {
        c.put_node(n.clone());
    })
    .await?;
    ensure!(a.id != b.id, "meta must feed the commit id");
    // Different changes give a different id.
    let (store3, ctx3) = (make().await, ctx.clone());
    store3.create_graph(&ctx3, meta(0)).await.must()?;
    let c = put(&store3, &ctx3, &main_b(), 1, |c| {
        c.put_node(setprop(&n, "z", json!(1)));
    })
    .await?;
    ensure!(a.id != c.id, "changes must feed the commit id");
    Ok(())
}

/// Rule 6: immutability, time travel and `commit_at`.
async fn time_travel_and_commit_at(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let n = node("Doc", &[("v", json!(1))]);
    let c1 = put(&store, &ctx, &main_b(), 10, |c| {
        c.put_node(n.clone());
    })
    .await?;
    let n2 = setprop(&n, "v", json!(2));
    let c2 = put(&store, &ctx, &main_b(), 20, |c| {
        c.put_node(n2.clone());
    })
    .await?;
    let c3 = put(&store, &ctx, &main_b(), 30, |c| {
        c.delete_node(n.id);
    })
    .await?;
    let v = |c: &Commit| Ref::Commit(c.id.clone());
    ensure_eq!(
        store.get_node(&ctx, &v(&c1), n.id).await.must()?,
        Some(n.clone())
    );
    ensure_eq!(
        store.get_node(&ctx, &v(&c2), n.id).await.must()?,
        Some(n2.clone())
    );
    ensure!(
        store.get_node(&ctx, &v(&c3), n.id).await.must()?.is_none(),
        "c3 sees n"
    );
    ensure!(
        store
            .get_node(&ctx, &Ref::main(), n.id)
            .await
            .must()?
            .is_none(),
        "main sees n"
    );
    put(&store, &ctx, &main_b(), 40, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await?;
    ensure_eq!(
        store.get_node(&ctx, &v(&c1), n.id).await.must()?,
        Some(n.clone())
    );

    let m = main_b();
    ensure_eq!(store.commit_at(&ctx, &m, ts(-1)).await.must()?, None);
    ensure_eq!(
        store.commit_at(&ctx, &m, ts(10)).await.must()?,
        Some(c1.id.clone())
    );
    ensure_eq!(
        store.commit_at(&ctx, &m, ts(19)).await.must()?,
        Some(c1.id.clone())
    );
    ensure_eq!(
        store.commit_at(&ctx, &m, ts(20)).await.must()?,
        Some(c2.id.clone())
    );
    ensure_eq!(
        store.commit_at(&ctx, &m, ts(35)).await.must()?,
        Some(c3.id.clone())
    );
    expect_err!(
        store.commit_at(&ctx, &br("zzz")?, ts(0)).await,
        StoreError::BranchNotFound(_)
    );
    expect_err!(
        store
            .get_node(&ctx, &Ref::Commit(CommitId::new("deadbeef")), n.id)
            .await,
        StoreError::CommitNotFound(_)
    );
    Ok(())
}

/// Rule 7: branches and log.
async fn branch_lifecycle(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let c1 = put(&store, &ctx, &main_b(), 1, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await?;
    let feat = br("feat/x")?;
    let info = store
        .create_branch(&ctx, &feat, &Ref::main())
        .await
        .must()?;
    ensure_eq!(info.head, c1.id);
    expect_err!(
        store.create_branch(&ctx, &feat, &Ref::main()).await,
        StoreError::BranchExists(_)
    );
    let root = store
        .log(&ctx, &Ref::main(), 10)
        .await
        .must()?
        .pop()
        .some()?;
    let old = store
        .create_branch(&ctx, &br("old")?, &Ref::Commit(root.id.clone()))
        .await
        .must()?;
    ensure_eq!(old.head, root.id);
    expect_err!(
        store
            .create_branch(&ctx, &br("bad")?, &Ref::Branch(br("missing")?))
            .await,
        StoreError::BranchNotFound(_)
    );
    let c2 = put(&store, &ctx, &feat, 2, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await?;
    ensure_eq!(store.resolve(&ctx, &Ref::main()).await.must()?, c1.id);
    let names: Vec<String> = store
        .branches(&ctx)
        .await
        .must()?
        .into_iter()
        .map(|b| b.name.to_string())
        .collect();
    ensure_eq!(names, vec!["feat/x", "main", "old"]);

    let log: Vec<CommitId> = store
        .log(&ctx, &Ref::Branch(feat.clone()), 10)
        .await
        .must()?
        .into_iter()
        .map(|c| c.id)
        .collect();
    ensure_eq!(log, vec![c2.id.clone(), c1.id.clone(), root.id.clone()]);
    ensure_eq!(
        store
            .log(&ctx, &Ref::Branch(feat.clone()), 2)
            .await
            .must()?
            .len(),
        2
    );
    ensure!(
        store.log(&ctx, &Ref::main(), 0).await.must()?.is_empty(),
        "limit 0"
    );

    expect_err!(
        store.delete_branch(&ctx, &main_b()).await,
        StoreError::ProtectedBranch(_)
    );
    store.delete_branch(&ctx, &feat).await.must()?;
    expect_err!(
        store.delete_branch(&ctx, &feat).await,
        StoreError::BranchNotFound(_)
    );
    expect_err!(
        store.resolve(&ctx, &Ref::Branch(feat)).await,
        StoreError::BranchNotFound(_)
    );
    // The commit survives branch deletion.
    ensure_eq!(store.get_commit(&ctx, &c2.id).await.must()?.id, c2.id);
    // A deleted branch name can be created again.
    store
        .create_branch(&ctx, &br("feat/x")?, &Ref::main())
        .await
        .must()?;
    Ok(())
}

/// Rule 8: diff.
async fn diff_between_refs(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let (a, b, c) = (
        node("Doc", &[("v", json!(1))]),
        node("Doc", &[]),
        node("Doc", &[]),
    );
    let e = Edge::new("about", a.id, b.id);
    let c1 = put(&store, &ctx, &main_b(), 1, |s| {
        s.put_node(a.clone())
            .put_node(b.clone())
            .put_edge(e.clone());
    })
    .await?;
    let a2 = setprop(&a, "v", json!(2));
    let c2 = put(&store, &ctx, &main_b(), 2, |s| {
        s.put_node(a2.clone()).put_node(c.clone()).delete_edge(e.id);
    })
    .await?;
    let from = Ref::Commit(c1.id.clone());
    let to = Ref::Commit(c2.id.clone());
    let d = store.diff(&ctx, &from, &to).await.must()?;
    ensure_eq!(d.entries.len(), 3);
    let ea = d
        .entries
        .iter()
        .find(|x| x.item == Item::Node(a.id))
        .some()?;
    ensure_eq!(ea.before, Some(ItemValue::Node(a.clone())));
    ensure_eq!(ea.after, Some(ItemValue::Node(a2)));
    let ec = d
        .entries
        .iter()
        .find(|x| x.item == Item::Node(c.id))
        .some()?;
    ensure!(
        ec.before.is_none() && ec.after.is_some(),
        "added node entry"
    );
    let ee = d
        .entries
        .iter()
        .find(|x| x.item == Item::Edge(e.id))
        .some()?;
    ensure!(
        ee.before.is_some() && ee.after.is_none(),
        "removed edge entry"
    );
    let items: Vec<Item> = d.entries.iter().map(|x| x.item).collect();
    ensure_eq!(items, sorted(&items));
    let rev = store.diff(&ctx, &to, &from).await.must()?;
    ensure_eq!(rev.entries.len(), 3);
    ensure!(
        store
            .diff(&ctx, &to, &Ref::main())
            .await
            .must()?
            .entries
            .is_empty(),
        "identity diff must be empty"
    );
    let root = Ref::Commit(store.log(&ctx, &from, 5).await.must()?.pop().some()?.id);
    let all = store.diff(&ctx, &root, &from).await.must()?;
    ensure_eq!(all.entries.len(), 3);
    ensure!(
        all.entries
            .iter()
            .all(|x| x.before.is_none() && x.after.is_some()),
        "diff against root must be all additions"
    );
    Ok(())
}

/// Rule 9: up to date and fast-forward.
async fn merge_up_to_date_and_fast_forward(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let (feat, m) = (br("feat")?, main_b());
    store
        .create_branch(&ctx, &feat, &Ref::main())
        .await
        .must()?;
    ensure_eq!(
        store.merge(&ctx, &feat, &m, &[], meta(1)).await.must()?,
        MergeOutcome::UpToDate
    );
    let c1 = put(&store, &ctx, &feat, 1, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await?;
    ensure_eq!(
        store.merge(&ctx, &m, &feat, &[], meta(2)).await.must()?,
        MergeOutcome::UpToDate
    );
    ensure_eq!(
        store.merge(&ctx, &feat, &m, &[], meta(3)).await.must()?,
        MergeOutcome::FastForward(c1.id.clone())
    );
    ensure_eq!(store.resolve(&ctx, &Ref::main()).await.must()?, c1.id);
    ensure_eq!(store.log(&ctx, &Ref::main(), 10).await.must()?.len(), 2);
    ensure_eq!(
        store.merge(&ctx, &feat, &m, &[], meta(4)).await.must()?,
        MergeOutcome::UpToDate
    );
    expect_err!(
        store.merge(&ctx, &br("nope")?, &m, &[], meta(5)).await,
        StoreError::BranchNotFound(_)
    );
    expect_err!(
        store.merge(&ctx, &feat, &br("nope")?, &[], meta(5)).await,
        StoreError::BranchNotFound(_)
    );
    Ok(())
}

/// Rule 9: disjoint and identical changes merge.
async fn merge_disjoint_changes(make: MakeStore) -> R {
    let base = node("Doc", &[("k", json!(0))]);
    let (store, ctx) = base_with_branches(&make, base.clone(), &["a", "b"]).await?;
    let (a, b) = (br("a")?, br("b")?);
    let (na, nb) = (
        node("Doc", &[("from", json!("a"))]),
        node("Doc", &[("from", json!("b"))]),
    );
    let base2 = setprop(&base, "k", json!(1));
    let e = Edge::new("about", na.id, base.id);
    put(&store, &ctx, &a, 2, |c| {
        c.put_node(na.clone()).put_edge(e.clone());
    })
    .await?;
    put(&store, &ctx, &b, 3, |c| {
        c.put_node(nb.clone()).put_node(base2.clone());
    })
    .await?;
    let same = node("Doc", &[("same", json!(true))]);
    put(&store, &ctx, &a, 4, |c| {
        c.put_node(same.clone());
    })
    .await?;
    put(&store, &ctx, &b, 5, |c| {
        c.put_node(same.clone());
    })
    .await?;
    let tb = head(&store, &ctx, &a).await?;
    let sb = head(&store, &ctx, &b).await?;

    let c = merged(store.merge(&ctx, &b, &a, &[], meta(6)).await.must()?)?;
    ensure_eq!(c.parents, vec![tb, sb.clone()]);
    ensure_eq!(head(&store, &ctx, &a).await?, c.id);
    let at = Ref::Branch(a);
    ensure_eq!(store.get_node(&ctx, &at, na.id).await.must()?, Some(na));
    ensure_eq!(
        store.get_node(&ctx, &at, nb.id).await.must()?,
        Some(nb.clone())
    );
    ensure_eq!(
        store.get_node(&ctx, &at, base.id).await.must()?,
        Some(base2)
    );
    ensure_eq!(store.get_edge(&ctx, &at, e.id).await.must()?, Some(e));
    ensure_eq!(store.get_node(&ctx, &at, same.id).await.must()?, Some(same));
    ensure!(c.changed_nodes.contains(&nb.id), "merge commit lacks nb");
    ensure!(c.changed_edges.is_empty(), "merge commit has edge changes");
    ensure_eq!(head(&store, &ctx, &b).await?, sb);
    ensure_eq!(
        store
            .merge(&ctx, &br("b")?, &br("a")?, &[], meta(7))
            .await
            .must()?,
        MergeOutcome::UpToDate
    );
    ensure_eq!(store.get_commit(&ctx, &c.id).await.must()?, c);
    Ok(())
}

/// Rule 9: field-wise props, set-wise labels and scopes.
async fn merge_fieldwise_props_and_label_sets(make: MakeStore) -> R {
    let (hr, fin, pii, ext) = (
        label("hr")?,
        label("finance")?,
        label("pii")?,
        label("ext")?,
    );
    let (s1, s2, s3) = (ScopeId::new(), ScopeId::new(), ScopeId::new());
    let mut base = node(
        "Doc",
        &[
            ("a", json!(1)),
            ("b", json!(2)),
            ("c", json!(3)),
            ("d", json!(4)),
            ("e", json!(5)),
        ],
    );
    base.labels = LabelSet::from_labels([hr.clone(), fin.clone()]);
    base.scopes = [s1, s2].into_iter().collect();
    let (store, ctx) = base_with_branches(&make, base.clone(), &["ours", "theirs"]).await?;
    let (ours, theirs) = (br("ours")?, br("theirs")?);

    let mut o = base.clone();
    o.props.insert("a".into(), json!(10));
    o.props.remove("b");
    o.props.insert("c".into(), json!(30));
    o.props.insert("new_o".into(), json!("o"));
    o.props.insert("both_new".into(), json!(1));
    o.labels = LabelSet::from_labels([hr.clone(), fin.clone(), pii.clone()]);
    o.scopes = [s1, s2, s3].into_iter().collect();
    put(&store, &ctx, &ours, 2, |c| {
        c.put_node(o.clone());
    })
    .await?;

    let mut t = base.clone();
    t.props.insert("d".into(), json!(40));
    t.props.insert("c".into(), json!(30));
    t.props.insert("new_t".into(), json!("t"));
    t.props.insert("both_new".into(), json!(1));
    t.labels = LabelSet::from_labels([hr.clone(), ext.clone()]);
    t.scopes = [s2].into_iter().collect();
    put(&store, &ctx, &theirs, 3, |c| {
        c.put_node(t.clone());
    })
    .await?;

    merged(
        store
            .merge(&ctx, &theirs, &ours, &[], meta(4))
            .await
            .must()?,
    )?;
    let n = store
        .get_node(&ctx, &Ref::Branch(ours), base.id)
        .await
        .must()?
        .some()?;
    let want: Vec<(&str, Value)> = vec![
        ("a", json!(10)),
        ("c", json!(30)),
        ("d", json!(40)),
        ("e", json!(5)),
        ("new_o", json!("o")),
        ("new_t", json!("t")),
        ("both_new", json!(1)),
    ];
    let want_props = want.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    ensure_eq!(n.props, want_props);
    ensure_eq!(n.labels, LabelSet::from_labels([hr, pii, ext]));
    ensure_eq!(
        n.scopes,
        [s2, s3].into_iter().collect::<BTreeSet<ScopeId>>()
    );
    Ok(())
}

/// Rule 9: conflicts report fields and write nothing.
async fn merge_conflict_reports_fields_and_writes_nothing(make: MakeStore) -> R {
    let base = node("Doc", &[("x", json!(0)), ("y", json!(0)), ("z", json!(0))]);
    let (store, ctx) = base_with_branches(&make, base.clone(), &["ours", "theirs"]).await?;
    let (ours, theirs) = (br("ours")?, br("theirs")?);
    let mut o = base.clone();
    o.props.insert("x".into(), json!("o"));
    o.props.insert("y".into(), json!("o"));
    o.props.insert("z".into(), json!("same"));
    let mut t = base.clone();
    t.props.insert("x".into(), json!("t"));
    t.props.remove("y");
    t.props.insert("z".into(), json!("same"));
    let tnode = node("Doc", &[]);
    let mut tn_o = tnode.clone();
    tn_o.ty = TypeName::new("A");
    let mut tn_t = tnode.clone();
    tn_t.ty = TypeName::new("B");
    let (p, q) = (node("Doc", &[]), node("Doc", &[]));
    let e = Edge::new("about", p.id, q.id);
    put(&store, &ctx, &main_b(), 2, |c| {
        c.put_node(tnode.clone())
            .put_node(p.clone())
            .put_node(q.clone())
            .put_edge(e.clone());
    })
    .await?;
    store.delete_branch(&ctx, &ours).await.must()?;
    store.delete_branch(&ctx, &theirs).await.must()?;
    for n in [&ours, &theirs] {
        store.create_branch(&ctx, n, &Ref::main()).await.must()?;
    }
    let (mut e_o, mut e_t) = (e.clone(), e.clone());
    e_o.props.insert("w".into(), json!(1));
    e_t.props.insert("w".into(), json!(2));
    put(&store, &ctx, &ours, 3, |c| {
        c.put_node(o.clone())
            .put_node(tn_o.clone())
            .put_edge(e_o.clone());
    })
    .await?;
    put(&store, &ctx, &theirs, 4, |c| {
        c.put_node(t.clone())
            .put_node(tn_t.clone())
            .put_edge(e_t.clone());
    })
    .await?;

    let before_o = head(&store, &ctx, &ours).await?;
    let before_t = head(&store, &ctx, &theirs).await?;
    let found = conflicts(
        store
            .merge(&ctx, &theirs, &ours, &[], meta(5))
            .await
            .must()?,
    )?;
    ensure_eq!(found.len(), 3);
    let items: Vec<Item> = found.iter().map(|c| c.item).collect();
    ensure_eq!(items, sorted(&items));
    ensure_eq!(items[2], Item::Edge(e.id));
    let field = found
        .iter()
        .find(|c| c.item == Item::Node(base.id))
        .some()?;
    ensure_eq!(field.fields, vec!["x".to_owned(), "y".to_owned()]);
    ensure_eq!(field.base, Some(ItemValue::Node(base)));
    ensure_eq!(field.ours, Some(ItemValue::Node(o)));
    ensure_eq!(field.theirs, Some(ItemValue::Node(t)));
    let ty = found
        .iter()
        .find(|c| c.item == Item::Node(tnode.id))
        .some()?;
    ensure!(ty.fields.is_empty(), "type conflict is whole-item");
    let ed = found.iter().find(|c| c.item == Item::Edge(e.id)).some()?;
    ensure!(ed.fields.is_empty(), "edge conflict is whole-item");
    ensure_eq!(ed.ours, Some(ItemValue::Edge(e_o)));
    ensure_eq!(head(&store, &ctx, &ours).await?, before_o);
    ensure_eq!(head(&store, &ctx, &theirs).await?, before_t);
    ensure!(
        store
            .diff(&ctx, &Ref::Branch(ours), &Ref::Commit(before_o))
            .await
            .must()?
            .entries
            .is_empty(),
        "conflicting merge wrote data"
    );
    Ok(())
}

/// Rule 9: resolutions settle conflicts; unrelated ones are ignored; bad custom values fail.
async fn merge_with_resolutions(make: MakeStore) -> R {
    let base = node("Doc", &[("x", json!(0)), ("y", json!(0))]);
    let other = node("Doc", &[("v", json!(0))]);
    let p = node("Doc", &[]);
    let e = Edge::new("about", base.id, p.id);
    let (store, ctx) = setup(&make).await?;
    put(&store, &ctx, &main_b(), 1, |c| {
        c.put_node(base.clone())
            .put_node(other.clone())
            .put_node(p.clone())
            .put_edge(e.clone());
    })
    .await?;
    let (ours, theirs) = (br("ours")?, br("theirs")?);
    for n in [&ours, &theirs] {
        store.create_branch(&ctx, n, &Ref::main()).await.must()?;
    }
    let bo = setprop(&base, "x", json!("o"));
    let bt = setprop(&base, "x", json!("t"));
    let oo = setprop(&other, "v", json!("o"));
    let ot = setprop(&other, "v", json!("t"));
    let (mut eo, mut et) = (e.clone(), e.clone());
    eo.props.insert("w".into(), json!(1));
    et.props.insert("w".into(), json!(2));
    put(&store, &ctx, &ours, 2, |c| {
        c.put_node(bo.clone())
            .put_node(oo.clone())
            .put_edge(eo.clone());
    })
    .await?;
    put(&store, &ctx, &theirs, 3, |c| {
        c.put_node(bt.clone())
            .put_node(ot.clone())
            .put_edge(et.clone());
    })
    .await?;

    let custom = setprop(&other, "v", json!("custom"));
    let resolutions = [
        MergeResolution {
            item: Item::Node(base.id),
            choice: Choice::Theirs,
        },
        MergeResolution {
            item: Item::Node(other.id),
            choice: Choice::Custom(Some(ItemValue::Node(custom.clone()))),
        },
        MergeResolution {
            item: Item::Edge(e.id),
            choice: Choice::Ours,
        },
        MergeResolution {
            item: Item::Node(NodeId::new()),
            choice: Choice::Theirs,
        },
    ];
    let partial = conflicts(
        store
            .merge(&ctx, &theirs, &ours, &resolutions[..1], meta(4))
            .await
            .must()?,
    )?;
    ensure_eq!(partial.len(), 2);

    let c = merged(
        store
            .merge(&ctx, &theirs, &ours, &resolutions, meta(5))
            .await
            .must()?,
    )?;
    ensure_eq!(c.parents.len(), 2);
    let at = Ref::Branch(ours.clone());
    ensure_eq!(store.get_node(&ctx, &at, base.id).await.must()?, Some(bt));
    ensure_eq!(
        store.get_node(&ctx, &at, other.id).await.must()?,
        Some(custom)
    );
    ensure_eq!(store.get_edge(&ctx, &at, e.id).await.must()?, Some(eo));

    // Custom(None) deletes.
    let (o2, t2) = (br("o2")?, br("t2")?);
    let base_c = head(&store, &ctx, &theirs).await?;
    for n in [&o2, &t2] {
        store
            .create_branch(&ctx, n, &Ref::Commit(base_c.clone()))
            .await
            .must()?;
    }
    let x1 = setprop(&oo, "v", json!(1));
    let x2 = setprop(&oo, "v", json!(2));
    put(&store, &ctx, &o2, 6, |c| {
        c.put_node(x1.clone());
    })
    .await?;
    put(&store, &ctx, &t2, 7, |c| {
        c.put_node(x2.clone());
    })
    .await?;
    let res = [MergeResolution {
        item: Item::Node(other.id),
        choice: Choice::Custom(None),
    }];
    merged(store.merge(&ctx, &t2, &o2, &res, meta(8)).await.must()?)?;
    ensure!(
        store
            .get_node(&ctx, &Ref::Branch(o2), other.id)
            .await
            .must()?
            .is_none(),
        "Custom(None) did not delete"
    );

    // A custom value of the wrong kind is rejected and writes nothing.
    let (o3, t3) = (br("o3")?, br("t3")?);
    for n in [&o3, &t3] {
        store
            .create_branch(&ctx, n, &Ref::Commit(base_c.clone()))
            .await
            .must()?;
    }
    put(&store, &ctx, &o3, 9, |c| {
        c.put_node(x1.clone());
    })
    .await?;
    put(&store, &ctx, &t3, 10, |c| {
        c.put_node(x2.clone());
    })
    .await?;
    let h = head(&store, &ctx, &o3).await?;
    let bad = [MergeResolution {
        item: Item::Node(other.id),
        choice: Choice::Custom(Some(ItemValue::Edge(e.clone()))),
    }];
    expect_err!(
        store.merge(&ctx, &t3, &o3, &bad, meta(11)).await,
        StoreError::Backend(_)
    );
    ensure_eq!(head(&store, &ctx, &o3).await?, h);
    Ok(())
}

/// Rule 9: delete versus modify.
async fn merge_delete_vs_modify_conflict(make: MakeStore) -> R {
    let (n1, n2, n3) = (
        node("Doc", &[("v", json!(0))]),
        node("Doc", &[("v", json!(0))]),
        node("Doc", &[("v", json!(0))]),
    );
    let (store, ctx) = setup(&make).await?;
    put(&store, &ctx, &main_b(), 1, |c| {
        c.put_node(n1.clone())
            .put_node(n2.clone())
            .put_node(n3.clone());
    })
    .await?;
    let (ours, theirs) = (br("ours")?, br("theirs")?);
    for n in [&ours, &theirs] {
        store.create_branch(&ctx, n, &Ref::main()).await.must()?;
    }
    let m1 = setprop(&n1, "v", json!(1));
    let m2 = setprop(&n2, "v", json!(1));
    put(&store, &ctx, &ours, 2, |c| {
        c.delete_node(n1.id).put_node(m2.clone()).delete_node(n3.id);
    })
    .await?;
    put(&store, &ctx, &theirs, 3, |c| {
        c.put_node(m1.clone()).delete_node(n2.id).delete_node(n3.id);
    })
    .await?;

    let found = conflicts(
        store
            .merge(&ctx, &theirs, &ours, &[], meta(4))
            .await
            .must()?,
    )?;
    ensure_eq!(found.len(), 2);
    let c1 = found.iter().find(|c| c.item == Item::Node(n1.id)).some()?;
    ensure!(
        c1.ours.is_none() && c1.theirs == Some(ItemValue::Node(m1.clone())) && c1.base.is_some(),
        "n1 conflict shape: {c1:?}"
    );
    ensure!(c1.fields.is_empty(), "delete-vs-modify is whole-item");
    let c2 = found.iter().find(|c| c.item == Item::Node(n2.id)).some()?;
    ensure!(
        c2.theirs.is_none() && c2.ours == Some(ItemValue::Node(m2.clone())),
        "n2 conflict shape: {c2:?}"
    );
    ensure!(c2.fields.is_empty(), "delete-vs-modify is whole-item");

    let res = [
        MergeResolution {
            item: Item::Node(n1.id),
            choice: Choice::Theirs,
        },
        MergeResolution {
            item: Item::Node(n2.id),
            choice: Choice::Theirs,
        },
    ];
    merged(
        store
            .merge(&ctx, &theirs, &ours, &res, meta(5))
            .await
            .must()?,
    )?;
    let at = Ref::Branch(ours);
    ensure_eq!(store.get_node(&ctx, &at, n1.id).await.must()?, Some(m1));
    ensure!(
        store.get_node(&ctx, &at, n2.id).await.must()?.is_none(),
        "n2 survived"
    );
    ensure!(
        store.get_node(&ctx, &at, n3.id).await.must()?.is_none(),
        "n3 survived"
    );
    Ok(())
}

/// Rule 9 and 4: a merge that would leave a dangling edge is rejected.
async fn merge_rejects_dangling_edge_and_writes_nothing(make: MakeStore) -> R {
    let (a, b) = (node("Doc", &[]), node("Doc", &[]));
    let (store, ctx) = setup(&make).await?;
    put(&store, &ctx, &main_b(), 1, |c| {
        c.put_node(a.clone()).put_node(b.clone());
    })
    .await?;
    let (ours, theirs) = (br("ours")?, br("theirs")?);
    for n in [&ours, &theirs] {
        store.create_branch(&ctx, n, &Ref::main()).await.must()?;
    }
    put(&store, &ctx, &ours, 2, |c| {
        c.delete_node(b.id);
    })
    .await?;
    put(&store, &ctx, &theirs, 3, |c| {
        c.put_edge(Edge::new("about", a.id, b.id));
    })
    .await?;
    let h = head(&store, &ctx, &ours).await?;
    let r = store.merge(&ctx, &theirs, &ours, &[], meta(4)).await;
    ensure!(
        matches!(r, Err(StoreError::DanglingEdge { missing, .. }) if missing == b.id),
        "expected DanglingEdge, got {:?}",
        r.map(|_| "Ok")
    );
    ensure_eq!(head(&store, &ctx, &ours).await?, h);
    Ok(())
}

/// Rule 9: the merge base is the nearest common ancestor.
async fn merge_base_is_nearest_common_ancestor(make: MakeStore) -> R {
    let base = node("Doc", &[("x", json!(0))]);
    let (store, ctx) = base_with_branches(&make, base.clone(), &["a", "b"]).await?;
    let (a, b) = (br("a")?, br("b")?);
    let v1 = setprop(&base, "x", json!(1));
    put(&store, &ctx, &a, 2, |c| {
        c.put_node(v1.clone());
    })
    .await?;
    put(&store, &ctx, &b, 3, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await?;
    merged(store.merge(&ctx, &a, &b, &[], meta(4)).await.must()?)?;
    let v2 = setprop(&base, "x", json!(2));
    put(&store, &ctx, &b, 5, |c| {
        c.put_node(v2.clone());
    })
    .await?;
    put(&store, &ctx, &a, 6, |c| {
        c.put_node(node("Doc", &[]));
    })
    .await?;
    merged(store.merge(&ctx, &b, &a, &[], meta(7)).await.must()?)?;
    let n = store
        .get_node(&ctx, &Ref::Branch(a), base.id)
        .await
        .must()?
        .some()?;
    ensure_eq!(n.props["x"], json!(2));
    Ok(())
}

/// Rule 10: search ranking.
async fn search_text_ranking(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let both = node(
        "Doc",
        &[("t", json!("The Quick brown fox")), ("n", json!(5))],
    );
    let one = node("Doc", &[("t", json!("quick start guide"))]);
    let one_b = node("Note", &[("nested", json!({"x": ["QUICK thing"]}))]);
    let none = node("Doc", &[("t", json!("unrelated"))]);
    let numeric = node("Doc", &[("n", json!("quick".len()))]);
    put(&store, &ctx, &main_b(), 1, |c| {
        c.put_node(both.clone())
            .put_node(one.clone())
            .put_node(one_b.clone())
            .put_node(none.clone())
            .put_node(numeric.clone());
    })
    .await?;
    let at = Ref::main();
    let hits = store
        .search_text(&ctx, &at, "quick FOX", None, 10)
        .await
        .must()?;
    ensure_eq!(hits.len(), 3);
    ensure_eq!(hits[0].node, both.id);
    ensure!(
        hits[0].score > hits[1].score,
        "best hit must outscore the rest"
    );
    let tied = sorted(&[one.id, one_b.id]);
    ensure_eq!(
        hits.iter().skip(1).map(|h| h.node).collect::<Vec<_>>(),
        tied
    );
    ensure!(
        hits.iter().all(|h| h.score > 0.0),
        "scores must be positive"
    );
    ensure_eq!(
        hits,
        store
            .search_text(&ctx, &at, "quick FOX", None, 10)
            .await
            .must()?
    );
    ensure_eq!(
        store
            .search_text(&ctx, &at, "quick", None, 1)
            .await
            .must()?
            .len(),
        1
    );
    let only_notes = [TypeName::new("Note")];
    let h = store
        .search_text(&ctx, &at, "quick", Some(&only_notes), 10)
        .await
        .must()?;
    ensure_eq!(h.len(), 1);
    ensure_eq!(h[0].node, one_b.id);
    ensure!(
        store
            .search_text(&ctx, &at, "  ", None, 10)
            .await
            .must()?
            .is_empty(),
        "blank query"
    );
    ensure!(
        store
            .search_text(&ctx, &at, "zebra", None, 10)
            .await
            .must()?
            .is_empty(),
        "no match"
    );
    let root = Ref::Commit(store.log(&ctx, &at, 5).await.must()?.pop().some()?.id);
    ensure!(
        store
            .search_text(&ctx, &root, "quick", None, 10)
            .await
            .must()?
            .is_empty(),
        "search must honour time travel"
    );
    Ok(())
}

/// Rule 11: concurrent commits with one expected head, exactly one winner.
async fn concurrent_commits_single_winner(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let h = store.resolve(&ctx, &Ref::main()).await.must()?;
    let mut futs: Vec<BoxFuture<'static, Result<Commit, StoreError>>> = Vec::new();
    for i in 0..16 {
        let (store, ctx, h) = (store.clone(), ctx.clone(), h.clone());
        futs.push(Box::pin(async move {
            store
                .commit(
                    &ctx,
                    &main_b(),
                    Some(&h),
                    cs(|c| {
                        c.put_node(node("Doc", &[("i", json!(i))]));
                    }),
                    meta(i),
                )
                .await
        }));
    }
    let (mut ok, mut moved) = (0, 0);
    for r in join_all(futs).await {
        match r {
            Ok(_) => ok += 1,
            Err(StoreError::HeadMoved { .. }) => moved += 1,
            Err(e) => return Err(format!("unexpected error {e:?}")),
        }
    }
    ensure_eq!((ok, moved), (1, 15));
    ensure_eq!(store.log(&ctx, &Ref::main(), 10).await.must()?.len(), 2);
    ensure_eq!(
        store
            .nodes_by_type(&ctx, &Ref::main(), &TypeName::new("Doc"))
            .await
            .must()?
            .len(),
        1
    );
    Ok(())
}

/// Typed helpers over the trait.
async fn typed_record_helpers(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let hr = label("hr")?;
    let mk = |name: &str| {
        Record::new(Team {
            id: TeamId::new(),
            name: name.to_owned(),
        })
        .with_labels(LabelSet::from_labels([hr.clone()]))
        .with_scope(ScopeId::new())
    };
    let (t1, t2) = (mk("a"), mk("b"));
    let role = Record::new(Role {
        id: RoleId::new(),
        name: "r".into(),
        clearances: LabelSet::empty(),
    });
    let mut c = ChangeSet::new();
    c.put_record(&t1)
        .must()?
        .put_record(&t2)
        .must()?
        .put_record(&role)
        .must()?;
    ensure!(!c.is_empty(), "change set empty");
    store
        .commit(&ctx, &main_b(), None, c, meta(1))
        .await
        .must()?;

    let at = Ref::main();
    let got = get_record::<Team>(
        &*store,
        &ctx,
        &at,
        ko_kernel::KernelType::node_id(&t1.value),
    )
    .await
    .must()?;
    ensure_eq!(got, Some(t1.clone()));
    ensure!(
        get_record::<Team>(&*store, &ctx, &at, NodeId::new())
            .await
            .must()?
            .is_none(),
        "unknown record"
    );
    let err = get_record::<Role>(
        &*store,
        &ctx,
        &at,
        ko_kernel::KernelType::node_id(&t1.value),
    )
    .await;
    expect_err!(err, StoreError::Kernel(KernelError::TypeMismatch { .. }));
    let mut teams = records_of::<Team>(&*store, &ctx, &at).await.must()?;
    ensure_eq!(teams.len(), 2);
    teams.sort_by_key(|r| r.value.name.clone());
    ensure_eq!(teams, vec![t1, t2]);
    ensure_eq!(
        records_of::<Role>(&*store, &ctx, &at).await.must()?,
        vec![role]
    );
    ensure!(
        records_of::<Goal>(&*store, &ctx, &at)
            .await
            .must()?
            .is_empty(),
        "no goals"
    );
    Ok(())
}

/// Commit metadata (actor, cause, message, derived_from, at) is returned unchanged.
async fn commit_meta_roundtrip(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let m = CommitMeta {
        actor: Actor::Connector {
            name: "slack".into(),
        },
        cause: Cause::System {
            job: "nightly \"ingest\"".into(),
        },
        message: "multi\nline \u{1F600} message".into(),
        derived_from: vec![ko_kernel::SourceId::new(), ko_kernel::SourceId::new()],
        at: DateTime::<Utc>::from_timestamp(1_700_000_123, 456_000_000).unwrap_or_default(),
    };
    let c = store
        .commit(
            &ctx,
            &main_b(),
            None,
            cs(|c| {
                c.put_node(node("Doc", &[]));
            }),
            m.clone(),
        )
        .await
        .must()?;
    ensure_eq!(c.meta, m);
    ensure_eq!(store.get_commit(&ctx, &c.id).await.must()?.meta, m);
    let log = store.log(&ctx, &Ref::main(), 1).await.must()?;
    ensure_eq!(log[0].meta, m);
    // The root's meta too.
    let root_meta = CommitMeta {
        cause: Cause::Human,
        ..meta(0)
    };
    let store2 = make().await;
    let ctx2 = self::ctx();
    let root = store2.create_graph(&ctx2, root_meta.clone()).await.must()?;
    ensure_eq!(
        store2.get_commit(&ctx2, &root.id).await.must()?.meta,
        root_meta
    );
    Ok(())
}

/// JSON property values and kernel fields survive a write and read unchanged.
async fn props_and_fields_roundtrip(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let (hr, pii) = (label("hr")?, label("pii")?);
    let mut n = node(
        "Claim",
        &[
            ("null", Value::Null),
            ("bool", json!(false)),
            ("int", json!(-9_007_199_254_740_991_i64)),
            ("big", json!(18_446_744_073_709_551_615_u64)),
            ("float", json!(0.1)),
            ("text", json!("caf\u{e9} \"quoted\" \\ \n \u{1F600}")),
            ("empty", json!("")),
            ("array", json!([1, "two", [3], {"four": 4}, null])),
            ("object", json!({"b": {"d": 1, "c": 2}, "a": []})),
            ("with space/and.dots", json!(1)),
        ],
    );
    n.labels = LabelSet::from_labels([hr, pii]);
    n.scopes = [ScopeId::new(), ScopeId::new()].into_iter().collect();
    let bare = node("Bare", &[]);
    let mut e = Edge::new("cites", n.id, bare.id);
    e.props.insert("weight".into(), json!({"w": [0.5, 2]}));
    let self_loop = Edge::new("self", n.id, n.id);
    put(&store, &ctx, &main_b(), 1, |c| {
        c.put_node(n.clone())
            .put_node(bare.clone())
            .put_edge(e.clone())
            .put_edge(self_loop.clone());
    })
    .await?;
    let at = Ref::main();
    ensure_eq!(
        store.get_node(&ctx, &at, n.id).await.must()?,
        Some(n.clone())
    );
    ensure_eq!(store.get_node(&ctx, &at, bare.id).await.must()?, Some(bare));
    ensure_eq!(
        store.get_edge(&ctx, &at, e.id).await.must()?,
        Some(e.clone())
    );
    let from = store.edges_from(&ctx, &at, n.id, None).await.must()?;
    let want: Vec<EdgeId> = sorted(&[e.id, self_loop.id]);
    ensure_eq!(from.iter().map(|x| x.id).collect::<Vec<_>>(), want);
    let looped = store.edges_to(&ctx, &at, n.id, Some("self")).await.must()?;
    ensure_eq!(looped, vec![self_loop]);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------------------------

// ---------------------------------------------------------------------------------------------
// Purging history (ADR 0014, spec 0066)
// ---------------------------------------------------------------------------------------------

/// Every commit reachable from any branch head, with its parents.
async fn all_commits(store: &Arc<dyn Store>, ctx: &TenantCtx) -> Result<Vec<Commit>, String> {
    let mut seen: BTreeSet<CommitId> = BTreeSet::new();
    let mut stack: Vec<CommitId> = store
        .branches(ctx)
        .await
        .must()?
        .into_iter()
        .map(|b| b.head)
        .collect();
    let mut out = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let c = store.get_commit(ctx, &id).await.must()?;
        stack.extend(c.parents.iter().cloned());
        out.push(c);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// Everything the store can return about the graph, as one string: every commit, every node
/// and edge at every commit (by type listing and by id), every diff between two commits, every
/// log, and text search for `needle` at every commit.
async fn everything(
    store: &Arc<dyn Store>,
    ctx: &TenantCtx,
    types: &[&str],
    needle: &str,
) -> Result<String, String> {
    let commits = all_commits(store, ctx).await?;
    let mut out = String::new();
    for c in &commits {
        out.push_str(&format!(
            "{:?}\n",
            store.get_commit(ctx, &c.id).await.must()?
        ));
        let at = Ref::Commit(c.id.clone());
        out.push_str(&format!("{:?}\n", store.log(ctx, &at, 1000).await.must()?));
        for ty in types {
            let ty = TypeName::new(*ty);
            out.push_str(&format!(
                "{:?}\n",
                store.nodes_by_type(ctx, &at, &ty).await.must()?
            ));
        }
        for id in &c.changed_nodes {
            out.push_str(&format!(
                "{:?}\n",
                store.get_node(ctx, &at, *id).await.must()?
            ));
            for dir in [true, false] {
                let edges = if dir {
                    store.edges_from(ctx, &at, *id, None).await.must()?
                } else {
                    store.edges_to(ctx, &at, *id, None).await.must()?
                };
                out.push_str(&format!("{edges:?}\n"));
            }
        }
        let hits = store
            .search_text(ctx, &at, needle, None, 100)
            .await
            .must()?;
        if !hits.is_empty() {
            out.push_str(&format!("search hit for {needle:?} at {}\n", c.id));
        }
        for d in &commits {
            let to = Ref::Commit(d.id.clone());
            out.push_str(&format!("{:?}\n", store.diff(ctx, &at, &to).await.must()?));
        }
    }
    Ok(out)
}

/// A backend that cannot purge reports a declared gap (a failure its known-gaps table lists),
/// never a pass.
fn purge_gap<T>(r: Result<T, StoreError>) -> Result<T, String> {
    match r {
        Ok(v) => Ok(v),
        Err(StoreError::Unsupported) => {
            Err("declared gap: this backend does not support purge_history".to_owned())
        }
        Err(e) => Err(format!("unexpected error {e:?}")),
    }
}

/// Rule 16: a purge rewrites every older version (commits and snapshots) of the named nodes,
/// on every branch, and nothing else; ids and order stay; the rewritten commits are listed.
async fn purge_history_rewrites_old_versions(make: MakeStore) -> R {
    const SECRET: &str = "zebrafish";
    let (store, ctx) = setup(&make).await?;
    let other_ctx = ctx_for(TenantId::new());
    store.create_graph(&other_ctx, meta(0)).await.must()?;

    let lab = LabelSet::from_labels([label("confidential")?]);
    let mut a = node(
        "Claim",
        &[
            ("statement", json!(format!("the {SECRET} is blue"))),
            ("keep", json!("kept")),
        ],
    );
    a.labels = lab.clone();
    let b = node("Doc", &[("t", json!(format!("{SECRET} elsewhere")))]);
    let c = node("Doc", &[("t", json!("plain"))]);
    let e = Edge::new("about", a.id, c.id);
    let c1 = put(&store, &ctx, &main_b(), 1, |s| {
        s.put_node(a.clone())
            .put_node(b.clone())
            .put_node(c.clone())
            .put_edge(e.clone());
    })
    .await?;
    // A side branch forked now keeps writing the old text after the purge boundary in time.
    store
        .create_branch(&ctx, &br("side")?, &Ref::main())
        .await
        .must()?;
    let a2 = setprop(&a, "statement", json!(format!("now the {SECRET} is red")));
    let c2 = put(&store, &ctx, &main_b(), 2, |s| {
        s.put_node(a2.clone());
    })
    .await?;
    let a_side = setprop(&a, "statement", json!(format!("{SECRET} on a side branch")));
    let c_side = put(&store, &ctx, &br("side")?, 3, |s| {
        s.put_node(a_side.clone());
    })
    .await?;
    let a3 = setprop(&a2, "statement", json!("[erased]"));
    let b3 = setprop(&b, "t", json!("[erased]"));
    let c3 = put(&store, &ctx, &main_b(), 4, |s| {
        s.put_node(a3.clone()).put_node(b3.clone());
    })
    .await?;
    let c4 = put(&store, &ctx, &main_b(), 5, |s| {
        s.put_node(setprop(&c, "t", json!("later")));
    })
    .await?;
    // The same ids in another tenant must never be touched.
    store
        .commit(
            &other_ctx,
            &main_b(),
            None,
            cs(|s| {
                s.put_node(a.clone());
            }),
            meta(1),
        )
        .await
        .must()?;
    let other_before = everything(&store, &other_ctx, &["Claim", "Doc"], SECRET).await?;
    ensure!(
        other_before.contains(SECRET),
        "fixture: other tenant holds the text"
    );

    let types = ["Claim", "Doc"];
    let before_text = everything(&store, &ctx, &types, SECRET).await?;
    ensure!(before_text.contains(SECRET), "fixture: the text is stored");
    let log_before: Vec<CommitId> = store
        .log(&ctx, &Ref::main(), 100)
        .await
        .must()?
        .into_iter()
        .map(|c| c.id)
        .collect();
    let b_before = store
        .get_node(&ctx, &Ref::Commit(c1.id.clone()), b.id)
        .await
        .must()?;
    let meta_before = store.get_commit(&ctx, &c2.id).await.must()?;

    let mut purge = Purge::new(c3.id.clone());
    purge.nodes.insert(
        a.id,
        Replacement::Props(
            [("statement".to_owned(), json!("[erased]"))]
                .into_iter()
                .collect(),
        ),
    );
    // An exact-version rewrite: only the version whose props equal `old` changes.
    purge.versions.push(VersionPurge {
        node: b.id,
        old: b.props.clone(),
        new: [("t".to_owned(), json!("[erased]"))].into_iter().collect(),
    });
    purge.versions.push(VersionPurge {
        node: c.id,
        old: [("t".to_owned(), json!("not a stored version"))]
            .into_iter()
            .collect(),
        new: [("t".to_owned(), json!("[erased]"))].into_iter().collect(),
    });
    let done = purge_gap(store.purge_history(&ctx, &purge).await)?;
    ensure!(
        done.versions >= 3,
        "claim versions on main and the side branch, and b: {done:?}"
    );
    ensure!(
        done.commits.contains(&c1.id)
            && done.commits.contains(&c2.id)
            && done.commits.contains(&c_side.id),
        "the commits that wrote the old text are reported: {done:?}"
    );
    ensure!(
        !done.commits.contains(&c3.id) && !done.commits.contains(&c4.id),
        "the boundary and later commits are untouched: {done:?}"
    );

    let after_text = everything(&store, &ctx, &types, SECRET).await?;
    ensure!(!after_text.contains(SECRET), "text remains after the purge");
    // Ids, parents, metadata and order are unchanged.
    let log_after: Vec<CommitId> = store
        .log(&ctx, &Ref::main(), 100)
        .await
        .must()?
        .into_iter()
        .map(|c| c.id)
        .collect();
    ensure_eq!(log_before, log_after);
    ensure_eq!(store.get_commit(&ctx, &c2.id).await.must()?, meta_before);
    // Everything else about the rewritten nodes stays.
    let old = store
        .get_node(&ctx, &Ref::Commit(c1.id.clone()), a.id)
        .await
        .must()?
        .some()?;
    ensure_eq!(old.props.get("statement"), Some(&json!("[erased]")));
    ensure_eq!(old.props.get("keep"), Some(&json!("kept")));
    ensure_eq!(old.labels, lab);
    ensure_eq!(old.ty, TypeName::new("Claim"));
    let side = store
        .get_node(&ctx, &Ref::Branch(br("side")?), a.id)
        .await
        .must()?
        .some()?;
    ensure_eq!(side.props.get("statement"), Some(&json!("[erased]")));
    ensure_eq!(
        store
            .edges_from(&ctx, &Ref::Commit(c1.id.clone()), a.id, None)
            .await
            .must()?,
        vec![e.clone()]
    );
    // Unrelated nodes are byte-equal; a version that did not match is not rewritten.
    ensure_eq!(
        store
            .get_node(&ctx, &Ref::Commit(c1.id.clone()), c.id)
            .await
            .must()?,
        Some(c.clone())
    );
    let b_after = store
        .get_node(&ctx, &Ref::Commit(c1.id.clone()), b.id)
        .await
        .must()?
        .some()?;
    ensure_eq!(b_after.props.get("t"), Some(&json!("[erased]")));
    ensure!(b_before.is_some(), "fixture");
    // The head is unchanged.
    ensure_eq!(
        store.get_node(&ctx, &Ref::main(), a.id).await.must()?,
        Some(a3.clone())
    );

    // Redacted commits are listed, and only those.
    let listed = purge_gap(store.redacted_commits(&ctx).await)?;
    ensure_eq!(listed, sorted(&done.commits));

    // Idempotent: a second run rewrites nothing and lists nothing new.
    let again = purge_gap(store.purge_history(&ctx, &purge).await)?;
    ensure_eq!(again.versions, 0);
    ensure!(
        again.commits.is_empty(),
        "second purge touched commits: {again:?}"
    );
    ensure_eq!(purge_gap(store.redacted_commits(&ctx).await)?, listed);

    // The other tenant is untouched, and has no redacted commits.
    ensure_eq!(
        everything(&store, &other_ctx, &["Claim", "Doc"], SECRET).await?,
        other_before
    );
    ensure!(
        purge_gap(store.redacted_commits(&other_ctx).await)?.is_empty(),
        "another tenant's commits were marked"
    );

    // An unknown boundary is an error and rewrites nothing.
    let bogus = Purge::new(CommitId::new("nope"));
    expect_err!(
        store.purge_history(&ctx, &bogus).await,
        StoreError::CommitNotFound(_)
    );
    Ok(())
}

/// Rule 17: `Remove` turns every older version into a tombstone of the same id and type with
/// no props; edges stay; the node stays deleted where it was deleted.
async fn purge_history_remove_leaves_tombstones(make: MakeStore) -> R {
    const SECRET: &str = "marmalade";
    let (store, ctx) = setup(&make).await?;
    let mut person = node("Entity", &[("name", json!(format!("{SECRET} Jones")))]);
    person.scopes = [ScopeId::new()].into_iter().collect();
    let other = node("Entity", &[("name", json!("Plain"))]);
    let e = Edge::new("knows", other.id, person.id);
    let c1 = put(&store, &ctx, &main_b(), 1, |s| {
        s.put_node(person.clone())
            .put_node(other.clone())
            .put_edge(e.clone());
    })
    .await?;
    let c2 = put(&store, &ctx, &main_b(), 2, |s| {
        s.put_node(setprop(&person, "name", json!(format!("{SECRET} J."))));
    })
    .await?;
    // The erasure removes the node and its edges.
    let c3 = put(&store, &ctx, &main_b(), 3, |s| {
        s.delete_edge(e.id).delete_node(person.id);
    })
    .await?;

    let mut purge = Purge::new(c3.id.clone());
    purge.nodes.insert(person.id, Replacement::Remove);
    purge_gap(store.purge_history(&ctx, &purge).await)?;

    let text = everything(&store, &ctx, &["Entity"], SECRET).await?;
    ensure!(!text.contains(SECRET), "text remains after Remove");
    for at in [&c1.id, &c2.id] {
        let n = store
            .get_node(&ctx, &Ref::Commit(at.clone()), person.id)
            .await
            .must()?
            .some()?;
        ensure!(n.props.is_empty(), "tombstone keeps props: {n:?}");
        ensure_eq!(n.ty, person.ty);
        ensure_eq!(n.id, person.id);
        ensure_eq!(n.scopes, person.scopes);
    }
    ensure_eq!(
        store
            .edges_to(&ctx, &Ref::Commit(c1.id.clone()), person.id, None)
            .await
            .must()?,
        vec![e]
    );
    ensure!(
        store
            .get_node(&ctx, &Ref::main(), person.id)
            .await
            .must()?
            .is_none(),
        "deleted at the boundary stays deleted"
    );
    ensure_eq!(
        store
            .get_node(&ctx, &Ref::Commit(c1.id.clone()), other.id)
            .await
            .must()?,
        Some(other)
    );
    Ok(())
}

fn history_gap<T>(r: Result<T, StoreError>) -> Result<T, String> {
    match r {
        Ok(v) => Ok(v),
        Err(StoreError::Unsupported) => {
            Err("declared gap: this backend does not support the history reads".to_owned())
        }
        Err(e) => Err(format!("unexpected error {e:?}")),
    }
}

/// Spec 0190: `node_versions`, `node_versions_mentioning` and `edges_to_ever` answer from the
/// stored versions: every version of the node on every branch with the commit that wrote it, a
/// deleted version never, a text found at any depth of the props, other tenants never.
async fn history_reads_find_versions(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let other_ctx = ctx_for(TenantId::new());
    store.create_graph(&other_ctx, meta(0)).await.must()?;

    let target = node("Claim", &[("statement", json!("plain"))]);
    let a = node(
        "Pack",
        &[(
            "citations",
            json!([target.id.to_string(), NodeId::new().to_string()]),
        )],
    );
    let b = node(
        "Turn",
        &[(
            "outcome",
            json!({"answer": {"citations": [{"claim": target.id.to_string(), "statement": "x"}]}}),
        )],
    );
    let c = node("Doc", &[("t", json!("no id here"))]);
    let c1 = put(&store, &ctx, &main_b(), 1, |s| {
        s.put_node(target.clone())
            .put_node(a.clone())
            .put_node(b.clone())
            .put_node(c.clone());
    })
    .await?;
    store
        .create_branch(&ctx, &br("side")?, &Ref::main())
        .await
        .must()?;
    let a2 = setprop(&a, "summary", json!("second version"));
    let c2 = put(&store, &ctx, &main_b(), 2, |s| {
        s.put_node(a2.clone());
    })
    .await?;
    let a_side = setprop(&a, "summary", json!("side version"));
    let c3 = put(&store, &ctx, &br("side")?, 3, |s| {
        s.put_node(a_side.clone());
    })
    .await?;
    // `b` is deleted: its earlier version is still stored, the deletion stores none.
    let c4 = put(&store, &ctx, &main_b(), 4, |s| {
        s.delete_node(b.id);
    })
    .await?;
    let edge = Edge::new("spawned_by", c.id, a.id);
    let other_edge = Edge::new("about", c.id, a.id);
    put(&store, &ctx, &main_b(), 5, |s| {
        s.put_edge(edge.clone()).put_edge(other_edge.clone());
    })
    .await?;
    put(&store, &ctx, &main_b(), 6, |s| {
        s.delete_edge(other_edge.id);
    })
    .await?;
    // Another tenant with the same ids.
    store
        .commit(
            &other_ctx,
            &main_b(),
            None,
            cs(|s| {
                s.put_node(a.clone()).put_node(b.clone());
            }),
            meta(1),
        )
        .await
        .must()?;

    let pairs = |v: Vec<crate::NodeVersion>| -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = v
            .into_iter()
            .map(|x| (x.node.id.to_string(), x.commit.to_string()))
            .collect();
        out.sort();
        out
    };
    let mut want_a = vec![
        (a.id.to_string(), c1.id.to_string()),
        (a.id.to_string(), c2.id.to_string()),
        (a.id.to_string(), c3.id.to_string()),
    ];
    want_a.sort();
    let got = pairs(history_gap(store.node_versions(&ctx, &[a.id]).await)?);
    ensure_eq!(got, want_a);
    let got = pairs(history_gap(store.node_versions(&ctx, &[b.id]).await)?);
    ensure_eq!(got, vec![(b.id.to_string(), c1.id.to_string())]);
    let mut both = want_a.clone();
    both.push((b.id.to_string(), c1.id.to_string()));
    both.sort();
    ensure_eq!(
        pairs(history_gap(store.node_versions(&ctx, &[a.id, b.id]).await)?),
        both
    );
    ensure!(
        history_gap(store.node_versions(&ctx, &[]).await)?.is_empty(),
        "no ids, no versions"
    );
    ensure!(
        history_gap(store.node_versions(&ctx, &[NodeId::new()]).await)?.is_empty(),
        "an unknown node has no versions"
    );
    // The content is the stored content.
    let versions = history_gap(store.node_versions(&ctx, &[a.id]).await)?;
    ensure!(
        versions
            .iter()
            .any(|v| v.commit == c3.id
                && v.node.props.get("summary") == Some(&json!("side version"))),
        "the side branch's version is read with its own content"
    );
    let _ = c4;

    // Mentions: `a` (its citations) in all three versions, `b` (nested) in its one, never `c`.
    let mut want_t = want_a.clone();
    want_t.push((b.id.to_string(), c1.id.to_string()));
    want_t.sort();
    ensure_eq!(
        pairs(history_gap(
            store.node_versions_mentioning(&ctx, &[target.id]).await
        )?),
        want_t
    );
    ensure!(
        history_gap(store.node_versions_mentioning(&ctx, &[NodeId::new()]).await)?.is_empty(),
        "an id nothing mentions finds nothing"
    );
    ensure!(
        history_gap(store.node_versions_mentioning(&ctx, &[]).await)?.is_empty(),
        "no ids, no versions"
    );
    ensure!(
        history_gap(store.node_versions_mentioning(&other_ctx, &[c.id]).await)?.is_empty(),
        "another tenant's history is not searched"
    );

    // Edges.
    let edges = history_gap(store.edges_to_ever(&ctx, &[a.id], "spawned_by").await)?;
    ensure_eq!(edges.len(), 1);
    ensure_eq!(edges[0].id, edge.id);
    // An edge deleted later is still stored in the commit that wrote it: history has it once.
    let gone = history_gap(store.edges_to_ever(&ctx, &[a.id], "about").await)?;
    ensure_eq!(gone.len(), 1);
    ensure_eq!(gone[0].id, other_edge.id);
    ensure!(
        history_gap(store.edges_to_ever(&ctx, &[c.id], "spawned_by").await)?.is_empty(),
        "only edges that point at the node"
    );
    ensure!(
        history_gap(store.edges_to_ever(&other_ctx, &[a.id], "spawned_by").await)?.is_empty(),
        "another tenant's edges are not read"
    );
    Ok(())
}

macro_rules! case {
    ($f:ident) => {
        Case {
            name: stringify!($f),
            run: |make| Box::pin($f(make)),
        }
    };
}

/// `nodes_by_prop` (spec 0128): equality on string, number and bool, array containment, no
/// match, a node changed out of matching, deleted, old commits, other branches, a merge, other
/// tenants, and the values that are refused.
async fn nodes_by_prop_reads(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let other_ctx = ctx_for(TenantId::new());
    store.create_graph(&other_ctx, meta(0)).await.must()?;
    let ids = |v: Vec<Node>| v.iter().map(|n| n.id).collect::<Vec<_>>();
    let ask = |at: Ref, ty: &'static str, key: &'static str, value: Value| {
        let (store, ctx) = (Arc::clone(&store), ctx.clone());
        async move {
            store
                .nodes_by_prop(&ctx, &at, &TypeName::new(ty), key, &value)
                .await
                .map(|v| v.iter().map(|n| n.id).collect::<Vec<_>>())
                .map_err(|e| format!("nodes_by_prop({key}, {value}): {e:?}"))
        }
    };

    let a = node(
        "Claim",
        &[
            ("subject", json!("alice")),
            ("n", json!(7)),
            ("ok", json!(true)),
            ("tags", json!(["x", "y"])),
        ],
    );
    let b = node("Claim", &[("subject", json!("alice")), ("n", json!(8))]);
    let c = node(
        "Claim",
        &[("subject", json!("Alice")), ("ok", json!(false))],
    );
    let d = node("Doc", &[("subject", json!("alice"))]);
    let e = node("Claim", &[("other", json!("alice"))]);
    let f = node("Claim", &[("subject", json!(["alice", "bob"]))]);
    let g = node("Claim", &[("subject", json!({"name": "alice"}))]);
    let c1 = put(&store, &ctx, &main_b(), 1, |s| {
        for n in [&a, &b, &c, &d, &e, &f, &g] {
            s.put_node(n.clone());
        }
    })
    .await?;
    // The same text in another tenant is never returned.
    let foreign = node("Claim", &[("subject", json!("alice"))]);
    store
        .commit(
            &other_ctx,
            &main_b(),
            None,
            cs(|s| {
                s.put_node(foreign.clone());
            }),
            meta(1),
        )
        .await
        .must()?;

    let mut both = vec![a.id, b.id, f.id];
    both.sort();
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("alice")).await?,
        both
    );
    ensure_eq!(
        ids(store
            .nodes_by_prop(
                &ctx,
                &Ref::main(),
                &TypeName::new("Claim"),
                "subject",
                &json!("alice")
            )
            .await
            .must()?),
        both
    );
    ensure_eq!(
        store
            .nodes_by_prop(
                &ctx,
                &Ref::main(),
                &TypeName::new("Claim"),
                "subject",
                &json!("bob")
            )
            .await
            .must()?,
        vec![f.clone()]
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("Alice")).await?,
        vec![c.id]
    );
    ensure_eq!(
        ask(Ref::main(), "Doc", "subject", json!("alice")).await?,
        vec![d.id]
    );
    ensure_eq!(ask(Ref::main(), "Claim", "n", json!(7)).await?, vec![a.id]);
    ensure_eq!(
        ask(Ref::main(), "Claim", "n", json!("7")).await?,
        Vec::<NodeId>::new()
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "ok", json!(true)).await?,
        vec![a.id]
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "ok", json!(false)).await?,
        vec![c.id]
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "tags", json!("y")).await?,
        vec![a.id]
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "tags", json!("z")).await?,
        Vec::<NodeId>::new()
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("nobody")).await?,
        Vec::<NodeId>::new()
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "missing", json!("alice")).await?,
        Vec::<NodeId>::new()
    );
    ensure_eq!(
        ask(Ref::main(), "Nothing", "subject", json!("alice")).await?,
        Vec::<NodeId>::new()
    );

    // Changed out of matching: the newest version decides, the old commit still answers.
    store
        .create_branch(&ctx, &br("side")?, &Ref::main())
        .await
        .must()?;
    let b2 = setprop(&b, "subject", json!("carol"));
    let c2 = put(&store, &ctx, &main_b(), 2, |s| {
        s.put_node(b2.clone());
    })
    .await?;
    let mut now = vec![a.id, f.id];
    now.sort();
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("alice")).await?,
        now
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("carol")).await?,
        vec![b.id]
    );
    ensure_eq!(
        ask(
            Ref::Commit(c1.id.clone()),
            "Claim",
            "subject",
            json!("alice")
        )
        .await?,
        both
    );
    ensure_eq!(
        ask(
            Ref::Commit(c1.id.clone()),
            "Claim",
            "subject",
            json!("carol")
        )
        .await?,
        Vec::<NodeId>::new()
    );
    ensure_eq!(
        ask(
            Ref::Commit(c2.id.clone()),
            "Claim",
            "subject",
            json!("alice")
        )
        .await?,
        now
    );
    // Another branch is unaffected by main's change.
    ensure_eq!(
        ask(Ref::Branch(br("side")?), "Claim", "subject", json!("alice")).await?,
        both
    );

    // Changed back, then deleted.
    put(&store, &ctx, &main_b(), 3, |s| {
        s.put_node(b.clone());
    })
    .await?;
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("alice")).await?,
        both
    );
    let c4 = put(&store, &ctx, &main_b(), 4, |s| {
        s.delete_node(a.id);
    })
    .await?;
    let mut no_a = vec![b.id, f.id];
    no_a.sort();
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("alice")).await?,
        no_a
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "tags", json!("x")).await?,
        Vec::<NodeId>::new()
    );
    ensure_eq!(
        ask(Ref::Commit(c4.id), "Claim", "n", json!(7)).await?,
        Vec::<NodeId>::new()
    );
    ensure_eq!(
        ask(Ref::Commit(c1.id.clone()), "Claim", "n", json!(7)).await?,
        vec![a.id]
    );

    // A type change hides the old type's answer.
    let b_doc = Node {
        ty: TypeName::new("Doc"),
        ..b.clone()
    };
    put(&store, &ctx, &main_b(), 5, |s| {
        s.put_node(b_doc.clone());
    })
    .await?;
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("alice")).await?,
        vec![f.id]
    );
    let mut docs = vec![b.id, d.id];
    docs.sort();
    ensure_eq!(
        ask(Ref::main(), "Doc", "subject", json!("alice")).await?,
        docs
    );

    // A branch written to, then merged: the merged state answers on the target.
    let side = br("side")?;
    let s1 = node("Claim", &[("subject", json!("alice")), ("n", json!(7))]);
    put(&store, &ctx, &side, 6, |s| {
        s.put_node(s1.clone());
        s.put_node(setprop(&c, "subject", json!("dave")));
    })
    .await?;
    let mut on_side = vec![a.id, b.id, f.id, s1.id];
    on_side.sort();
    ensure_eq!(
        ask(
            Ref::Branch(side.clone()),
            "Claim",
            "subject",
            json!("alice")
        )
        .await?,
        on_side
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("dave")).await?,
        Vec::<NodeId>::new()
    );
    let out = store
        .merge(&ctx, &side, &main_b(), &[], meta(7))
        .await
        .must()?;
    match out {
        MergeOutcome::Merged(_) => {}
        other => return Err(format!("expected Merged, got {other:?}")),
    }
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("dave")).await?,
        vec![c.id]
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("Alice")).await?,
        Vec::<NodeId>::new()
    );
    let mut merged_alice = vec![f.id, s1.id];
    merged_alice.sort();
    ensure_eq!(
        ask(Ref::main(), "Claim", "subject", json!("alice")).await?,
        merged_alice
    );

    // Another tenant sees only its own node; this one never sees it.
    let theirs = other_ctx.clone();
    let got = store
        .nodes_by_prop(
            &theirs,
            &Ref::main(),
            &TypeName::new("Claim"),
            "subject",
            &json!("alice"),
        )
        .await
        .must()?;
    ensure_eq!(ids(got), vec![foreign.id]);
    ensure!(
        !ask(Ref::main(), "Claim", "subject", json!("alice"))
            .await?
            .contains(&foreign.id),
        "another tenant's node was returned"
    );

    // Values that cannot be asked for.
    for bad in [json!(null), json!(["alice"]), json!({"a": 1})] {
        let r = store
            .nodes_by_prop(&ctx, &Ref::main(), &TypeName::new("Claim"), "subject", &bad)
            .await;
        ensure!(
            matches!(r, Err(StoreError::Unsupported)),
            "value {bad} should be Unsupported, got {r:?}"
        );
    }
    // A tenant without a graph.
    let nobody = ctx_for(TenantId::new());
    let r = store
        .nodes_by_prop(
            &nobody,
            &Ref::main(),
            &TypeName::new("Claim"),
            "subject",
            &json!("x"),
        )
        .await;
    ensure!(
        matches!(r, Err(StoreError::GraphNotFound)),
        "no graph: {r:?}"
    );
    Ok(())
}

/// `get_nodes` (spec 0148): for each id, in order, what `get_node` returns at the same ref:
/// duplicates, an id that never existed, a deleted node, an old commit, a branch, the empty list
/// and another tenant's id.
async fn get_nodes_reads(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let other_ctx = ctx_for(TenantId::new());
    store.create_graph(&other_ctx, meta(0)).await.must()?;
    let a = node("Claim", &[("t", json!("a1"))]);
    let b = node("Claim", &[("t", json!("b1"))]);
    let c = node("Doc", &[("t", json!("c1"))]);
    let c1 = put(&store, &ctx, &main_b(), 1, |s| {
        s.put_node(a.clone())
            .put_node(b.clone())
            .put_node(c.clone());
    })
    .await?;
    let a2 = setprop(&a, "t", json!("a2"));
    let c2 = put(&store, &ctx, &main_b(), 2, |s| {
        s.put_node(a2.clone()).delete_node(b.id);
    })
    .await?;
    store
        .create_branch(&ctx, &br("side")?, &Ref::main())
        .await
        .must()?;
    let c3 = setprop(&c, "t", json!("c-side"));
    put(&store, &ctx, &br("side")?, 3, |s| {
        s.put_node(c3.clone());
    })
    .await?;
    let foreign = node("Claim", &[("t", json!("foreign"))]);
    store
        .commit(
            &other_ctx,
            &main_b(),
            None,
            cs(|s| {
                s.put_node(foreign.clone());
            }),
            meta(1),
        )
        .await
        .must()?;

    let missing = NodeId::new();
    let ids = [c.id, missing, a.id, b.id, a.id, foreign.id, c.id];
    let refs = [
        Ref::main(),
        Ref::Commit(c1.id.clone()),
        Ref::Commit(c2.id.clone()),
        Ref::Branch(br("side")?),
    ];
    for at in &refs {
        let got = store.get_nodes(&ctx, at, &ids).await.must()?;
        ensure_eq!(got.len(), ids.len());
        for (i, id) in ids.iter().enumerate() {
            let one = store.get_node(&ctx, at, *id).await.must()?;
            ensure_eq!(got[i].clone(), one);
        }
    }
    // The values themselves, not only agreement with `get_node`.
    let at_main = store.get_nodes(&ctx, &Ref::main(), &ids).await.must()?;
    ensure_eq!(
        at_main,
        vec![
            Some(c.clone()),
            None,
            Some(a2.clone()),
            None,
            Some(a2.clone()),
            None,
            Some(c.clone())
        ]
    );
    let at_c1 = store
        .get_nodes(&ctx, &Ref::Commit(c1.id.clone()), &[b.id, a.id])
        .await
        .must()?;
    ensure_eq!(at_c1, vec![Some(b.clone()), Some(a.clone())]);
    let on_side = store
        .get_nodes(&ctx, &Ref::Branch(br("side")?), &[c.id, a.id])
        .await
        .must()?;
    ensure_eq!(on_side, vec![Some(c3.clone()), Some(a2.clone())]);
    ensure_eq!(
        store.get_nodes(&ctx, &Ref::main(), &[]).await.must()?,
        Vec::<Option<Node>>::new()
    );
    Ok(())
}

/// `nodes_by_prop_path` (spec 0137): a nested hit and miss, an array at the leaf, a path through
/// a non-object or an array, a one-key path equal to `nodes_by_prop`, a node edited out of
/// matching, a deleted node, an old commit, another tenant, and the inputs that are refused.
async fn nodes_by_prop_path_reads(make: MakeStore) -> R {
    let (store, ctx) = setup(&make).await?;
    let other_ctx = ctx_for(TenantId::new());
    store.create_graph(&other_ctx, meta(0)).await.must()?;
    let ask = |at: Ref, ty: &'static str, path: &'static [&'static str], value: Value| {
        let (store, ctx) = (Arc::clone(&store), ctx.clone());
        async move {
            store
                .nodes_by_prop_path(&ctx, &at, &TypeName::new(ty), path, &value)
                .await
                .map(|v| v.iter().map(|n| n.id).collect::<Vec<_>>())
                .map_err(|e| format!("nodes_by_prop_path({path:?}, {value}): {e:?}"))
        }
    };
    let none = Vec::<NodeId>::new;
    let sorted = |mut v: Vec<NodeId>| {
        v.sort();
        v
    };

    let a = node(
        "Claim",
        &[("object", json!({"node": "n1"})), ("subject", json!("s"))],
    );
    let b = node("Claim", &[("object", json!({"node": "n2"}))]);
    let c = node("Claim", &[("object", json!({"value": {"node": "n1"}}))]);
    let d = node("Claim", &[("object", json!({"node": ["n1", "n3"]}))]);
    let e = node("Claim", &[("object", json!("n1"))]);
    let f = node("Claim", &[("object", json!([{"node": "n1"}]))]);
    let g = node(
        "Claim",
        &[("object", json!({"node": 5, "deep": {"x": {"y": true}}}))],
    );
    let h = node("Doc", &[("object", json!({"node": "n1"}))]);
    let i = node("Claim", &[("object", json!({"node": "n1"}))]);
    let c1 = put(&store, &ctx, &main_b(), 1, |s| {
        for n in [&a, &b, &c, &d, &e, &f, &g, &h, &i] {
            s.put_node(n.clone());
        }
    })
    .await?;
    let foreign = node("Claim", &[("object", json!({"node": "n1"}))]);
    store
        .commit(
            &other_ctx,
            &main_b(),
            None,
            cs(|s| {
                s.put_node(foreign.clone());
            }),
            meta(1),
        )
        .await
        .must()?;

    let obj_node: &[&str] = &["object", "node"];
    // Nested hit: an exact value and an array holding it.
    ensure_eq!(
        ask(Ref::main(), "Claim", obj_node, json!("n1")).await?,
        sorted(vec![a.id, d.id, i.id])
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", obj_node, json!("n3")).await?,
        vec![d.id]
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", obj_node, json!("n2")).await?,
        vec![b.id]
    );
    // Types, kinds of value and misses.
    ensure_eq!(
        ask(Ref::main(), "Doc", obj_node, json!("n1")).await?,
        vec![h.id]
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", obj_node, json!(5)).await?,
        vec![g.id]
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", obj_node, json!("5")).await?,
        none()
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", obj_node, json!("zz")).await?,
        none()
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", &["object", "nope"], json!("n1")).await?,
        none()
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", &["nope", "node"], json!("n1")).await?,
        none()
    );
    ensure_eq!(
        ask(Ref::main(), "Nothing", obj_node, json!("n1")).await?,
        none()
    );
    // Three keys deep, a bool leaf.
    ensure_eq!(
        ask(
            Ref::main(),
            "Claim",
            &["object", "deep", "x", "y"],
            json!(true)
        )
        .await?,
        vec![g.id]
    );
    // A path through a non-object (string, array) or one that ends on an object: no match.
    ensure_eq!(
        ask(Ref::main(), "Claim", &["object", "node", "x"], json!("n1")).await?,
        none()
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", &["subject", "node"], json!("s")).await?,
        none()
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", &["object", "deep"], json!("n1")).await?,
        none()
    );
    // `e` (a string at `object`) and `f` (an array of objects) are never walked through.
    ensure!(
        !ask(Ref::main(), "Claim", obj_node, json!("n1"))
            .await?
            .contains(&e.id)
            && !ask(Ref::main(), "Claim", obj_node, json!("n1"))
                .await?
                .contains(&f.id),
        "walked through a non-object"
    );
    // A leaf that is a nested value's own `node` is not the top-level `object.node`.
    ensure!(
        !ask(Ref::main(), "Claim", obj_node, json!("n1"))
            .await?
            .contains(&c.id),
        "matched object.value.node"
    );
    // A one-key path is `nodes_by_prop`.
    for (key, value) in [
        ("subject", json!("s")),
        ("object", json!("n1")),
        ("nope", json!("s")),
    ] {
        let by_path = store
            .nodes_by_prop_path(&ctx, &Ref::main(), &TypeName::new("Claim"), &[key], &value)
            .await
            .must()?;
        let by_prop = store
            .nodes_by_prop(&ctx, &Ref::main(), &TypeName::new("Claim"), key, &value)
            .await
            .must()?;
        ensure_eq!(by_path, by_prop);
    }

    // Edited out of matching: the newest version decides; the old commit still answers.
    let i2 = setprop(&i, "object", json!({"node": "n9"}));
    let c2 = put(&store, &ctx, &main_b(), 2, |s| {
        s.put_node(i2.clone());
    })
    .await?;
    ensure_eq!(
        ask(Ref::main(), "Claim", obj_node, json!("n1")).await?,
        sorted(vec![a.id, d.id])
    );
    ensure_eq!(
        ask(Ref::main(), "Claim", obj_node, json!("n9")).await?,
        vec![i.id]
    );
    ensure_eq!(
        ask(Ref::Commit(c1.id.clone()), "Claim", obj_node, json!("n1")).await?,
        sorted(vec![a.id, d.id, i.id])
    );
    ensure_eq!(
        ask(Ref::Commit(c1.id.clone()), "Claim", obj_node, json!("n9")).await?,
        none()
    );
    ensure_eq!(
        ask(Ref::Commit(c2.id.clone()), "Claim", obj_node, json!("n9")).await?,
        vec![i.id]
    );

    // Deleted.
    put(&store, &ctx, &main_b(), 3, |s| {
        s.delete_node(a.id);
    })
    .await?;
    ensure_eq!(
        ask(Ref::main(), "Claim", obj_node, json!("n1")).await?,
        vec![d.id]
    );
    ensure_eq!(
        ask(Ref::Commit(c1.id), "Claim", obj_node, json!("n1")).await?,
        sorted(vec![a.id, d.id, i.id])
    );

    // Another tenant sees only its own node; this one never sees it.
    let got = store
        .nodes_by_prop_path(
            &other_ctx,
            &Ref::main(),
            &TypeName::new("Claim"),
            obj_node,
            &json!("n1"),
        )
        .await
        .must()?;
    ensure_eq!(
        got.iter().map(|n| n.id).collect::<Vec<_>>(),
        vec![foreign.id]
    );
    ensure!(
        !ask(Ref::main(), "Claim", obj_node, json!("n1"))
            .await?
            .contains(&foreign.id),
        "another tenant's node was returned"
    );

    // Inputs that are refused, before the graph is looked up.
    for bad in [json!(null), json!(["n1"]), json!({"a": 1})] {
        let r = store
            .nodes_by_prop_path(&ctx, &Ref::main(), &TypeName::new("Claim"), obj_node, &bad)
            .await;
        ensure!(
            matches!(r, Err(StoreError::Unsupported)),
            "value {bad}: {r:?}"
        );
    }
    let r = store
        .nodes_by_prop_path(
            &ctx,
            &Ref::main(),
            &TypeName::new("Claim"),
            &[],
            &json!("n1"),
        )
        .await;
    ensure!(
        matches!(r, Err(StoreError::Unsupported)),
        "empty path: {r:?}"
    );
    let nobody = ctx_for(TenantId::new());
    let r = store
        .nodes_by_prop_path(
            &nobody,
            &Ref::main(),
            &TypeName::new("Claim"),
            obj_node,
            &json!("x"),
        )
        .await;
    ensure!(
        matches!(r, Err(StoreError::GraphNotFound)),
        "no graph: {r:?}"
    );
    Ok(())
}

/// Every conformance case, covering the behaviour rules of spec 0004.
pub fn cases() -> Vec<Case> {
    vec![
        case!(tenant_isolation),
        case!(create_graph_and_root),
        case!(commit_and_read),
        case!(empty_commit_rejected),
        case!(head_moved_rejected),
        case!(dangling_edge_rejected),
        case!(commit_ids_deterministic_and_tenant_scoped),
        case!(time_travel_and_commit_at),
        case!(branch_lifecycle),
        case!(diff_between_refs),
        case!(merge_up_to_date_and_fast_forward),
        case!(merge_disjoint_changes),
        case!(merge_fieldwise_props_and_label_sets),
        case!(merge_conflict_reports_fields_and_writes_nothing),
        case!(merge_with_resolutions),
        case!(merge_delete_vs_modify_conflict),
        case!(merge_rejects_dangling_edge_and_writes_nothing),
        case!(merge_base_is_nearest_common_ancestor),
        case!(search_text_ranking),
        case!(concurrent_commits_single_winner),
        case!(typed_record_helpers),
        case!(commit_meta_roundtrip),
        case!(props_and_fields_roundtrip),
        case!(purge_history_rewrites_old_versions),
        case!(purge_history_remove_leaves_tombstones),
        case!(nodes_by_prop_reads),
        case!(nodes_by_prop_path_reads),
        case!(get_nodes_reads),
        case!(history_reads_find_versions),
    ]
}

/// Runs all cases in order; returns (name, Ok or failure text) for each. Never panics.
pub async fn run_all(make: MakeStore) -> Vec<(&'static str, Result<(), String>)> {
    let mut out = Vec::new();
    for case in cases() {
        let result = Contain((case.run)(make.clone())).await;
        out.push((case.name, result));
    }
    out
}
