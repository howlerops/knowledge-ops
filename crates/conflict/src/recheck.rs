//! Looking again at statements that are already saved (spec 0199).
//!
//! Contradictions are looked for when a statement is saved. When detection gets better, or a
//! check failed at the time, what is stored is never looked at again. A *pass* walks the
//! tenant's current statements in a stable order (by claim id) in bounded batches and runs the
//! save path's own detection ([`crate::ConflictEngine::detect`]) on each batch.
//!
//! A pass is incremental. Statements are walked in the order of their [`Mark`] (asserted-at time,
//! then claim id), so what a pass has covered is always a prefix of that order, and the next pass
//! starts after it ([`Lower`]): it checks what was asserted since, plus what the last pass did not
//! reach (it stopped at its ceiling, failed, or the model gave no usable answer for a statement).
//! `full` starts from the beginning instead. Within a pass, a pair is judged once, from its later
//! statement (see [`Scope::postpones`]).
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

/// A statement's place in pass order: when it was asserted, then its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Mark {
    pub at: DateTime<Utc>,
    pub id: ClaimId,
}

/// Where a pass starts in the order: what earlier passes covered is not looked at again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lower {
    /// From the first statement (a first pass, or a `full` one).
    Start,
    /// After this statement: everything up to it was covered.
    After(Mark),
    /// From this statement on: it is the first one a pass could not judge.
    From(Mark),
}

/// The statements a pass covers: those at or after its lower end, asserted by `as_of`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub lower: Lower,
    pub as_of: DateTime<Utc>,
}

impl Scope {
    pub fn contains(&self, m: &Mark) -> bool {
        m.at <= self.as_of
            && match self.lower {
                Lower::Start => true,
                Lower::After(l) => *m > l,
                Lower::From(l) => *m >= l,
            }
    }

    /// Whether a pair with `other` is left to `other`'s own check: `other` is in the pass, after
    /// `claim`. The pair is judged once, when `other` is checked (it looks back at `claim`).
    pub fn postpones(&self, claim: &Mark, other: &Mark) -> bool {
        other > claim && self.contains(other)
    }
}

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
    /// The last statement of the order that has been checked; the next batch starts after it.
    pub cursor: Option<Mark>,
    /// Where the pass starts; what lies before it was covered by an earlier pass.
    pub lower: Lower,
    /// Started with `"full": true`: everything is examined again, from the beginning.
    pub full: bool,
    /// The first statement (in order) whose check gave no usable answer; the next pass starts
    /// from it, not after the cursor.
    pub hold: Option<Mark>,
    /// Statements whose check gave no usable answer (the model failed for them).
    pub unchecked: u64,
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
            lower: Lower::Start,
            full: false,
            hold: None,
            unchecked: 0,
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

    /// The pass after `prev`: it covers what `prev` did not (a stopped, failed or unfinished
    /// pass, or statements the model gave no answer for) and what was asserted since. `full`
    /// ignores `prev`.
    #[must_use]
    pub fn following(mut self, prev: Option<&RecheckPass>, full: bool) -> Self {
        self.full = full;
        self.lower = match prev {
            Some(p) if !full => p
                .hold
                .map(Lower::From)
                .or(p.cursor.map(Lower::After))
                .unwrap_or(p.lower),
            _ => Lower::Start,
        };
        self
    }

    /// The statements this pass covers.
    pub fn scope(&self) -> Scope {
        Scope {
            lower: self.lower,
            as_of: self.started_at,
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

/// The claims `scope` covers, in pass order (ascending [`Mark`]): the active facts asserted by
/// `scope.as_of` and not before its lower end, as of the head of `branch`. Retracted, superseded
/// and erased claims are not listed (an erased claim is retracted), nor are perceptions and
/// opinions, which never conflict. `ctx` must be a system ctx.
pub async fn claims_in_scope(
    graph: &Graph,
    ctx: &TenantCtx,
    branch: &BranchName,
    scope: &Scope,
) -> Result<Vec<Mark>, ConflictError> {
    let store = graph.system_store(ctx)?;
    let head = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
    let nodes = store
        .nodes_by_type(ctx, &Ref::Commit(head), &TypeName::new(Claim::TYPE))
        .await?;
    let mut marks = Vec::new();
    for node in &nodes {
        let claim = Record::<Claim>::from_node(node)?.value;
        let mark = Mark {
            at: claim.asserted_at,
            id: claim.id,
        };
        if eligible(&claim) && scope.contains(&mark) {
            marks.push(mark);
        }
    }
    marks.sort();
    Ok(marks)
}

/// The next batch of a pass: the first `limit` marks of `scope` after `cursor`.
pub fn next_batch(scope: &[Mark], cursor: Option<Mark>, limit: usize) -> Vec<Mark> {
    scope
        .iter()
        .copied()
        .filter(|m| cursor.is_none_or(|c| *m > c))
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

    fn mark(secs: i64) -> Mark {
        Mark {
            at: DateTime::from_timestamp(secs, 0).unwrap_or_default(),
            id: ClaimId::new(),
        }
    }

    #[test]
    fn batches_walk_the_order_after_the_cursor() {
        let mut marks: Vec<Mark> = (0..5).map(mark).collect();
        marks.sort();
        assert_eq!(next_batch(&marks, None, 2), marks[..2].to_vec());
        assert_eq!(next_batch(&marks, Some(marks[1]), 2), marks[2..4].to_vec());
        assert_eq!(next_batch(&marks, Some(marks[4]), 2), Vec::<Mark>::new());
    }

    #[test]
    fn the_next_pass_starts_where_the_last_one_got_to() {
        let (a, b) = (mark(1), mark(2));
        let begin = || RecheckPass::begin(Uuid::from_u128(1), 0, 10, Utc::now());
        let mut prev = begin();
        assert_eq!(begin().following(Some(&prev), false).lower, Lower::Start);
        prev.cursor = Some(a);
        assert_eq!(begin().following(Some(&prev), false).lower, Lower::After(a));
        prev.hold = Some(b);
        assert_eq!(begin().following(Some(&prev), false).lower, Lower::From(b));
        assert_eq!(begin().following(Some(&prev), true).lower, Lower::Start);
        // Nothing checked: the lower end stays.
        let mut next = begin().following(Some(&prev), false);
        next.cursor = None;
        next.hold = None;
        assert_eq!(begin().following(Some(&next), false).lower, Lower::From(b));
    }

    #[test]
    fn a_pair_is_left_to_its_later_statement() {
        let (a, b, c) = (mark(1), mark(2), mark(9));
        let scope = Scope {
            lower: Lower::After(a),
            as_of: DateTime::from_timestamp(5, 0).unwrap_or_default(),
        };
        assert!(!scope.contains(&a));
        assert!(scope.contains(&b));
        assert!(!scope.contains(&c), "asserted after the pass began");
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        assert!(
            Scope {
                lower: Lower::Start,
                ..scope
            }
            .postpones(&lo, &hi)
        );
        assert!(!scope.postpones(&hi, &lo));
        assert!(!scope.postpones(&b, &c), "outside the pass: judged now");
    }
}
