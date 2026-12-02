//! Claim belief scoring: deterministic log-odds updates from evidence.
//!
//! Pure computation on plain inputs: no storage, no async, no clock (callers pass `now`).

pub mod config;
pub mod reliability;
pub mod score;

pub use config::BeliefConfig;
pub use reliability::Reliability;
pub use score::{Assertion, ClaimEvidence, Linked, ResolutionOutcome, Score, score};
