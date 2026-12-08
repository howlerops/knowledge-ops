//! The job read scope (spec 0155) as `PgStore` uses it: what is keyed, how big it is counted,
//! and the guards that forget the branch head. The memory itself is `ko_store::job_reads`; this
//! file only builds keys and sizes.
//!
//! A key is the statement's name, the commit the read is addressed by (never a branch: a branch
//! read first resolves its head, which is remembered separately and forgotten at a commit) and
//! the statement's arguments. The tenant is kept apart by the scope.

use std::future::Future;

use ko_kernel::{Edge, Node, TenantCtx};
use ko_store::{StoreError, job_reads};

/// Size of a JSON value in memory, roughly (bytes of text and a word for each part).
fn json_bytes(v: &serde_json::Value) -> usize {
    use serde_json::Value;
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) => 24,
        Value::String(s) => 24 + s.len(),
        Value::Array(a) => 24 + a.iter().map(json_bytes).sum::<usize>(),
        Value::Object(o) => {
            24 + o
                .iter()
                .map(|(k, v)| 24 + k.len() + json_bytes(v))
                .sum::<usize>()
        }
    }
}

pub(crate) fn node_bytes(n: &Node) -> usize {
    160 + n.ty.as_str().len()
        + n.props
            .iter()
            .map(|(k, v)| 24 + k.len() + json_bytes(v))
            .sum::<usize>()
        + 48 * n.scopes.len()
}

pub(crate) fn edge_bytes(e: &Edge) -> usize {
    200 + e.ty.as_str().len()
        + e.props
            .iter()
            .map(|(k, v)| 24 + k.len() + json_bytes(v))
            .sum::<usize>()
}

pub(crate) fn nodes_bytes(v: &[Node]) -> usize {
    32 + v.iter().map(node_bytes).sum::<usize>()
}

pub(crate) fn edges_bytes(v: &[Edge]) -> usize {
    32 + v.iter().map(edge_bytes).sum::<usize>()
}

pub(crate) fn opt_node_bytes(n: &Option<Node>) -> usize {
    32 + n.as_ref().map_or(0, node_bytes)
}

pub(crate) fn opt_edge_bytes(e: &Option<Edge>) -> usize {
    32 + e.as_ref().map_or(0, edge_bytes)
}

/// Runs `read`, or answers from the scope when `key` was answered in it before. `key` is
/// `None` outside a scope (nothing is built then).
pub(crate) async fn scoped<T, Fut>(
    ctx: &TenantCtx,
    key: Option<String>,
    bytes: fn(&T) -> usize,
    read: impl FnOnce() -> Fut,
) -> Result<T, StoreError>
where
    T: std::any::Any + Clone + Send + Sync,
    Fut: Future<Output = Result<T, StoreError>>,
{
    match key {
        Some(key) => job_reads::memo(ctx.tenant(), key, bytes, read).await,
        None => read().await,
    }
}

/// `Some(key)` only inside a scope.
pub(crate) fn key(f: impl FnOnce() -> String) -> Option<String> {
    job_reads::is_active().then(f)
}
