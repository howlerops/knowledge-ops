//! Looking again at statements that are already saved (spec 0199).
//!
//! Contradictions are looked for when a statement is saved. When detection gets better, or a
//! check failed at the time, what is stored is never looked at again. A *pass* walks the
//! tenant's current statements in a stable order (by claim id) in bounded batches and runs the
//! save path's own detection ([`crate::ConflictEngine::detect`]) on each batch.
//!
//! This module holds what is stored about a pass (one internal node per tenant, rewritten as the
//! pass goes: its cursor and counters, ids and numbers only) and the list of claims a pass
//! covers. Who runs the batches, in which queue job and under which cap on model calls, is
//! `ko-worker`'s; the HTTP side is `ko-api`'s.

use chrono::{DateTime, Utc};
use ko_graph::Graph;
use ko_kernel::{
    BranchName, Claim, ClaimId, KernelType, Label, LabelSet, Node, NodeId, Record, TenantCtx,
    TypeName,
};
use ko_store::{Ref, Store};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{ConflictError, eligible};

/// Node type of the internal record of the tenant's re-check pass.
pub const PASS_TYPE: &str = "ConflictRecheckPass";

/// The prop that holds the whole [`RecheckPass`] as JSON. It contains ids, counts and times, never
/// a statement.
const PASS_PROP: &str = "pass";

/// Claims a batch looks at, unless the caller says otherwise.
pub const DEFAULT_BATCH: usize = 8;

/// Where a pass stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecheckStatus {
    /// No pass was ever started (never stored).
    Idle,
    Running,
    /// Every statement of the pass was checked.
    Done,
    /// The ceiling on model calls was reached before the end.
    StoppedAtCap,
    /// A batch failed for good (the queue gave up on it).
    Failed,
}

impl RecheckStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RecheckStatus::Idle => "idle",
            RecheckStatus::Running => "running",
            RecheckStatus::Done => "done",
            RecheckStatus::StoppedAtCap => "stopped_at_cap",
            RecheckStatus::Failed => "failed",
        }
    }
}

/// The stored state of the tenant's latest pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecheckPass {
    pub id: Uuid,
    pub status: RecheckStatus,
    /// The last claim of the order that has been checked; the next batch starts after it.
    pub cursor: Option<ClaimId>,
    /// Statements the pass covers: the active facts asserted by `started_at`, counted when the
    /// pass began.
    pub total: u64,
    /// Statements checked so far.
    pub checked: u64,
    /// Model requests made by the pass (pairwise checks and second checks).
    pub model_calls: u64,
    /// The ceiling on `model_calls`.
    pub max_model_calls: u64,
    /// Contradictions the pass recorded: pairs that had no `contradicts` edge before.
    pub contradictions: u64,
    /// Conflicts the pass opened (a contradiction that joined an open conflict is not one).
    pub conflicts_opened: u64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl RecheckPass {
    /// A pass that has not checked anything.
    pub fn begin(id: Uuid, total: u64, max_model_calls: u64, now: DateTime<Utc>) -> Self {
        Self {
            id,
            status: RecheckStatus::Running,
            cursor: None,
            total,
            checked: 0,
            model_calls: 0,
            max_model_calls,
            contradictions: 0,
            conflicts_opened: 0,
            started_at: now,
            finished_at: None,
        }
    }

    /// Model requests the pass may still make.
    pub fn calls_left(&self) -> u64 {
        self.max_model_calls.saturating_sub(self.model_calls)
    }

    /// The node that stores the pass. One per tenant, replaced by the next pass.
    pub fn to_node(&self) -> Result<Node, ConflictError> {
        let mut props = ko_kernel::Props::new();
        props.insert(PASS_PROP.to_owned(), crate::detect::prop_value(self)?);
        Ok(Node {
            id: pass_node_id(),
            ty: TypeName::new(PASS_TYPE),
            props,
            labels: LabelSet::from_labels([Label::new("internal")?]),
            scopes: std::collections::BTreeSet::new(),
        })
    }

    /// The pass a stored node holds, if it holds one this version can read.
    pub fn from_node(node: &Node) -> Option<Self> {
        if node.ty.as_str() != PASS_TYPE {
            return None;
        }
        serde_json::from_value(node.props.get(PASS_PROP)?.clone()).ok()
    }
}

/// The id of the one pass node of a tenant's graph.
pub fn pass_node_id() -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(
        &Uuid::NAMESPACE_OID,
        b"ko-conflict/recheck-pass",
    ))
}

/// The pass stored at `at`, or `None` when none was ever started. `ctx` must be a system ctx.
pub async fn read_pass(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
) -> Result<Option<RecheckPass>, ConflictError> {
    Ok(store
        .get_node(ctx, at, pass_node_id())
        .await?
        .and_then(|n| RecheckPass::from_node(&n)))
}

/// The claims a pass that began at `as_of` covers, in pass order (ascending claim id): the active
/// facts asserted at or before `as_of`, as of the head of `branch`. Retracted, superseded and
/// erased claims are not listed (an erased claim is retracted), nor are perceptions and opinions,
/// which never conflict. `ctx` must be a system ctx.
pub async fn claims_in_scope(
    graph: &Graph,
    ctx: &TenantCtx,
    branch: &BranchName,
    as_of: DateTime<Utc>,
) -> Result<Vec<ClaimId>, ConflictError> {
    let store = graph.system_store(ctx)?;
    let head = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
    let nodes = store
        .nodes_by_type(ctx, &Ref::Commit(head), &TypeName::new(Claim::TYPE))
        .await?;
    let mut ids = Vec::with_capacity(nodes.len());
    for node in &nodes {
        let claim = Record::<Claim>::from_node(node)?.value;
        if eligible(&claim) && claim.asserted_at <= as_of {
            ids.push(claim.id);
        }
    }
    ids.sort();
    Ok(ids)
}

/// The next batch of a pass: the first `limit` ids of `scope` after `cursor`.
pub fn next_batch(scope: &[ClaimId], cursor: Option<ClaimId>, limit: usize) -> Vec<ClaimId> {
    scope
        .iter()
        .copied()
        .filter(|id| cursor.is_none_or(|c| *id > c))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_survives_its_node() {
        let pass = RecheckPass::begin(Uuid::from_u128(7), 12, 100, Utc::now());
        let node = pass.to_node().map(|n| RecheckPass::from_node(&n));
        assert!(matches!(node, Ok(Some(back)) if back == pass));
    }

    #[test]
    fn batches_walk_the_order_after_the_cursor() {
        let ids: Vec<ClaimId> = (0..5).map(|_| ClaimId::new()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(next_batch(&sorted, None, 2), sorted[..2].to_vec());
        assert_eq!(
            next_batch(&sorted, Some(sorted[1]), 2),
            sorted[2..4].to_vec()
        );
        assert_eq!(
            next_batch(&sorted, Some(sorted[4]), 2),
            Vec::<ClaimId>::new()
        );
    }
}
