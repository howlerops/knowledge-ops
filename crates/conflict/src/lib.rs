//! Epistemic conflict detection and resolution workflow.
//!
//! `detect` runs as the system and records contradictions between claims; `resolve` and
//! `open` act as a person and go through the graph's authorizer.

mod carry;
mod detect;
mod erase;
mod error;
mod resolve;
mod sweep;
mod withdraw;

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_graph::{Graph, View};
use ko_index::EmbeddingIndex;
use ko_kernel::{
    BranchName, Claim, ClaimId, ClaimKind, ClaimStatus, Conflict, ConflictId, ConflictStatus,
    QuestionId, Record, TenantCtx, TenantId,
};
use ko_models::{ChatModel, Embedder};
use ko_policy::Authorized;
use ko_store::Commit;
use serde::{Deserialize, Serialize};

pub use detect::{MAX_CONCURRENT_CHECKS, STRUCTURAL_HINT};
pub use erase::NoteErasure;
pub use error::ConflictError;
pub use sweep::{MAX_RECHECKS, SWEEP_MARKER_TYPE, Sweep};
pub use withdraw::{CLOSED_REASON_PROP, Withdrawn};

/// Why a conflict was closed because claims on its sides were retracted.
pub const WITHDRAWN_REASON: &str = "a side was withdrawn";

/// How a model judges a candidate against a new claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Relation {
    Contradicts,
    Supports,
    Unrelated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectConfig {
    /// Candidates sent to the model per new claim, gathered from the same subject, linked
    /// subjects, statements that name the subject, lexical neighbours and (when an index is
    /// supplied) nearest-by-meaning claims.
    pub neighbours: usize,
    /// `false` = structural detection only.
    pub use_model: bool,
}

impl Default for DetectConfig {
    fn default() -> Self {
        Self {
            neighbours: 12,
            use_model: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    /// Opened or extended by this call.
    pub conflicts: Vec<ConflictId>,
    /// Follow-up questions created.
    pub questions: Vec<QuestionId>,
    /// `(supporter, supported)` edges added.
    pub supports: Vec<(ClaimId, ClaimId)>,
    pub commit: Option<Commit>,
}

pub struct ConflictEngine {
    graph: Graph,
    model: Arc<dyn ChatModel>,
    config: DetectConfig,
    index: Option<detect::NearIndex>,
    retries: sweep::Retries,
    per_claim_reads: bool,
    carry: carry::Carry,
    per_subject_reads: bool,
}

impl ConflictEngine {
    pub fn new(graph: Graph, model: Arc<dyn ChatModel>, config: DetectConfig) -> Self {
        Self {
            graph,
            model,
            config,
            index: None,
            retries: sweep::Retries::default(),
            per_claim_reads: false,
            carry: carry::Carry::default(),
            per_subject_reads: false,
        }
    }

    /// Also draws candidates from the claims nearest in meaning to each new claim. Use the
    /// index the `Indexer` fills (claim statements embedded with the same embedder).
    pub fn with_index(
        mut self,
        index: Arc<dyn EmbeddingIndex>,
        embedder: Arc<dyn Embedder>,
    ) -> Self {
        self.index = Some((index, embedder));
        self
    }

    /// Reads the conflicts naming each claim one claim at a time, as before spec 0156, instead
    /// of from the open conflicts read once. The results are the same; only the number of reads
    /// differs. For tests that compare the two paths.
    #[doc(hidden)]
    #[must_use]
    pub fn with_per_claim_conflict_reads(mut self) -> Self {
        self.per_claim_reads = true;
        self
    }

    /// Reads the claims about every linked subject in every run, as before spec 0161, instead of
    /// from the ids kept between runs. The results are the same; only the number of reads
    /// differs. For tests that compare the two paths.
    #[doc(hidden)]
    #[must_use]
    pub fn with_per_subject_claim_reads(mut self) -> Self {
        self.per_subject_reads = true;
        self
    }

    /// Drops what the engine keeps for `tenant` between runs (the ids of the claims of the
    /// subjects it has read). Call it when the tenant's data is purged; it is read again by
    /// the next run.
    pub fn forget_tenant(&self, tenant: TenantId) {
        self.carry.forget_tenant(tenant);
    }

    fn carry(&self) -> Option<&carry::Carry> {
        (!self.per_subject_reads).then_some(&self.carry)
    }

    /// Compares each new claim with existing active claims on `branch` and records what it
    /// finds in one commit. `ctx` must be a system ctx.
    pub async fn detect(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        new_claims: &[ClaimId],
        now: DateTime<Utc>,
    ) -> Result<Detection, ConflictError> {
        detect::detect(
            &self.graph,
            detect::Setup {
                model: &*self.model,
                config: &self.config,
                index: self.index.as_ref(),
                retries: &self.retries,
                per_claim_reads: self.per_claim_reads,
                carry: self.carry(),
            },
            ctx,
            branch,
            new_claims,
            now,
        )
        .await
    }

    /// Closes conflicts whose claims were retracted (erasure, correction). Run it as the
    /// system after claims were retracted; `ctx` must be a system ctx.
    ///
    /// An open conflict left with fewer than two living sides becomes `Dismissed` with the
    /// node prop `closed_reason` = [`WITHDRAWN_REASON`] and no resolution (nobody decided),
    /// and its still-open follow-up question is `Dropped`. One with two or more living sides
    /// stays open, without the retracted claim. One commit, or none when nothing changed.
    pub async fn close_withdrawn(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        now: DateTime<Utc>,
    ) -> Result<Withdrawn, ConflictError> {
        let mut out = withdraw::close_withdrawn(&self.graph, ctx, branch, now).await?;
        // The settle-time net: every open conflict is offered to the claims about its
        // subject that are not in it. Best effort: a failing model must not undo or hide the
        // withdrawal above, and the next settle pass tries again.
        match self.sweep(ctx, branch, now).await {
            Ok(sweep) => {
                if out.commit.is_none() {
                    out.commit = sweep.commits.last().cloned();
                }
                out.sweep = sweep;
            }
            Err(error) => {
                tracing::warn!(%error, "conflict sweep failed; it runs again in the next settle pass");
            }
        }
        Ok(out)
    }

    /// The settle-time sweep (spec 0063), run as the system after the pairwise checks.
    ///
    /// Claims whose pairwise check had an unusable reply are checked again first (at most
    /// [`MAX_RECHECKS`] passes). Then, for every open conflict, each active fact claim about
    /// the same subject as the conflict's claims that is not in it, and was asserted at or
    /// after the conflict's oldest claim, is compared once against the conflict's claims
    /// (one model call per claim and conflict, at most [`MAX_CONCURRENT_CHECKS`] at a time). A
    /// contradiction joins the claim to that conflict; it never opens a second one. That the
    /// sweep ran for a claim and conflict is stored in an internal node
    /// ([`SWEEP_MARKER_TYPE`]), so a pass with nothing new makes no model call.
    /// [`ConflictEngine::close_withdrawn`] runs it; `ctx` must be a system ctx.
    pub async fn sweep(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        now: DateTime<Utc>,
    ) -> Result<Sweep, ConflictError> {
        sweep::sweep(
            &self.graph,
            detect::Setup {
                model: &*self.model,
                config: &self.config,
                index: self.index.as_ref(),
                retries: &self.retries,
                per_claim_reads: self.per_claim_reads,
                carry: self.carry(),
            },
            ctx,
            branch,
            now,
        )
        .await
    }

    /// Resolves a conflict as `ctx`'s principal. `winner: None` means "both stand"
    /// (dismissed as not a real contradiction).
    pub async fn resolve(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        conflict: ConflictId,
        winner: Option<ClaimId>,
        note: &str,
        now: DateTime<Utc>,
    ) -> Result<Commit, ConflictError> {
        resolve::resolve(&self.graph, ctx, branch, conflict, winner, note, now).await
    }

    /// Open conflicts the view's principal may read, oldest first.
    pub async fn open(
        &self,
        view: &View,
    ) -> Result<Vec<Authorized<Record<Conflict>>>, ConflictError> {
        let mut out: Vec<_> = view
            .records::<Conflict>()
            .await?
            .into_iter()
            .filter(|c| {
                matches!(
                    c.value.status,
                    ConflictStatus::Open | ConflictStatus::InReview
                )
            })
            .collect();
        out.sort_by_key(|c| (c.value.opened_at, c.value.id));
        Ok(out)
    }
}

fn eligible(c: &Claim) -> bool {
    c.status == ClaimStatus::Active && c.kind == ClaimKind::Fact
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

/// The structural rule: both eligible (active facts), same subject and predicate (trimmed,
/// case-insensitive), different objects.
pub fn structurally_contradict(a: &Claim, b: &Claim) -> bool {
    eligible(a)
        && eligible(b)
        && a.subject == b.subject
        && norm(&a.predicate) == norm(&b.predicate)
        && a.object != b.object
}
