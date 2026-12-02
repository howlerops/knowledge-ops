# 0007: Belief scoring (pure functions)

- **Wave:** 1
- **Crate:** `ko-belief`
- **Depends on:** 0001
- **Plan reference:** `docs/PLAN.md` section 4.5

## Goal

The deterministic function that turns the evidence for a claim into a belief, and the update
rule for a person's reliability. Pure computation on plain inputs: no storage, no async, no
clock (callers pass `now`). A later spec adds the engine that gathers evidence from the store.

## Files you own

- `crates/belief/**` (only the modules named here: `score`, `reliability`, `config`)

Dependencies: `ko-kernel`, `serde`, `chrono`, `thiserror` (workspace).

## Public API (contract)

```rust
pub struct BeliefConfig {
    pub prior_interview_turn: f64,   // 0.70  probability that a claim from this kind of source is true
    pub prior_document_chunk: f64,   // 0.75
    pub prior_message: f64,          // 0.55
    pub prior_issue: f64,            // 0.80
    pub prior_pull_request: f64,     // 0.80
    pub prior_upload: f64,           // 0.65
    pub prior_agent_note: f64,       // 0.55
    pub prior_other: f64,            // 0.55
    pub same_origin_discount: f64,   // 0.25
    pub support_weight: f64,         // 1.0
    pub contradict_weight: f64,      // 1.5
    pub resolution_weight: f64,      // 6.0
    pub default_half_life_days: f64, // 365.0
}
impl Default for BeliefConfig;   // the values above
impl BeliefConfig { pub fn prior_for(&self, kind: &SourceKind) -> f64; }

/// One assertion of the claim by one source.
pub struct Assertion {
    pub source_kind: SourceKind,
    pub origin: String,          // independence key: a person id or a document lineage id
    pub reliability: f64,        // asserter's reliability in this area, 0..1; 0.5 = unknown
    pub at: DateTime<Utc>,
}
/// Another claim linked by `supports` or `contradicts`.
pub struct Linked { pub belief: LogOdds, pub origin: String }

pub enum ResolutionOutcome { Won, Lost }

pub struct ClaimEvidence {
    pub assertions: Vec<Assertion>,
    pub supports: Vec<Linked>,
    pub contradicts: Vec<Linked>,
    pub resolution: Option<ResolutionOutcome>,
    pub half_life_days: Option<f64>,   // None -> config default
}

/// The breakdown, for audit and UI.
pub struct Score {
    pub belief: LogOdds,
    pub from_assertions: f64,
    pub from_supports: f64,
    pub from_contradictions: f64,   // <= 0
    pub from_resolution: f64,
}
pub fn score(config: &BeliefConfig, evidence: &ClaimEvidence, now: DateTime<Utc>) -> Score;

/// Beta-distributed reliability of a person in one ontology area.
#[derive(Copy)] pub struct Reliability { pub alpha: f64, pub beta: f64 }
impl Reliability {
    pub const UNKNOWN: Reliability;            // alpha 1, beta 1
    pub fn mean(&self) -> f64;                 // alpha / (alpha + beta)
    pub fn observe(self, outcome: ResolutionOutcome) -> Reliability;  // Won: alpha+1, Lost: beta+1
}
```

All public structs derive `Debug, Clone, PartialEq, Serialize, Deserialize`.

## Behaviour

Let `logit(p) = ln(p / (1 - p))` with `p` clamped to `[0.01, 0.99]`.

1. **Assertion evidence.** `e = logit(prior_for(kind)) + logit(clamp(reliability, 0.05, 0.95))`.
   So reliability 0.5 adds nothing.
2. **Decay.** `decay = 0.5 ^ (age_days / half_life)` where `age_days` is `max(0, now - at)` in
   fractional days. Decayed evidence `d = e * decay`.
3. **Non-independent sources.** Group assertions by `origin`. Within a group, sort by `d`
   descending (ties by `at` ascending); the k-th (0-based) contributes
   `d * same_origin_discount^k`. `from_assertions` is the sum over all groups. If a group's
   values are negative the same rule applies with sorting by `|d|` descending.
4. **Supports.** Each linked claim contributes
   `support_weight * max(0, 2 * p - 1)` where `p` is its probability; multiplied by
   `same_origin_discount` if its `origin` equals the origin of any assertion.
   `from_supports` is the sum.
5. **Contradictions.** Same formula with `contradict_weight`, subtracted.
   `from_contradictions` is the (non-positive) sum.
6. **Resolution.** `Won` gives `+resolution_weight`, `Lost` gives `-resolution_weight`,
   `None` gives 0. Not decayed.
7. `belief = LogOdds::new(sum of the four parts)` (clamped by the kernel).
8. **No evidence** (no assertions, links or resolution) gives `LogOdds::ZERO`.
9. **Order independence.** Permuting any input vector does not change the result bit for
   bit: sort contributions canonically before summing.
10. Non-finite or out-of-range inputs never produce NaN: clamp reliability and probabilities,
    treat a non-positive or non-finite half-life as the config default.

Worked example (must be a test): default config, one `InterviewTurn` assertion, reliability
0.5, age 0 gives `belief.value() == logit(0.70) ~= 0.8473`. A second identical assertion
from the same origin gives `0.8473 * 1.25 ~= 1.0591`; from a different origin `1.6946`.

## Acceptance tests

In `crates/belief/tests/`:

- `worked_example_single_and_repeated` (1, 3)
- `reliability_shifts_evidence` (1)
- `half_life_decay` (2; at exactly one half-life the assertion part halves)
- `same_origin_discount_geometric` (3)
- `supports_and_contradictions` (4, 5; including the same-origin discount and that a
  linked claim with probability <= 0.5 contributes nothing)
- `resolution_dominates` (6)
- `no_evidence_is_zero` (8)
- `order_independent` (9; several permutations, compared with `==`)
- `hostile_inputs_never_nan` (10)
- `reliability_beta_updates`
- `score_breakdown_sums_to_belief` (7, before clamping)

## Out of scope

Reading the graph, writing beliefs, deciding which claims support or contradict each other.
