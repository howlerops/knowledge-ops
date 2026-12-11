//! Epistemic conflict detection and resolution workflow.
//!
//! `detect` runs as the system and records contradictions between claims; `resolve` and
//! `open` act as a person and go through the graph's authorizer.

mod carry;
mod detect;
mod erase;
mod error;
pub mod recheck;
pub mod repin;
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

pub use detect::{Applied, DetectPlan, MAX_CONCURRENT_CHECKS, STRUCTURAL_HINT};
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

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Detection {
    /// Opened or extended by this call.
    pub conflicts: Vec<ConflictId>,
    /// Follow-up questions created.
    pub questions: Vec<QuestionId>,
    /// `(supporter, supported)` edges added.
    pub supports: Vec<(ClaimId, ClaimId)>,
    /// `(new claim, other claim)`: the contradictions recorded by this call (spec 0199). A pair
    /// that already had a `contradicts` edge, in any state of its conflict, is not listed.
    pub contradictions: Vec<(ClaimId, ClaimId)>,
    /// The conflicts this call opened, as opposed to extended or merged into another.
    pub opened: Vec<ConflictId>,
    /// Claims whose check got no usable answer from the model: they are not found clean, and a
    /// re-check pass looks at them again (spec 0199).
    pub unchecked: Vec<ClaimId>,
    pub commit: Option<Commit>,
}

tokio::task_local! {
    static AMBIENT: Arc<carry::Carry>;
}

/// The claims-by-subject memory of conflict detection (spec 0161), shared by every engine given
/// the same handle (spec 0165). Cheap to clone; clones are the same memory. Per tenant: nothing
/// of one tenant is used for another. At most [`ConflictKept::max_tenants`] tenants are kept; the
/// least recently used is dropped, and read again by its next run.
#[derive(Clone)]
pub struct ConflictKept {
    inner: Arc<carry::Carry>,
}

impl Default for ConflictKept {
    fn default() -> Self {
        Self::new()
    }
}

impl ConflictKept {
    /// Tenants kept at most by [`ConflictKept::new`].
    pub const DEFAULT_MAX_TENANTS: usize = carry::DEFAULT_MAX_TENANTS;

    pub fn new() -> Self {
        Self::with_max_tenants(Self::DEFAULT_MAX_TENANTS)
    }

    /// Keeps at most `max` tenants (at least one).
    pub fn with_max_tenants(max: usize) -> Self {
        Self {
            inner: Arc::new(carry::Carry::new(max)),
        }
    }

    /// The most tenants kept at once.
    pub fn max_tenants(&self) -> usize {
        self.inner.max_tenants()
    }

    /// Drops what is kept for `tenant`; a run that holds it now drops it instead of giving it
    /// back. Call it when the tenant's history is rewritten (a purge).
    pub fn forget_tenant(&self, tenant: TenantId) {
        self.inner.forget_tenant(tenant);
    }

    /// Tenants with a memory in place (one a running detection holds is not counted).
    pub fn tenants(&self) -> usize {
        self.inner.tenants()
    }

    /// Subjects with claims and claims kept for `tenant`, if it has a memory in place.
    pub fn sizes(&self, tenant: TenantId) -> Option<(usize, usize)> {
        self.inner.sizes(tenant)
    }

    /// Whether the memory of `tenant` (in place now) names `claim`. For tests.
    #[doc(hidden)]
    pub fn holds_claim(&self, tenant: TenantId, claim: ClaimId) -> bool {
        self.inner.holds_claim(tenant, claim)
    }

    /// Runs `future` so that every [`ConflictEngine`] used inside it (nested futures included,
    /// on the same task) that was made without [`ConflictEngine::with_kept`] keeps its memory
    /// here. For an engine another crate builds and the caller cannot hand a handle to (the
    /// ingest pipeline). Does not cross `tokio::spawn`: wrap the spawned future too.
    pub fn scope<F: std::future::Future>(
        &self,
        future: F,
    ) -> impl std::future::Future<Output = F::Output> {
        AMBIENT.scope(self.inner.clone(), future)
    }

    fn ambient() -> Option<Arc<carry::Carry>> {
        AMBIENT.try_with(Arc::clone).ok()
    }
}

pub struct ConflictEngine {
    graph: Graph,
    model: Arc<dyn ChatModel>,
    config: DetectConfig,
    index: Option<detect::NearIndex>,
    retries: sweep::Retries,
    per_claim_reads: bool,
    carry: Arc<carry::Carry>,
    /// Kept sets handed in with [`ConflictEngine::with_kept`]; they replace `carry`.
    shared: Option<ConflictKept>,
    per_subject_reads: bool,
    /// Most conflict checks in flight at once ([`MAX_CONCURRENT_CHECKS`] unless changed).
    check_concurrency: usize,
    /// The re-check pass this engine serves, if any (spec 0199).
    pass: Option<recheck::Scope>,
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
            carry: Arc::default(),
            shared: None,
            per_subject_reads: false,
            check_concurrency: MAX_CONCURRENT_CHECKS,
            pass: None,
        }
    }

    /// Most conflict checks of one run in flight at once (at least 1; default
    /// [`MAX_CONCURRENT_CHECKS`]). The model limiter bounds what reaches the provider. The
    /// results, their order, the logging and the number of calls do not depend on it; `1` is
    /// the one-call-at-a-time reference (spec 0176).
    #[must_use]
    pub fn with_check_concurrency(mut self, max: usize) -> Self {
        self.check_concurrency = max.max(1);
        self
    }

    /// The same engine asking `model` instead (spec 0199: the re-check pass counts its calls and
    /// stops at a ceiling by wrapping the tenant's model). Everything else is shared: the graph,
    /// the index, the kept sets and the settings. The bookkeeping of unusable replies
    /// (`sweep`) starts empty.
    #[must_use]
    pub fn with_model(&self, model: Arc<dyn ChatModel>) -> Self {
        Self {
            graph: self.graph.clone(),
            model,
            config: self.config.clone(),
            index: self.index.clone(),
            retries: sweep::Retries::default(),
            per_claim_reads: self.per_claim_reads,
            carry: self.carry.clone(),
            shared: self.shared.clone(),
            per_subject_reads: self.per_subject_reads,
            check_concurrency: self.check_concurrency,
            pass: None,
        }
    }

    /// The same engine for a batch of a re-check pass over `scope` (spec 0199): a pair with a
    /// statement the pass checks later is left to that check, so each pair is judged once.
    #[must_use]
    pub fn for_pass(mut self, scope: recheck::Scope) -> Self {
        self.pass = Some(scope);
        self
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
        if let Some(shared) = &self.shared {
            shared.forget_tenant(tenant);
        }
        if let Some(ambient) = ConflictKept::ambient() {
            ambient.forget_tenant(tenant);
        }
    }

    /// Keeps what the engine carries between runs in `kept`, which other engines (of the same
    /// runtime) share, instead of in a set of its own (spec 0165). Nothing of one tenant is used
    /// for another, and [`ConflictEngine::forget_tenant`] drops the tenant's part of `kept`.
    #[must_use]
    pub fn with_kept(mut self, kept: ConflictKept) -> Self {
        self.shared = Some(kept);
        self
    }

    /// The set a run uses: the one handed in, else the one the calling task runs inside (see
    /// [`ConflictKept::scope`]), else the engine's own. `None` when kept sets are off.
    fn carry(&self) -> Option<Arc<carry::Carry>> {
        if self.per_subject_reads {
            return None;
        }
        if let Some(shared) = &self.shared {
            return Some(shared.inner.clone());
        }
        Some(ConflictKept::ambient().unwrap_or_else(|| self.carry.clone()))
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
        let carry = self.carry();
        detect::detect(
            &self.graph,
            detect::Setup {
                model: &*self.model,
                config: &self.config,
                index: self.index.as_ref(),
                retries: &self.retries,
                per_claim_reads: self.per_claim_reads,
                carry: carry.as_deref(),
                max_checks: self.check_concurrency,
                postpone: self.pass,
            },
            ctx,
            branch,
            new_claims,
            now,
        )
        .await
    }

    /// The model phase of [`ConflictEngine::detect`] (spec 0192, ADR 0020): reads the head of
    /// `branch`, gathers the candidates, makes every model check and returns what it found. It
    /// writes nothing and holds nothing, so a caller may run it without the tenant's lane and
    /// write the result later with [`ConflictEngine::apply_detect`]. `ctx` must be a system ctx.
    pub async fn plan_detect(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        new_claims: &[ClaimId],
        now: DateTime<Utc>,
    ) -> Result<DetectPlan, ConflictError> {
        let carry = self.carry();
        detect::plan(
            &self.graph,
            self.setup(carry.as_deref()),
            ctx,
            branch,
            new_claims,
            now,
        )
        .await
    }

    /// The write phase for a plan from [`ConflictEngine::plan_detect`]: records the findings on
    /// the head of `branch` as it is now, in one commit pinned to it (none when there is nothing
    /// to record: then no head is read at all). [`Applied::Stale`] when a claim the findings
    /// name changed since the model saw it; nothing is written then and the caller plans again.
    /// The result of a plan that is still valid equals what `detect` would have recorded.
    pub async fn apply_detect(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        plan: &DetectPlan,
        now: DateTime<Utc>,
    ) -> Result<Applied, ConflictError> {
        let carry = self.carry();
        detect::apply(
            &self.graph,
            self.setup(carry.as_deref()),
            ctx,
            branch,
            plan,
            now,
        )
        .await
    }

    fn setup<'a>(&'a self, carry: Option<&'a carry::Carry>) -> detect::Setup<'a> {
        detect::Setup {
            model: &*self.model,
            config: &self.config,
            index: self.index.as_ref(),
            retries: &self.retries,
            per_claim_reads: self.per_claim_reads,
            carry,
            max_checks: self.check_concurrency,
            postpone: self.pass,
        }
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
        let carry = self.carry();
        sweep::sweep(
            &self.graph,
            detect::Setup {
                model: &*self.model,
                config: &self.config,
                index: self.index.as_ref(),
                retries: &self.retries,
                per_claim_reads: self.per_claim_reads,
                carry: carry.as_deref(),
                max_checks: self.check_concurrency,
                postpone: self.pass,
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
