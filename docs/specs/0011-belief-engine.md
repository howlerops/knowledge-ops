# 0011: Belief engine (evidence from the graph)

- **Wave:** 3
- **Crate:** `ko-belief` (module `engine`; the pure `score`/`reliability`/`config` modules from 0007 stay unchanged)
- **Depends on:** 0007, 0008 (graph), 0009 (ontology)
- **Plan reference:** `docs/PLAN.md` section 4.5

## Goal

Keeps every claim's stored belief equal to the deterministic score of its evidence in the
graph, and maintains per-person reliability from conflict resolutions.

## Files you own

- `crates/belief/src/engine.rs`, `crates/belief/src/lib.rs` (re-exports only),
  `crates/belief/Cargo.toml`, `crates/belief/tests/engine_*.rs`, `crates/belief/AGENTS.md`

Dependencies to add: `ko-store`, `ko-graph`, `ko-ontology`, `async-trait`, `tokio`, `serde_json`.

## Public API (contract)

```rust
pub const RELIABILITY_TYPE: &str = "Reliability";   // internal node type
pub const LABEL_INTERNAL: &str = "internal";        // no role is ever cleared for this label

pub struct BeliefEngine { /* Graph, BeliefConfig */ }
impl BeliefEngine {
    pub fn new(graph: Graph, config: BeliefConfig) -> Self;
    /// Gathers the evidence for one claim at `at`. `ctx` must be a system ctx.
    pub async fn evidence_for(&self, ctx: &TenantCtx, at: &Ref, claim: ClaimId)
        -> Result<ClaimEvidence, BeliefError>;
    /// Rescores the claims and writes changed beliefs in one commit on `branch`.
    /// Returns every (claim, score) computed; `None` commit when nothing changed.
    pub async fn recompute(&self, ctx: &TenantCtx, branch: &BranchName, claims: &[ClaimId],
                           now: DateTime<Utc>) -> Result<Recomputed, BeliefError>;
    /// Claims whose belief may have changed because of `commit`: claims it touched, plus
    /// claims linked to those by `supports`/`contradicts`, plus claims named in conflicts it
    /// touched. Sorted, deduplicated.
    pub async fn affected_by(&self, ctx: &TenantCtx, commit: &Commit) -> Result<Vec<ClaimId>, BeliefError>;
    /// Reliability of a person for claims about nodes of type `area`.
    pub async fn reliability(&self, ctx: &TenantCtx, at: &Ref, person: PersonId, area: &str)
        -> Result<Reliability, BeliefError>;
    /// Applies a resolved conflict to the reliability of the people who asserted its claims.
    /// Idempotent per conflict.
    pub async fn learn_from_resolution(&self, ctx: &TenantCtx, branch: &BranchName,
                                       conflict: ConflictId, now: DateTime<Utc>)
        -> Result<Option<Commit>, BeliefError>;
}
pub struct Recomputed { pub scores: Vec<(ClaimId, Score)>, pub commit: Option<Commit> }

#[derive(Debug, thiserror::Error)]
pub enum BeliefError { Graph(#[from] GraphError), Store(#[from] StoreError),
                       Kernel(#[from] KernelError), UnknownClaim(ClaimId),
                       UnknownConflict(ConflictId) }
```

## Behaviour

1. All methods use `Graph::system_store(ctx)`; a non-system ctx fails with
   `Graph(NotSystem)`.
2. **Assertions.** One per Source reached by a `derived_from` edge from the claim:
   - `source_kind` = the source's kind; `at` = its `captured_at`;
   - `origin` = the id of a Document the source is `derived_from`, else the source's
     `author` person id, else the source id;
   - `reliability` = `reliability(author, area).mean()` when the source has an author, else
     0.5, where `area` is the type name of the claim's subject node (`"unknown"` if the
     subject node is missing).
   A source whose content is `Shredded` still counts (the claim's provenance stands) unless
   the claim itself is `Retracted`.
3. **Links.** `supports`: active claims with a `supports` edge to this claim. `contradicts`:
   active claims joined to this one by a `contradicts` edge in either direction. Each
   `Linked.belief` is that claim's stored belief; `origin` is computed as for the linked
   claim's first assertion (sorted by source id), `""` if it has none.
4. **Resolution.** If a `Resolved` Conflict lists this claim: `Won` when it is the winner,
   `Lost` when another claim is the winner, nothing when the winner is `None`. With several
   resolved conflicts, the most recent resolution decides.
5. **Half-life** = the ontology `TypeDef.half_life_days` of the subject's type when defined,
   else `None`.
6. **`recompute`** scores each claim with `ko_belief::score`, writes only claims whose
   `belief.value()` changed by more than `1e-9`, in one commit with
   `Cause::System { job: "belief" }`. Claims with status other than `Active` are skipped.
   An unknown claim id is `UnknownClaim`. Scoring within one call uses the beliefs stored
   before the call (one pass, no iteration to a fixed point).
7. **Reliability storage.** One node of type `Reliability` per (person, area) with props
   `person`, `area`, `alpha`, `beta`, `applied_conflicts` (sorted conflict ids), a
   deterministic id (UUID v5 of `"reliability:<person>:<area>"`), carrying label `internal`.
   Missing node means `Reliability::UNKNOWN`.
8. **`learn_from_resolution`**: for a `Resolved` conflict with a winner, each person who
   authored a source of the winning claim observes `Won`, each who authored a source of a
   losing claim observes `Lost`, in the area of that claim's subject type. A conflict id
   already in `applied_conflicts` is not applied again. Returns `None` when nothing changed
   (no winner, no authors, or already applied). An unknown or unresolved conflict is
   `UnknownConflict`.
9. Because `Reliability` nodes carry `internal`, no non-system view can read them
   (test this through `Graph::view`).
10. `recompute` twice in a row with no graph change makes no second commit.

## Acceptance tests

In `crates/belief/tests/engine_*.rs` (on `MemoryStore`, graph bootstrapped with
`Graph::bootstrap`):

- `engine_requires_system_ctx` (1)
- `engine_evidence_assertions_origin_and_reliability` (2)
- `engine_evidence_links_and_resolution` (3, 4)
- `engine_half_life_from_ontology` (5)
- `engine_recompute_writes_only_changes_and_is_idempotent` (6, 10)
- `engine_affected_by_commit`
- `engine_reliability_learned_once_per_conflict` (7, 8)
- `engine_reliability_hidden_from_people` (9)
- `engine_two_independent_sources_beat_one_repeated` (end to end with real scoring)

## Out of scope

Deciding which claims support or contradict each other (0012), scheduling recomputation.
