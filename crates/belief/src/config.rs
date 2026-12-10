//! Tunable constants for belief scoring.

use ko_kernel::SourceKind;
use serde::{Deserialize, Serialize};

/// Configuration for [`crate::score::score`]. `Default` gives the documented values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeliefConfig {
    /// Probability that a claim from this kind of source is true.
    pub prior_interview_turn: f64,
    /// Prior for a document chunk.
    pub prior_document_chunk: f64,
    /// Prior for a message.
    pub prior_message: f64,
    /// Prior for an issue.
    pub prior_issue: f64,
    /// Prior for a pull request.
    pub prior_pull_request: f64,
    /// Prior for an upload.
    pub prior_upload: f64,
    /// Prior for an agent note.
    pub prior_agent_note: f64,
    /// Prior for any other source kind.
    pub prior_other: f64,
    /// Multiplier applied to each further piece of evidence from the same origin.
    pub same_origin_discount: f64,
    /// Weight of a supporting linked claim.
    pub support_weight: f64,
    /// Weight of a contradicting linked claim.
    pub contradict_weight: f64,
    /// Log-odds contribution of a won (+) or lost (-) resolution.
    pub resolution_weight: f64,
    /// Half-life of assertion evidence when the claim does not give its own.
    pub default_half_life_days: f64,
}

impl Default for BeliefConfig {
    fn default() -> Self {
        Self {
            prior_interview_turn: 0.70,
            prior_document_chunk: 0.75,
            prior_message: 0.55,
            prior_issue: 0.80,
            prior_pull_request: 0.80,
            prior_upload: 0.65,
            prior_agent_note: 0.55,
            prior_other: 0.55,
            same_origin_discount: 0.25,
            support_weight: 1.0,
            contradict_weight: 1.5,
            resolution_weight: 6.0,
            default_half_life_days: 365.0,
        }
    }
}

impl BeliefConfig {
    /// The prior probability configured for a source kind.
    pub fn prior_for(&self, kind: &SourceKind) -> f64 {
        match kind {
            SourceKind::InterviewTurn => self.prior_interview_turn,
            SourceKind::DocumentChunk => self.prior_document_chunk,
            SourceKind::Message => self.prior_message,
            SourceKind::Issue => self.prior_issue,
            SourceKind::PullRequest => self.prior_pull_request,
            SourceKind::Upload => self.prior_upload,
            SourceKind::AgentNote => self.prior_agent_note,
            SourceKind::Other(_) => self.prior_other,
        }
    }
}
