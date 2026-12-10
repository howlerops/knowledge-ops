//! Claim belief scoring: deterministic log-odds updates from evidence.
//!
//! The `score`, `reliability` and `config` modules are pure computation on plain inputs: no
//! storage, no async, no clock (callers pass `now`). The `engine` module reads evidence from
//! the graph and keeps stored beliefs and per-person reliability up to date.

pub mod config;
pub mod engine;
pub mod reliability;
pub mod score;

pub use config::BeliefConfig;
pub use engine::{
    BeliefEngine, BeliefError, LABEL_INTERNAL, RELIABILITY_TYPE, Recomputed, reliability_node_id,
};
pub use reliability::Reliability;
pub use score::{Assertion, ClaimEvidence, Linked, ResolutionOutcome, Score, score};
