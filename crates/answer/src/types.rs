//! Public data types.

use ko_graph::GraphError;
use ko_kernel::{ClaimId, ClaimKind, ConflictId, KernelError, PackId, QuestionId, SourceId};
use ko_models::ModelError;
use ko_ontology::OntologyError;
use ko_packs::PackError;
use ko_store::StoreError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolName {
    LoadPack,
    Search,
    WalkGraph,
    CheckConflicts,
    Compose,
}

impl ToolName {
    pub fn as_str(&self) -> &'static str {
        match self {
            ToolName::LoadPack => "load_pack",
            ToolName::Search => "search",
            ToolName::WalkGraph => "walk_graph",
            ToolName::CheckConflicts => "check_conflicts",
            ToolName::Compose => "compose",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Citation {
    pub index: usize,
    pub claim: ClaimId,
    pub statement: String,
    pub probability: f64,
    pub kind: ClaimKind,
    pub sources: Vec<SourceId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answered {
    pub text: String,
    pub citations: Vec<Citation>,
    pub confidence: f64,
    pub open_conflicts: Vec<ConflictId>,
    pub packs_used: Vec<PackId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Step {
    Ack {
        text: String,
    },
    Tool {
        tool: ToolName,
        detail: String,
    },
    /// Terminal: the engine needs more from the asker.
    Clarify {
        question: String,
    },
    /// Terminal.
    Answer(Answered),
    /// Terminal: queued for an interview.
    Unanswered {
        text: String,
        /// `Some` when the question was queued (`ask`); `None` for `ask_read_only`.
        question: Option<QuestionId>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Outcome {
    Answered(Answered),
    Clarify(String),
    Unanswered {
        text: String,
        /// `Some` when the question was queued (`ask`); `None` for `ask_read_only`.
        question: Option<QuestionId>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnswerConfig {
    pub max_seeds: usize,
    /// Claims considered by the composer.
    pub max_claims: usize,
    /// Nodes expanded in the walk.
    pub max_expansions: usize,
    /// Stop walking when summed relevance*probability passes this.
    pub enough_evidence: f64,
    /// Below this confidence the question is treated as unanswered.
    pub min_confidence: f64,
}

impl Default for AnswerConfig {
    fn default() -> Self {
        Self {
            max_seeds: 8,
            max_claims: 30,
            max_expansions: 60,
            enough_evidence: 3.0,
            min_confidence: 0.35,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AnswerError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Ontology(#[from] OntologyError),
    #[error(transparent)]
    Pack(#[from] PackError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error("the question is empty")]
    EmptyQuestion,
}
