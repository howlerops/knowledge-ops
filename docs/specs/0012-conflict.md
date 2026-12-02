# 0012: Epistemic conflicts: detection, follow-up questions, resolution

- **Wave:** 3
- **Crate:** `ko-conflict`
- **Depends on:** 0006 (models), 0008 (graph)
- **Plan reference:** `docs/PLAN.md` sections 2 (Conflicts), 4.4, 5.1

## Goal

When newly captured claims disagree with what is already believed, both are kept, the
disagreement becomes a `Conflict` with an owner, and a follow-up `Question` is put on the
interview agenda for that owner. Resolving the conflict records the outcome on the claims.

## Files you own

- `crates/conflict/**`

Dependencies: `ko-kernel`, `ko-store`, `ko-policy`, `ko-models`, `ko-graph`, `serde`,
`serde_json`, `thiserror`, `chrono`, `async-trait`, `tokio`, `uuid` (workspace).

## Public API (contract)

```rust
pub enum Relation { Contradicts, Supports, Unrelated }

pub struct DetectConfig {
    pub neighbours: usize,          // 8: lexical neighbours sent to the model per new claim
    pub use_model: bool,            // true; false = structural detection only
}
impl Default for DetectConfig;

pub struct Detection {
    pub conflicts: Vec<ConflictId>,           // opened or extended by this call
    pub questions: Vec<QuestionId>,           // follow-up questions created
    pub supports: Vec<(ClaimId, ClaimId)>,    // (supporter, supported) edges added
    pub commit: Option<Commit>,
}

pub struct ConflictEngine { /* Graph, Arc<dyn ChatModel>, DetectConfig */ }
impl ConflictEngine {
    pub fn new(graph: Graph, model: Arc<dyn ChatModel>, config: DetectConfig) -> Self;

    /// Compares each new claim with existing active claims on `branch` and records what it
    /// finds in one commit. `ctx` must be a system ctx.
    pub async fn detect(&self, ctx: &TenantCtx, branch: &BranchName, new_claims: &[ClaimId],
                        now: DateTime<Utc>) -> Result<Detection, ConflictError>;

    /// Resolves a conflict as `ctx`'s principal. `winner: None` means "both stand"
    /// (dismissed as not a real contradiction).
    pub async fn resolve(&self, ctx: &TenantCtx, branch: &BranchName, conflict: ConflictId,
                         winner: Option<ClaimId>, note: &str, now: DateTime<Utc>)
        -> Result<Commit, ConflictError>;

    /// Open conflicts the view's principal may read, oldest first.
    pub async fn open(&self, view: &View) -> Result<Vec<Authorized<Record<Conflict>>>, ConflictError>;
}

/// The structural rule, exposed for tests and reuse.
pub fn structurally_contradict(a: &Claim, b: &Claim) -> bool;

#[derive(Debug, thiserror::Error)]
pub enum ConflictError { Graph(#[from] GraphError), Store(#[from] StoreError),
                         Model(#[from] ModelError), Kernel(#[from] KernelError),
                         UnknownConflict(ConflictId), NotInConflict(ClaimId),
                         AlreadyResolved(ConflictId), NotOwner }
```

## Behaviour

1. **Eligibility.** Only claims with `status == Active` and `kind == Fact` take part.
   Perceptions are attributed opinions and never conflict.
2. **Structural rule.** `structurally_contradict(a, b)` is true when both are eligible, have
   the same `subject` and the same `predicate` (compared trimmed and case-insensitively),
   and different `object`s. Structural contradictions need no model call.
3. **Model check.** When `use_model`, for each new claim take up to `neighbours` other
   eligible claims: first those with the same subject (not already structurally decided),
   then lexical search hits on the claim's `statement` restricted to type `Claim`. Send one
   `ChatRequest` per new claim with `Purpose::ConflictCheck` and a JSON schema for
   `{ results: [{ index: integer, relation: "contradicts"|"supports"|"unrelated",
   explanation: string }] }`, listing the new statement and the numbered candidates.
   Indexes outside the candidate list are ignored. A model error fails the call (nothing
   written).
4. **Recording a contradiction** between new claim N and existing claim E:
   - add a `contradicts` edge N -> E unless one already exists in either direction;
   - if an `Open` or `InReview` Conflict already lists E, add N to it; otherwise create a
     Conflict `{ claims: [E, N], status: Open, summary, opened_at: now }`;
   - Conflict labels = union of its claims' labels; scopes = union of its claims' scopes;
   - owner = the Person the subject node is `owned_by`, when that edge exists; else none;
   - when a Conflict is created, also create one `Question` `{ status: Open, priority: 1.0,
     target: subject }` with a `spawned_by` edge to the Conflict, the same labels and scopes,
     and deterministic text: `Two statements about "<subject title>" disagree: (1)
     "<E.statement>" (2) "<N.statement>". Which is correct, or are both true in different
     situations?` where the subject title is the subject node's `name`, `title` or
     `display_name` prop, else its type name.
5. **Recording support:** a `supports` edge N -> E unless present.
6. Two new claims in the same call are also compared with each other (structurally).
7. `detect` writes one commit with `Cause::System { job: "conflict-detect" }`, or none when
   nothing was found. It is idempotent: running it again for the same claims adds nothing.
8. **`resolve`** requires `Action::ResolveConflict` on the Conflict for `ctx`'s principal.
   If the conflict has an owner, the principal must be that owner or hold role `admin`,
   else `NotOwner`. Effects, in one commit with `Cause::Human`:
   - Conflict `status` = `Resolved` (winner given) or `Dismissed` (winner `None`), with
     `resolution { winner, note, resolved_by, at: now }`;
   - with a winner: every other claim in the conflict gets `status = Superseded` and a
     `supersedes` edge from the winner;
   - Questions `spawned_by` the conflict that are `Open` or `Asked` become `Answered`.
   A winner not in the conflict is `NotInConflict`; resolving twice is `AlreadyResolved`.
9. `open` returns only conflicts readable through the view (so labels and private scopes
   apply), with status `Open` or `InReview`.

## Acceptance tests

In `crates/conflict/tests/` (on `MemoryStore`, `MockChat`):

- `structural_rule_cases` (1, 2)
- `detect_structural_creates_conflict_question_and_edge` (2, 4)
- `detect_model_contradiction_and_support` (3, 4, 5; inspects the request)
- `detect_ignores_perceptions_and_inactive` (1)
- `detect_extends_existing_open_conflict` (4)
- `detect_between_new_claims` (6)
- `detect_idempotent_and_no_commit_when_clean` (7)
- `detect_model_error_writes_nothing` (3)
- `conflict_inherits_labels_and_scopes_and_owner` (4)
- `resolve_supersedes_losers_and_answers_question` (8)
- `resolve_dismiss_keeps_both` (8)
- `resolve_requires_permission_and_owner` (8)
- `resolve_errors` (8)
- `open_respects_view` (9)

## Out of scope

Belief recomputation (the caller runs the belief engine after `detect`/`resolve`),
scheduling the follow-up interview, structural merge conflicts between branches.
