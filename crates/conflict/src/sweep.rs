//! The settle-time sweep (spec 0063): every open conflict is offered, once, to the active
//! claims about its subject that are not in it, so that no side of a disagreement is left out
//! because the pairwise check missed it. Also the bookkeeping for unusable check replies.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use futures::{FutureExt, StreamExt};
use ko_graph::Graph;
use ko_kernel::{
    BranchName, Claim, ClaimId, Conflict, ConflictId, ConflictStatus, Label, LabelSet, Node,
    NodeId, Props, TenantCtx, TenantId, TypeName,
};
use ko_store::{Commit, Ref};
use uuid::Uuid;

use crate::detect::{self, Job, ModelReply, Run, Setup};
use crate::{ConflictError, Relation, eligible, structurally_contradict};

/// Node type of the internal marker that remembers which conflicts were swept for a claim.
pub const SWEEP_MARKER_TYPE: &str = "ConflictSweepMarker";

const SWEEP_JOB: &str = "conflict-sweep";

/// How many settle passes an unusable check reply is tried again in before it is given up.
pub const MAX_RECHECKS: u8 = 3;

/// What one sweep did.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sweep {
    /// Claims whose pairwise check had an unusable reply and was run again in this pass.
    pub rechecked: Vec<ClaimId>,
    /// Model calls the sweep itself made (one per claim and conflict).
    pub checks: usize,
    /// `(claim, conflict)`: claims that joined an open conflict through the sweep.
    pub joined: Vec<(ClaimId, ConflictId)>,
    /// The commits written (rechecks, then the sweep itself); empty when nothing changed.
    pub commits: Vec<Commit>,
}

#[derive(Default)]
struct State {
    /// Claims whose pairwise check was unusable, with the rechecks already used.
    pairwise: BTreeMap<(TenantId, ClaimId), u8>,
    /// Sweep checks with an unusable reply, with the attempts so far.
    sweep: BTreeMap<(TenantId, ClaimId, ConflictId), u8>,
}

/// In-memory bookkeeping of unusable check replies. A restart forgets it: the claim is then
/// no longer rechecked (the pairwise reply is not stored), while sweeps run again at most
/// [`MAX_RECHECKS`] more times.
#[derive(Default)]
pub(crate) struct Retries {
    state: Mutex<State>,
}

impl Retries {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The pairwise check of `claim` had an unusable reply: check it again next pass.
    pub(crate) fn unusable_pairwise(&self, tenant: TenantId, claim: ClaimId) {
        let mut s = self.lock();
        let tries = s.pairwise.entry((tenant, claim)).or_insert(0);
        if *tries >= MAX_RECHECKS {
            tracing::warn!(
                purpose = "conflict_check",
                claim = %claim,
                rechecks = MAX_RECHECKS,
                "conflict check reply unusable after every recheck; giving up on this claim"
            );
        }
    }

    pub(crate) fn usable_pairwise(&self, tenant: TenantId, claim: ClaimId) {
        self.lock().pairwise.remove(&(tenant, claim));
    }

    /// Claims to check again in this pass; each use counts as one of the [`MAX_RECHECKS`].
    fn take_due_pairwise(&self, tenant: TenantId) -> Vec<ClaimId> {
        let mut s = self.lock();
        let mut due = Vec::new();
        for ((t, claim), tries) in s.pairwise.iter_mut() {
            if *t == tenant && *tries < MAX_RECHECKS {
                *tries += 1;
                due.push(*claim);
            }
        }
        due
    }

    fn sweep_exhausted(&self, tenant: TenantId, claim: ClaimId, conflict: ConflictId) -> bool {
        self.lock()
            .sweep
            .get(&(tenant, claim, conflict))
            .is_some_and(|n| *n >= MAX_RECHECKS)
    }

    fn sweep_unusable(&self, tenant: TenantId, claim: ClaimId, conflict: ConflictId) {
        let mut s = self.lock();
        let tries = s.sweep.entry((tenant, claim, conflict)).or_insert(0);
        *tries += 1;
        if *tries >= MAX_RECHECKS {
            tracing::warn!(
                purpose = "conflict_check",
                phase = "sweep",
                claim = %claim,
                conflict = %conflict,
                passes = MAX_RECHECKS,
                "sweep check reply unusable in every pass; giving up on this claim"
            );
        }
    }

    fn sweep_usable(&self, tenant: TenantId, claim: ClaimId, conflict: ConflictId) {
        self.lock().sweep.remove(&(tenant, claim, conflict));
    }
}

fn marker_id(claim: ClaimId) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(&claim.as_uuid(), b"ko-conflict/sweep-marker"))
}

/// The conflicts already swept for `claim`, as stored in its marker.
async fn swept_of(run: &Run<'_>, claim: ClaimId) -> Result<BTreeSet<String>, ConflictError> {
    let node = run
        .store
        .get_node(run.ctx, &run.at, marker_id(claim))
        .await?;
    Ok(node
        .and_then(|n| n.props.get("swept").cloned())
        .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
        .unwrap_or_default()
        .into_iter()
        .collect())
}

fn marker(claim: ClaimId, swept: &BTreeSet<String>) -> Result<Node, ConflictError> {
    let mut props = Props::new();
    props.insert("claim".to_owned(), serde_json::json!(claim.to_string()));
    props.insert(
        "swept".to_owned(),
        serde_json::json!(swept.iter().collect::<Vec<_>>()),
    );
    Ok(Node {
        id: marker_id(claim),
        ty: TypeName::new(SWEEP_MARKER_TYPE),
        props,
        labels: LabelSet::from_labels([Label::new("internal")?]),
        scopes: BTreeSet::new(),
    })
}

struct SweepJob {
    job: Job,
    conflict: ConflictId,
}

pub(crate) async fn sweep(
    graph: &Graph,
    setup: Setup<'_>,
    ctx: &TenantCtx,
    branch: &BranchName,
    now: DateTime<Utc>,
) -> Result<Sweep, ConflictError> {
    let Setup {
        model,
        config,
        index,
        retries,
        per_claim_reads,
        carry,
        max_checks,
        postpone,
    } = setup;
    let store = graph.system_store(ctx)?;
    let tenant = ctx.tenant();
    let mut out = Sweep::default();

    // Claims whose pairwise check was unusable are checked again first, as new claims.
    let due = retries.take_due_pairwise(tenant);
    if !due.is_empty() {
        let again = detect::detect(
            graph,
            Setup {
                model,
                config,
                index,
                retries,
                per_claim_reads,
                carry,
                max_checks,
                postpone,
            },
            ctx,
            branch,
            &due,
            now,
        )
        .await?;
        out.commits.extend(again.commit);
        out.rechecked = due;
    }

    let head = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
    let mut run = Run::load(&*store, ctx, Ref::Commit(head.clone()), now).await?;
    run.only_per_claim = per_claim_reads;
    run.attach(carry).await?;
    let judged_by_model = config.use_model && config.neighbours > 0;

    // The open conflicts, read by `status`; nothing else of the conflict type is read.
    run.ensure_open_conflicts().await?;
    let mut open: Vec<Conflict> = run
        .conflicts
        .values()
        .map(|r| r.value.clone())
        .filter(|c| matches!(c.status, ConflictStatus::Open | ConflictStatus::InReview))
        .collect();
    open.sort_by_key(|c| (c.opened_at, c.id));

    let mut markers: BTreeMap<ClaimId, BTreeSet<String>> = BTreeMap::new();
    let mut touched: BTreeSet<ClaimId> = BTreeSet::new();
    let mut jobs: Vec<SweepJob> = Vec::new();
    for conflict in &open {
        run.ensure_claims(&conflict.claims).await?;
        let sides: Vec<Claim> = conflict
            .claims
            .iter()
            .filter_map(|id| run.claims.get(id).map(|r| r.value.clone()))
            .collect();
        let Some(oldest) = sides.iter().map(|c| c.asserted_at).min() else {
            continue;
        };
        let subjects: BTreeSet<NodeId> = sides.iter().map(|c| c.subject).collect();
        let members: Vec<&Claim> = sides.iter().filter(|c| eligible(c)).collect();
        if members.is_empty() {
            continue;
        }
        // The claims about the sides' subjects, one read by `subject` each (id order, as a
        // listing of every claim gave them).
        let mut outside_ids: Vec<ClaimId> = Vec::new();
        for subject in &subjects {
            outside_ids.extend(run.claims_about(*subject).await?);
        }
        outside_ids.sort();
        outside_ids.dedup();
        let outside: Vec<Claim> = outside_ids
            .iter()
            .filter_map(|id| run.claims.get(id))
            .map(|r| &r.value)
            .filter(|c| {
                eligible(c)
                    && subjects.contains(&c.subject)
                    && !conflict.claims.contains(&c.id)
                    && c.asserted_at >= oldest
            })
            .cloned()
            .collect();
        for claim in outside {
            if retries.sweep_exhausted(tenant, claim.id, conflict.id) {
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(slot) = markers.entry(claim.id) {
                slot.insert(swept_of(&run, claim.id).await?);
            }
            if markers
                .get(&claim.id)
                .is_some_and(|s| s.contains(&conflict.id.to_string()))
            {
                continue;
            }
            let shown: Vec<&Claim> = members
                .iter()
                .copied()
                .take(config.neighbours.max(1))
                .collect();
            if !judged_by_model {
                // Offline or model-less: the structural rule is the verdict.
                for side in &shown {
                    if structurally_contradict(&claim, side) {
                        run.record_contradiction(claim.id, side.id).await?;
                    }
                }
                if let Some(s) = markers.get_mut(&claim.id) {
                    s.insert(conflict.id.to_string());
                    touched.insert(claim.id);
                }
                continue;
            }
            jobs.push(SweepJob {
                job: Job {
                    claim: claim.id,
                    candidates: shown.iter().map(|c| c.id).collect(),
                    request: detect::check_request(&claim, &shown),
                },
                conflict: conflict.id,
            });
        }
    }
    out.checks = jobs.len();

    let calls: Vec<BoxFuture<'_, Result<Option<ModelReply>, ConflictError>>> = jobs
        .iter()
        .map(|j| detect::judge(model, j.job.request.clone()).boxed())
        .collect();
    let verdicts: Vec<Result<Option<ModelReply>, ConflictError>> = futures::stream::iter(calls)
        .buffered(max_checks.max(1))
        .collect()
        .await;

    let before: BTreeSet<(ClaimId, ConflictId)> = open
        .iter()
        .flat_map(|c| c.claims.iter().map(|id| (*id, c.id)))
        .collect();
    let mut contradictions: Vec<(ClaimId, ClaimId)> = Vec::new();
    for (sj, verdict) in jobs.iter().zip(verdicts) {
        let (claim, conflict) = (sj.job.claim, sj.conflict);
        let reply = verdict?;
        detect::log_check(claim, Some(conflict), &sj.job.candidates, reply.as_ref());
        let Some(reply) = reply else {
            retries.sweep_unusable(tenant, claim, conflict);
            continue;
        };
        retries.sweep_usable(tenant, claim, conflict);
        for r in reply.results {
            if r.relation != Relation::Contradicts {
                continue;
            }
            let Some(side) = usize::try_from(r.index)
                .ok()
                .and_then(|i| sj.job.candidates.get(i))
            else {
                continue;
            };
            contradictions.push((claim, *side));
        }
        if let Some(s) = markers.get_mut(&claim) {
            s.insert(conflict.to_string());
            touched.insert(claim);
        }
    }
    // Sides about other, unconnected subjects need the second check (spec 0188).
    detect::vouch_cross_subject(&mut run, model, &contradictions, max_checks).await?;
    for (claim, side) in &contradictions {
        run.record_contradiction(*claim, *side).await?;
    }
    for claim in &touched {
        if let Some(swept) = markers.get(claim) {
            run.changes.put_node(marker(*claim, swept)?);
        }
    }
    for claim in &touched {
        run.ensure_conflicts_of(*claim).await?;
        if let Some(cid) = run.open_conflict_of(*claim)
            && !before.contains(&(*claim, cid))
        {
            out.joined.push((*claim, cid));
        }
    }

    let message = format!(
        "sweep {} open conflict(s) for sides left out ({} check(s))",
        open.len(),
        out.checks
    );
    run.release(carry);
    let detection = run.finish(branch, &head, SWEEP_JOB, message).await?;
    out.commits.extend(detection.commit);
    Ok(out)
}
