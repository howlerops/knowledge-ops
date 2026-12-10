#![allow(dead_code, clippy::unwrap_used)]

use chrono::{DateTime, TimeZone, Utc};
use ko_kernel::*;
use ko_store::*;

pub fn ctx() -> TenantCtx {
    TenantCtx::new(TenantId::new(), Region::new("us-east"), Actor::System)
}

pub fn ctx_for(tenant: TenantId) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), Actor::System)
}

pub fn ts(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap()
}

pub fn meta(secs: i64) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: format!("m{secs}"),
        derived_from: vec![],
        at: ts(secs),
    }
}

pub fn node(ty: &str, props: &[(&str, serde_json::Value)]) -> Node {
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

pub fn label(s: &str) -> Label {
    Label::new(s).unwrap()
}

pub fn cs(f: impl FnOnce(&mut ChangeSet)) -> ChangeSet {
    let mut c = ChangeSet::new();
    f(&mut c);
    c
}

pub fn main() -> BranchName {
    BranchName::main()
}

pub fn br(name: &str) -> BranchName {
    BranchName::new(name).unwrap()
}

/// A store with a graph and `main` at the root.
pub async fn setup() -> (MemoryStore, TenantCtx) {
    let store = MemoryStore::new();
    let ctx = ctx();
    store.create_graph(&ctx, meta(0)).await.unwrap();
    (store, ctx)
}

/// Commit changes to a branch at time `t`.
pub async fn put(
    store: &MemoryStore,
    ctx: &TenantCtx,
    branch: &BranchName,
    t: i64,
    f: impl FnOnce(&mut ChangeSet),
) -> Commit {
    store
        .commit(ctx, branch, None, cs(f), meta(t))
        .await
        .unwrap()
}

/// Create `name` from main, with a shared base node committed to main first.
pub async fn base_with_branches(base: Node, names: &[&str]) -> (MemoryStore, TenantCtx) {
    let (store, ctx) = setup().await;
    put(&store, &ctx, &main(), 1, |c| {
        c.put_node(base);
    })
    .await;
    for n in names {
        store
            .create_branch(&ctx, &br(n), &Ref::main())
            .await
            .unwrap();
    }
    (store, ctx)
}
