//! The `Store` trait and typed read helpers.

use chrono::{DateTime, Utc};
use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, KernelType, Node, NodeId, Record, TenantCtx,
    TypeName,
};

use crate::types::{
    BranchInfo, ChangeSet, Commit, Diff, MergeOutcome, MergeResolution, NodeVersion, Purge,
    PurgeBlock, Purged, Ref, StoreError,
};

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub node: NodeId,
    pub score: f32,
}

/// Versioned property graph per tenant with an append-only commit ledger.
#[async_trait::async_trait]
pub trait Store: Send + Sync {
    // lifecycle
    async fn create_graph(&self, ctx: &TenantCtx, meta: CommitMeta) -> Result<Commit, StoreError>;
    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError>;
    // branches
    async fn branches(&self, ctx: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError>;
    async fn create_branch(
        &self,
        ctx: &TenantCtx,
        name: &BranchName,
        from: &Ref,
    ) -> Result<BranchInfo, StoreError>;
    async fn delete_branch(&self, ctx: &TenantCtx, name: &BranchName) -> Result<(), StoreError>;
    async fn resolve(&self, ctx: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError>;
    // writes
    async fn commit(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        expected_head: Option<&CommitId>,
        changes: ChangeSet,
        meta: CommitMeta,
    ) -> Result<Commit, StoreError>;
    async fn merge(
        &self,
        ctx: &TenantCtx,
        source: &BranchName,
        target: &BranchName,
        resolutions: &[MergeResolution],
        meta: CommitMeta,
    ) -> Result<MergeOutcome, StoreError>;
    // history
    async fn get_commit(&self, ctx: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError>;
    async fn log(&self, ctx: &TenantCtx, at: &Ref, limit: usize)
    -> Result<Vec<Commit>, StoreError>;
    async fn commit_at(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError>;
    async fn diff(&self, ctx: &TenantCtx, from: &Ref, to: &Ref) -> Result<Diff, StoreError>;
    // reads
    async fn get_node(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError>;
    /// The nodes with these ids at `at` (spec 0148): for each id, in order, what
    /// [`Store::get_node`] returns for it at the same ref (`None` for a node that does not exist,
    /// is deleted or is purged away). The result has the length and order of `ids`; duplicate
    /// ids are allowed and answered each time; an empty list is answered without a query.
    ///
    /// The default calls `get_node` for each id; a backend that can read many ids in one query
    /// overrides it and must give the same answer.
    async fn get_nodes(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ids: &[NodeId],
    ) -> Result<Vec<Option<Node>>, StoreError> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(self.get_node(ctx, at, *id).await?);
        }
        Ok(out)
    }
    async fn get_edge(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError>;
    async fn nodes_by_type(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError>;
    /// Nodes of type `ty` at `at` whose top-level property `key` equals `value`, or, when
    /// the property is an array, contains `value`. Sorted by node id. Deleted nodes and
    /// nodes without the property are not returned.
    ///
    /// Equality is JSON equality (`serde_json::Value ==`: a string equals the same string, case
    /// and all; a number equals the same number; no coercion; `1` and `1.0` differ). `value` must
    /// be a scalar (string, number, bool); an object, an array or null is
    /// [`StoreError::Unsupported`], checked before the graph is looked up. `node.props` is a
    /// `BTreeMap<String, serde_json::Value>`.
    ///
    /// The default is `nodes_by_type` filtered in memory by [`prop_matches`]; a backend with an
    /// index overrides it and must give the same answer.
    async fn nodes_by_prop(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        check_prop_value(value)?;
        let mut nodes = self.nodes_by_type(ctx, at, ty).await?;
        nodes.retain(|n| prop_matches(&n.props, key, value));
        nodes.sort_by_key(|n| n.id);
        Ok(nodes)
    }
    /// Nodes of type `ty` at `at` whose property at `path` equals `value`, or, when the value at
    /// the path is an array, contains `value` (spec 0137). `path` is a list of object keys from
    /// the top of the props: `["object", "node"]` reads `props.object.node`. Every step before
    /// the last must be an object (a path is never walked through an array); a node whose value
    /// at the path is missing, or whose path runs through a non-object, does not match.
    ///
    /// The other rules are those of [`Store::nodes_by_prop`]: scalar `value` only (otherwise
    /// [`StoreError::Unsupported`], checked before the graph is looked up), JSON equality, sorted
    /// by node id, deleted nodes out. A path of one key gives exactly `nodes_by_prop`'s answer; an
    /// empty path is [`StoreError::Unsupported`].
    ///
    /// The default is `nodes_by_type` filtered in memory by [`prop_path_matches`]; a backend with
    /// an index overrides it and must give the same answer.
    async fn nodes_by_prop_path(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        path: &[&str],
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        check_prop_path(path)?;
        check_prop_value(value)?;
        let mut nodes = self.nodes_by_type(ctx, at, ty).await?;
        nodes.retain(|n| prop_path_matches(&n.props, path, value));
        nodes.sort_by_key(|n| n.id);
        Ok(nodes)
    }
    async fn edges_from(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError>;
    async fn edges_to(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError>;
    async fn search_text(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError>;

    // erasure (ADR 0014)

    /// Rewrites stored history in place so that the text named by `purge` is gone from every
    /// older version, on every branch (see [`Purge`] for what "older" means). Commit ids,
    /// parents, metadata and order do not change; the commits whose stored content was
    /// rewritten are remembered (see [`Store::redacted_commits`]). Idempotent and atomic: on
    /// an error nothing was rewritten. Never touches another tenant's graph.
    ///
    /// This is a system operation: the store does not authorize, the caller (`ko-graph`)
    /// does. A backend that cannot do it returns [`StoreError::Unsupported`], which is the
    /// default, so the erasure stays visibly pending.
    async fn purge_history(&self, _ctx: &TenantCtx, _purge: &Purge) -> Result<Purged, StoreError> {
        Err(StoreError::Unsupported)
    }

    // history reads for the purge (spec 0190)
    //
    // A purge has to find the stored versions that hold erased text. Walking every commit and
    // reading each node it changed costs a round trip per node of the whole history; these
    // reads answer from the versions themselves, in work proportional to what they find. They
    // are system reads like `purge_history` (the caller authorizes), cover every commit of every
    // branch and are not scoped to a ref. A node deleted in the commit that changed it has no
    // stored version there. The order of the answers is not specified. `Unsupported` by
    // default: a caller falls back to walking the commits.

    /// Every stored version of the nodes `ids`, with the commit that wrote it.
    async fn node_versions(
        &self,
        _ctx: &TenantCtx,
        _ids: &[NodeId],
    ) -> Result<Vec<NodeVersion>, StoreError> {
        Err(StoreError::Unsupported)
    }

    /// Every stored version, of any node, whose properties hold the text of one of `ids` (its
    /// hyphenated lower-case form, see [`props_mention`]) in a string at any depth.
    async fn node_versions_mentioning(
        &self,
        _ctx: &TenantCtx,
        _ids: &[NodeId],
    ) -> Result<Vec<NodeVersion>, StoreError> {
        Err(StoreError::Unsupported)
    }

    /// Every edge of type `ty` that points at one of `to` in any commit (each stored edge once,
    /// however many commits carry it; an edge deleted by the commit that changed it is not
    /// returned).
    async fn edges_to_ever(
        &self,
        _ctx: &TenantCtx,
        _to: &[NodeId],
        _ty: &str,
    ) -> Result<Vec<Edge>, StoreError> {
        Err(StoreError::Unsupported)
    }

    /// The commits whose stored content was rewritten by a purge, sorted by id. Anything that
    /// verifies commit hashes must skip these and say so. `Unsupported` by default.
    async fn redacted_commits(&self, _ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        Err(StoreError::Unsupported)
    }

    /// Whether the store would refuse [`Store::purge_history`] because the storage under it
    /// cannot do the purge safely (spec 0082), as opposed to a purge that merely failed.
    /// `None` when it would run. Cheap and repeatable: it must not wait for a running purge
    /// or write tenant knowledge. `None` by default.
    async fn purge_blocked(&self, _ctx: &TenantCtx) -> Result<Option<PurgeBlock>, StoreError> {
        Ok(None)
    }
}

/// Whether a string anywhere in `props` (at any depth, in objects and arrays) contains the text
/// of `id`: the rule of [`Store::node_versions_mentioning`] (case-sensitive substring).
pub fn props_mention(props: &ko_kernel::Props, id: NodeId) -> bool {
    fn walk(v: &serde_json::Value, needle: &str) -> bool {
        match v {
            serde_json::Value::String(s) => s.contains(needle),
            serde_json::Value::Array(a) => a.iter().any(|x| walk(x, needle)),
            serde_json::Value::Object(m) => m.values().any(|x| walk(x, needle)),
            _ => false,
        }
    }
    let needle = id.to_string();
    props.values().any(|v| walk(v, &needle))
}

/// `Ok` if `value` may be asked for by [`Store::nodes_by_prop`] (a string, number or bool).
pub fn check_prop_value(value: &serde_json::Value) -> Result<(), StoreError> {
    use serde_json::Value;
    match value {
        Value::String(_) | Value::Number(_) | Value::Bool(_) => Ok(()),
        Value::Null | Value::Array(_) | Value::Object(_) => Err(StoreError::Unsupported),
    }
}

/// The rule of [`Store::nodes_by_prop`] for one node's props: the property `key` equals `value`
/// or is an array with an element equal to `value`.
pub fn prop_matches(props: &ko_kernel::Props, key: &str, value: &serde_json::Value) -> bool {
    match props.get(key) {
        Some(serde_json::Value::Array(items)) => items.iter().any(|v| v == value),
        Some(v) => v == value,
        None => false,
    }
}

/// `Ok` if `path` may be asked for by [`Store::nodes_by_prop_path`] (at least one key).
pub fn check_prop_path(path: &[&str]) -> Result<(), StoreError> {
    if path.is_empty() {
        Err(StoreError::Unsupported)
    } else {
        Ok(())
    }
}

/// The rule of [`Store::nodes_by_prop_path`] for one node's props: the value at `path` (object
/// keys only) equals `value` or is an array with an element equal to `value`. An empty path
/// matches nothing.
pub fn prop_path_matches(
    props: &ko_kernel::Props,
    path: &[&str],
    value: &serde_json::Value,
) -> bool {
    let Some((first, rest)) = path.split_first() else {
        return false;
    };
    let Some(mut cur) = props.get(*first) else {
        return false;
    };
    for key in rest {
        match cur {
            serde_json::Value::Object(m) => match m.get(*key) {
                Some(v) => cur = v,
                None => return false,
            },
            _ => return false,
        }
    }
    match cur {
        serde_json::Value::Array(items) => items.iter().any(|v| v == value),
        v => v == value,
    }
}

/// Typed read helper.
pub async fn get_record<T: KernelType>(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    id: NodeId,
) -> Result<Option<Record<T>>, StoreError> {
    match store.get_node(ctx, at, id).await? {
        Some(node) => Ok(Some(Record::from_node(&node)?)),
        None => Ok(None),
    }
}

/// All nodes of type `T`, decoded, sorted by id.
pub async fn records_of<T: KernelType>(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
) -> Result<Vec<Record<T>>, StoreError> {
    let nodes = store
        .nodes_by_type(ctx, at, &TypeName::new(T::TYPE))
        .await?;
    let mut out = Vec::with_capacity(nodes.len());
    for node in &nodes {
        out.push(Record::from_node(node)?);
    }
    Ok(out)
}
