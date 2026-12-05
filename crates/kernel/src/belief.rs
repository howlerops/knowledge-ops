//! Belief representation.

use serde::{Deserialize, Serialize};

/// Belief stored as log-odds, clamped to `[-MAX_ABS, MAX_ABS]`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(from = "f64")]
pub struct LogOdds(f64);

impl LogOdds {
    /// Probability 0.5.
    pub const ZERO: LogOdds = LogOdds(0.0);
    pub const MAX_ABS: f64 = 20.0;

    /// Clamps to `[-MAX_ABS, MAX_ABS]`; NaN becomes 0.0.
    pub fn new(value: f64) -> Self {
        if value.is_nan() {
            Self(0.0)
        } else {
            Self(value.clamp(-Self::MAX_ABS, Self::MAX_ABS))
        }
    }

    pub fn from_probability(p: f64) -> Self {
        if p.is_nan() {
            return Self::ZERO;
        }
        if p <= 0.0 {
            return Self(-Self::MAX_ABS);
        }
        if p >= 1.0 {
            return Self(Self::MAX_ABS);
        }
        Self::new((p / (1.0 - p)).ln())
    }

    pub fn probability(self) -> f64 {
        1.0 / (1.0 + (-self.0).exp())
    }

    pub fn value(self) -> f64 {
        self.0
    }

    /// Adds `delta` to the log-odds, clamped.
    #[allow(clippy::should_implement_trait)]
    pub fn add(self, delta: f64) -> Self {
        Self::new(self.0 + delta)
    }
}

impl From<f64> for LogOdds {
    fn from(value: f64) -> Self {
        Self::new(value)
    }
}
