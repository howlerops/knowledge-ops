//! One batch of the conflict re-check pass (spec 0199).
//!
//! The pass is a chain of ordinary queue jobs, one batch each. A batch takes the next
//! [`DEFAULT_BATCH`] statements after the stored cursor, runs the save path's own detection on
//! them (`ConflictEngine::detect`, then the same settle, index and graph events as `Job::Detect`),
//! writes the new cursor and counters, and queues the next batch at the back of the queue. So:
//!
//! - it yields to live work: whatever was queued while a batch ran goes before the next batch,
//!   and a batch is bounded by its size, so a save waits for at most one batch;
//! - it is metered like any other model use: the engine asks the tenant's metered model;
//! - it survives a restart: the cursor is in the graph, and a pass whose job is gone is given a
//!   job by the next tick or by starting it again;
//! - it stops at its ceiling on model calls (a [`CountingChat`] in front of the model counts every
//!   request and refuses the one after the ceiling).
//!
//! With `Runtime::with_model_phase_in_flight` 2 or more (spec 0226) a batch's detection is the
//! staged plan and apply of spec 0192: the batch is read here on the lane ([`begin`]), its checks
//! are planned beside the lane, and the plan is applied and the batch ended ([`end`]) on the lane,
//! so a save queued behind a batch does not wait for its model calls. `0` or `1` runs the whole
//! batch on the lane with `detect` ([`run_batch`]).

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_conflict::recheck::{
    DEFAULT_BATCH, Mark, RecheckPass, RecheckStatus, Scope, claims_in_scope, next_batch,
};
use ko_conflict::{ConflictEngine, Detection};
use ko_kernel::{BranchName, ClaimId, TenantCtx};
use ko_store::Commit;
use uuid::Uuid;

use super::{head, pack_rank, popularity_rank, trigger_since};
use crate::error::RuntimeError;
use crate::tenant::{CountingChat, TenantRuntime};

/// Claims one batch looks at (at most; fewer when the ceiling is near).
pub const RECHECK_BATCH: usize = DEFAULT_BATCH;

/// A batch, read at its start: the pass as stored, the statements it checks and what the next
/// state of the pass starts from.
pub(super) struct Batch {
    pass: RecheckPass,
    next: RecheckPass,
    covers: Scope,
    scope: Vec<Mark>,
    marks: Vec<Mark>,
    last: Mark,
    /// The statements of the batch that were not erased when it was read.
    claims: Vec<ClaimId>,
    /// Model requests the pass may still make.
    left: u64,
}

impl Batch {
    /// The batch's statements (erased ones left out).
    pub(super) fn claims(&self) -> &[ClaimId] {
        &self.claims
    }

    /// The tenant's model behind the pass's counter: every request of the batch is counted, and
    /// the one after the ceiling is refused.
    pub(super) fn counter(&self, rt: &TenantRuntime) -> Arc<CountingChat> {
        Arc::new(CountingChat::new(rt.models.chat.clone(), self.left))
    }

    /// The detection of the batch: the save path's, asking the counted model, leaving each pair
    /// with a statement the pass checks later to that check.
    pub(super) fn engine(&self, rt: &TenantRuntime, counter: &Arc<CountingChat>) -> ConflictEngine {
        rt.conflicts
            .with_model(counter.clone())
            .for_pass(self.covers)
    }
}

/// What [`begin`] found.
pub(super) enum Begun {
    /// Nothing for this job to check: the pass is not the stored one or not running, or it was
    /// ended here (out of calls, or out of statements).
    Ended,
    /// A batch to check.
    Batch(Box<Batch>),
}

/// Runs the next batch of pass `pass`. Does nothing when the pass is not the stored one or is not
/// running (a job left over from an earlier pass, a duplicate, a pass that ended). On the lane,
/// as before spec 0226.
pub(super) async fn run_batch(
    rt: &TenantRuntime,
    sys: &TenantCtx,
    pass_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), RuntimeError> {
    let Begun::Batch(batch) = begin(rt, sys, pass_id, now).await? else {
        return Ok(());
    };
    let counter = batch.counter(rt);
    let before = head(rt, sys).await?;
    let claims = batch.claims.clone();
    let outcome = if claims.is_empty() {
        Ok(Detection::default())
    } else {
        batch
            .engine(rt, &counter)
            .detect(sys, &BranchName::main(), &claims, now)
            .await
            .map_err(RuntimeError::from)
    };
    end(rt, sys, *batch, &claims, &counter, &before, outcome, now).await
}

/// The start of a batch: reads the pass, its scope and the batch's statements, and ends a pass
/// that is out of calls or out of statements. No model call.
pub(super) async fn begin(
    rt: &TenantRuntime,
    sys: &TenantCtx,
    pass_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Begun, RuntimeError> {
    let Some(pass) = rt.read_recheck().await? else {
        return Ok(Begun::Ended);
    };
    if pass.id != pass_id || pass.status != RecheckStatus::Running {
        return Ok(Begun::Ended);
    }
    let mut next = pass.clone();
    let main = BranchName::main();
    let left = pass.calls_left();
    if left == 0 {
        next.status = RecheckStatus::StoppedAtCap;
        next.finished_at = Some(now);
        rt.advance_recheck(&pass, &next, now).await?;
        return Ok(Begun::Ended);
    }
    let covers = pass.scope();
    let scope = claims_in_scope(&rt.graph, sys, &main, &covers).await?;
    let limit = RECHECK_BATCH.min(usize::try_from(left).unwrap_or(usize::MAX));
    let marks = next_batch(&scope, pass.cursor, limit);
    let Some(last) = marks.last().copied() else {
        next.status = RecheckStatus::Done;
        next.finished_at = Some(now);
        rt.advance_recheck(&pass, &next, now).await?;
        return Ok(Begun::Ended);
    };
    // A claim erased since the scope was read says nothing to compare (spec 0187).
    let batch: Vec<ClaimId> = marks.iter().map(|m| m.id).collect();
    let erased = rt.graph.erased_claims(sys, &batch).await?;
    let claims: Vec<ClaimId> = batch.into_iter().filter(|c| !erased.contains(c)).collect();
    Ok(Begun::Batch(Box::new(Batch {
        pass,
        next,
        covers,
        scope,
        marks,
        last,
        claims,
        left,
    })))
}

/// The end of a batch, on the lane: what its detection found (`outcome`, for `checked`: the
/// statements it compared) is settled, indexed and given its graph events (the commits after
/// `before`), the cursor and the counters move on, the pass is written and the next batch is
/// queued. A request refused at the ceiling writes nothing of the batch: the cursor stays and the
/// pass says it stopped at its ceiling.
#[allow(clippy::too_many_arguments)]
pub(super) async fn end(
    rt: &TenantRuntime,
    sys: &TenantCtx,
    batch: Batch,
    checked: &[ClaimId],
    counter: &CountingChat,
    before: &ko_kernel::CommitId,
    outcome: Result<Detection, RuntimeError>,
    now: DateTime<Utc>,
) -> Result<(), RuntimeError> {
    let Batch {
        pass,
        mut next,
        scope,
        marks,
        last,
        ..
    } = batch;
    match outcome {
        Ok(detection) => {
            settle_found(rt, sys, &detection, now).await?;
            rt.index_since(before).await;
            trigger_since(rt, sys, before).await?;
            next.cursor = Some(last);
            // A statement the model gave no usable answer for is not covered: the next pass
            // starts from the first of them.
            next.unchecked += detection.unchecked.len() as u64;
            let first_unchecked = marks
                .iter()
                .filter(|m| detection.unchecked.contains(&m.id))
                .min()
                .copied();
            next.hold = match (next.hold, first_unchecked) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            next.checked += checked.len() as u64;
            next.model_calls += counter.used();
            next.contradictions += detection.contradictions.len() as u64;
            next.conflicts_opened += detection.opened.len() as u64;
            if next_batch(&scope, next.cursor, 1).is_empty() {
                next.status = RecheckStatus::Done;
                next.finished_at = Some(now);
            } else if next.calls_left() == 0 {
                next.status = RecheckStatus::StoppedAtCap;
                next.finished_at = Some(now);
            }
        }
        // A request past the ceiling was refused: nothing of this batch was written, so the
        // cursor stays and the pass says it stopped at its ceiling.
        Err(_) if counter.refused() => {
            next.model_calls += counter.used();
            next.status = RecheckStatus::StoppedAtCap;
            next.finished_at = Some(now);
        }
        Err(e) => return Err(e),
    }
    if !rt.advance_recheck(&pass, &next, now).await? {
        // Another process moved the pass on; its job carries it.
        return Ok(());
    }
    if next.status == RecheckStatus::Running {
        rt.enqueue_recheck(pass.id).await?;
    }
    Ok(())
}

/// What a save's settle does after detection, for the batch's findings: the claims they touch are
/// scored again and the packs they made stale are rebuilt. Nothing is written when the batch
/// found nothing (no commit, no scoring of claims that did not change).
///
/// Not done, unlike the save path's `settle_commits`: `close_withdrawn` and the sweep inside it.
/// The sweep offers every open conflict to every claim about the same subject, which is one
/// model call per claim and conflict (592 of 1,149 checks in the 0188 run), and nothing caps it.
/// A pass compares every statement with its candidates anyway, so a further side of a conflict is
/// found by detection itself; a withdrawn side is the erasure's own settle job's.
async fn settle_found(
    rt: &TenantRuntime,
    sys: &TenantCtx,
    detection: &Detection,
    now: DateTime<Utc>,
) -> Result<(), RuntimeError> {
    let Some(commit) = &detection.commit else {
        return Ok(());
    };
    let main = BranchName::main();
    let mut to_score: BTreeSet<ClaimId> = rt
        .beliefs
        .affected_by(sys, commit)
        .await?
        .into_iter()
        .collect();
    for (a, b) in &detection.contradictions {
        to_score.extend([*a, *b]);
    }
    let mut all: Vec<Commit> = vec![commit.clone()];
    if !to_score.is_empty() {
        let ids: Vec<ClaimId> = to_score.into_iter().collect();
        if let Some(scored) = rt.beliefs.recompute(sys, &main, &ids, now).await?.commit {
            all.push(scored);
        }
    }
    let rank = popularity_rank(rt, sys).await?;
    for commit in &all {
        let mut keys = rt.packs.stale_after(sys, commit).await?;
        keys.sort_by_key(|k| pack_rank(&rank, &k.target));
        // A pack the model cannot summarise is skipped (and logged); the rest still build.
        for key in keys {
            rt.packs.build_or_skip(sys, &key, now).await?;
        }
    }
    Ok(())
}
