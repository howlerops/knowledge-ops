//! Beta-distributed reliability of a person in one ontology area.

use serde::{Deserialize, Serialize};

use crate::score::ResolutionOutcome;

/// Beta(alpha, beta) reliability. Constructed with plain fields; invalid values are repaired
/// when read (see [`Reliability::mean`]) so no method produces NaN.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Reliability {
    /// Pseudo-count of confirmed outcomes.
    pub alpha: f64,
    /// Pseudo-count of refuted outcomes.
    pub beta: f64,
}

impl Reliability {
    /// No observations: Beta(1, 1), mean 0.5.
    pub const UNKNOWN: Reliability = Reliability {
        alpha: 1.0,
        beta: 1.0,
    };

    /// `alpha / (alpha + beta)`. Non-finite or non-positive parameters count as 1.
    pub fn mean(&self) -> f64 {
        let (a, b) = self.parts();
        a / (a + b)
    }

    /// Records one resolved outcome: `Won` adds to alpha, `Lost` adds to beta.
    #[must_use]
    pub fn observe(self, outcome: ResolutionOutcome) -> Reliability {
        let (a, b) = self.parts();
        match outcome {
            ResolutionOutcome::Won => Reliability {
                alpha: a + 1.0,
                beta: b,
            },
            ResolutionOutcome::Lost => Reliability {
                alpha: a,
                beta: b + 1.0,
            },
        }
    }

    fn parts(&self) -> (f64, f64) {
        let repair = |x: f64| if x.is_finite() && x > 0.0 { x } else { 1.0 };
        (repair(self.alpha), repair(self.beta))
    }
}

impl Default for Reliability {
    fn default() -> Self {
        Self::UNKNOWN
    }
}
