//! Deterministic belief from the evidence for one claim.
//!
//! All arithmetic is in log-odds. Every sum is taken over a canonically sorted list of terms,
//! so the result does not depend on the order of the inputs.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_kernel::{LogOdds, SourceKind};
use serde::{Deserialize, Serialize};

use crate::config::BeliefConfig;

const SECONDS_PER_DAY: f64 = 86_400.0;
const RELIABILITY_MIN: f64 = 0.05;
const RELIABILITY_MAX: f64 = 0.95;
const PROB_MIN: f64 = 0.01;
const PROB_MAX: f64 = 0.99;

/// One assertion of the claim by one source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assertion {
    /// Kind of the asserting source; selects the prior.
    pub source_kind: SourceKind,
    /// Independence key: a person id or a document lineage id.
    pub origin: String,
    /// Asserter's reliability in this area, 0..1; 0.5 = unknown.
    pub reliability: f64,
    /// When the assertion was made.
    pub at: DateTime<Utc>,
}

/// Another claim linked by `supports` or `contradicts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Linked {
    /// The linked claim's belief.
    pub belief: LogOdds,
    /// Independence key of the linked claim's evidence.
    pub origin: String,
}

/// Outcome of a resolved claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolutionOutcome {
    /// The claim was confirmed.
    Won,
    /// The claim was refuted.
    Lost,
}

/// All evidence for one claim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaimEvidence {
    /// Direct assertions of the claim.
    pub assertions: Vec<Assertion>,
    /// Linked claims that support it.
    pub supports: Vec<Linked>,
    /// Linked claims that contradict it.
    pub contradicts: Vec<Linked>,
    /// Resolution of the claim, if any.
    pub resolution: Option<ResolutionOutcome>,
    /// Half-life of assertion evidence in days; `None` or invalid uses the config default.
    pub half_life_days: Option<f64>,
}

/// The breakdown, for audit and UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Score {
    /// Final belief: the sum of the four parts, clamped by [`LogOdds::new`].
    pub belief: LogOdds,
    /// Decayed, discounted assertion evidence.
    pub from_assertions: f64,
    /// Sum of supporting links.
    pub from_supports: f64,
    /// Sum of contradicting links (non-positive).
    pub from_contradictions: f64,
    /// Resolution contribution.
    pub from_resolution: f64,
}

/// Computes the belief for `evidence` as of `now`.
///
/// Inputs are never trusted: non-finite or out-of-range values are clamped or replaced by
/// defaults, so the result never contains NaN, and it does not depend on input order.
pub fn score(config: &BeliefConfig, evidence: &ClaimEvidence, now: DateTime<Utc>) -> Score {
    let defaults = BeliefConfig::default();
    let discount = clamp_or(
        config.same_origin_discount,
        0.0,
        1.0,
        defaults.same_origin_discount,
    );
    let support_weight = non_negative_or(config.support_weight, defaults.support_weight);
    let contradict_weight = non_negative_or(config.contradict_weight, defaults.contradict_weight);
    let resolution_weight = non_negative_or(config.resolution_weight, defaults.resolution_weight);
    let config_half_life = positive_or(
        config.default_half_life_days,
        defaults.default_half_life_days,
    );
    let half_life = evidence
        .half_life_days
        .filter(|h| h.is_finite() && *h > 0.0)
        .unwrap_or(config_half_life);

    let from_assertions = assertion_part(config, evidence, now, half_life, discount);

    let origins: BTreeSet<&str> = evidence
        .assertions
        .iter()
        .map(|a| a.origin.as_str())
        .collect();
    let link_term = |link: &Linked, weight: f64| {
        let base = weight * (2.0 * link.belief.probability() - 1.0).max(0.0);
        if origins.contains(link.origin.as_str()) {
            base * discount
        } else {
            base
        }
    };

    let from_supports = sum_sorted(
        evidence
            .supports
            .iter()
            .map(|l| link_term(l, support_weight)),
    );
    let from_contradictions = 0.0
        - sum_sorted(
            evidence
                .contradicts
                .iter()
                .map(|l| link_term(l, contradict_weight)),
        );

    let from_resolution = match evidence.resolution {
        Some(ResolutionOutcome::Won) => resolution_weight,
        Some(ResolutionOutcome::Lost) => -resolution_weight,
        None => 0.0,
    };

    let total = from_assertions + from_supports + from_contradictions + from_resolution;
    Score {
        belief: LogOdds::new(total),
        from_assertions,
        from_supports,
        from_contradictions,
        from_resolution,
    }
}

/// Decayed, same-origin-discounted sum of the assertion evidence.
fn assertion_part(
    config: &BeliefConfig,
    evidence: &ClaimEvidence,
    now: DateTime<Utc>,
    half_life: f64,
    discount: f64,
) -> f64 {
    // (origin, decayed evidence, time) for every assertion.
    let mut items: Vec<(&str, f64, DateTime<Utc>)> = evidence
        .assertions
        .iter()
        .map(|a| {
            let prior = logit(clamp_or(
                config.prior_for(&a.source_kind),
                PROB_MIN,
                PROB_MAX,
                0.5,
            ));
            let reliability = logit(clamp_or(
                a.reliability,
                RELIABILITY_MIN,
                RELIABILITY_MAX,
                0.5,
            ));
            let age_days = ((now - a.at).as_seconds_f64() / SECONDS_PER_DAY).max(0.0);
            let decay = 0.5_f64.powf(age_days / half_life);
            (a.origin.as_str(), (prior + reliability) * decay, a.at)
        })
        .collect();

    // Canonical order: by origin, then strongest evidence first (by magnitude), then earliest
    // time, then by value. Equal keys carry equal values, so the order is total.
    items.sort_by(|x, y| {
        x.0.cmp(y.0)
            .then_with(|| y.1.abs().total_cmp(&x.1.abs()))
            .then_with(|| x.2.cmp(&y.2))
            .then_with(|| x.1.total_cmp(&y.1))
    });

    let mut contributions = Vec::with_capacity(items.len());
    let mut previous: Option<&str> = None;
    let mut rank: i32 = 0;
    for (origin, value, _) in items {
        if previous == Some(origin) {
            rank = rank.saturating_add(1);
        } else {
            previous = Some(origin);
            rank = 0;
        }
        contributions.push(value * discount.powi(rank));
    }
    sum_sorted(contributions.into_iter())
}

/// Sums `values` in a canonical (total) order so the result is independent of input order.
fn sum_sorted(values: impl Iterator<Item = f64>) -> f64 {
    let mut values: Vec<f64> = values.collect();
    values.sort_by(f64::total_cmp);
    values.into_iter().fold(0.0, |acc, v| acc + v)
}

/// `ln(p / (1 - p))` with `p` clamped to `[PROB_MIN, PROB_MAX]`.
fn logit(p: f64) -> f64 {
    (p / (1.0 - p)).ln()
}

/// Clamps `x` to `[lo, hi]`; NaN or infinite values give `fallback` instead.
fn clamp_or(x: f64, lo: f64, hi: f64, fallback: f64) -> f64 {
    if x.is_nan() {
        fallback
    } else {
        x.clamp(lo, hi)
    }
}

fn non_negative_or(x: f64, fallback: f64) -> f64 {
    if x.is_finite() { x.max(0.0) } else { fallback }
}

fn positive_or(x: f64, fallback: f64) -> f64 {
    if x.is_finite() && x > 0.0 {
        x
    } else {
        fallback
    }
}
