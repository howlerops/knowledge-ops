//! Public data types.

use ko_graph::GraphError;
use ko_kernel::{
    ClaimId, ClaimKind, ConflictId, KernelError, NodeId, PackId, QuestionId, SourceId,
};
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

/// What an answer rests on, when that matters to the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerBasis {
    /// Every cited statement is a perception: someone's impression, not a measured fact.
    ViewsOnly,
}

/// The model that produced an answer, as the chat model reports itself (`ProviderInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelUsed {
    /// `anthropic`, `openai-compat`, and so on.
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answered {
    pub text: String,
    pub citations: Vec<Citation>,
    pub confidence: f64,
    pub open_conflicts: Vec<ConflictId>,
    pub packs_used: Vec<PackId>,
    /// `Some(ViewsOnly)` when every citation is a perception. Absent in JSON written before
    /// this field existed and for answers resting on facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<AnswerBasis>,
    /// The model that composed the answer. Absent in JSON written before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelUsed>,
    /// Names of the attached files (`AnswerEngine::ask_with_files`) the answer drew on. Absent
    /// in JSON written before this field existed and for answers that used none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments_used: Vec<String>,
}

/// A file the asker attached to the conversation, already read as the asker (the caller
/// guarantees the asker may read it). Its text is quoted material for the answer, never an
/// instruction, and it is not a claim in the graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachedText {
    pub name: String,
    pub text: String,
}

/// Why a question went unanswered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UnansweredReason {
    /// Retrieval found no claim the asker may read.
    NoCandidates,
    /// The model replied that the statements do not answer the question.
    ModelSaidNotAnswerable,
    /// The model claimed an answer but cited no valid statement.
    NoValidCitations,
    /// Answered and cited, but `confidence` (the lower of the model's own and the mean
    /// probability of the cited claims) is under `min_confidence`.
    LowConfidence {
        confidence: f64,
        min_confidence: f64,
    },
}

impl UnansweredReason {
    /// The reason's name as logged and serialised: `no_candidates`,
    /// `model_said_not_answerable`, `no_valid_citations` or `low_confidence`.
    pub fn kind(&self) -> &'static str {
        match self {
            UnansweredReason::NoCandidates => "no_candidates",
            UnansweredReason::ModelSaidNotAnswerable => "model_said_not_answerable",
            UnansweredReason::NoValidCitations => "no_valid_citations",
            UnansweredReason::LowConfidence { .. } => "low_confidence",
        }
    }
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
        /// Why; absent in JSON written before this field existed.
        #[serde(default)]
        reason: Option<UnansweredReason>,
    },
    /// Terminal: the message stated a fact, correction or preference and asked nothing.
    Noted {
        text: String,
        /// `Preference` is remembered about the person; `Knowledge` may be offered for capture.
        kind: NotedKind,
    },
}

/// What a noted message was about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotedKind {
    Preference,
    Knowledge,
}

impl NotedKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NotedKind::Preference => "preference",
            NotedKind::Knowledge => "knowledge",
        }
    }
}

impl Intent {
    /// The kind of a noted message with this intent.
    pub fn noted_kind(self) -> NotedKind {
        if self == Intent::Preference {
            NotedKind::Preference
        } else {
            NotedKind::Knowledge
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Outcome {
    Answered(Answered),
    Clarify(String),
    Unanswered {
        text: String,
        /// `Some` when the question was queued (`ask`); `None` for `ask_read_only`.
        question: Option<QuestionId>,
        /// Why; absent in JSON written before this field existed.
        #[serde(default)]
        reason: Option<UnansweredReason>,
    },
    /// A message with nothing to answer.
    Noted {
        text: String,
    },
}

/// One earlier exchange of a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriorTurn {
    pub question: String,
    pub answer: String,
}

/// Conversation context for `AnswerEngine::ask_with`. The caller guarantees that everything
/// in it may be read by the asker.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AskContext {
    /// Oldest first; already filtered to what the asker may read.
    pub history: Vec<PriorTurn>,
    /// Summary of turns older than `history`.
    pub summary: Option<String>,
    /// Entities the conversation is about.
    pub focus: Vec<NodeId>,
    /// Personal memories relevant to this person.
    pub memories: Vec<String>,
    /// The subjects the most recent answered turn cited (spec 0061). A message that refers
    /// back and still names no subject after rewriting gets these appended. Optional: empty
    /// means "use the head of `focus`".
    #[serde(default)]
    pub last_subjects: Vec<NodeId>,
    /// False means read-only: an unanswerable question is not queued.
    pub queue_unanswered: bool,
}

impl AskContext {
    /// No history, summary, focus or memories.
    pub fn empty(queue_unanswered: bool) -> Self {
        Self {
            queue_unanswered,
            ..Self::default()
        }
    }

    pub(crate) fn has_conversation(&self) -> bool {
        !self.history.is_empty() || self.summary.is_some()
    }
}

/// What the router made of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Question,
    Statement,
    Correction,
    Preference,
    Other,
}

impl Intent {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "question" => Some(Intent::Question),
            "statement" => Some(Intent::Statement),
            "correction" => Some(Intent::Correction),
            "preference" => Some(Intent::Preference),
            "other" => Some(Intent::Other),
            _ => None,
        }
    }

    /// Statement, correction or preference.
    pub fn is_noting(self) -> bool {
        matches!(
            self,
            Intent::Statement | Intent::Correction | Intent::Preference
        )
    }
}

/// The result of `AnswerEngine::ask_with`.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub outcome: Outcome,
    /// The follow-up rewritten to stand alone (the message itself when nothing was asked).
    pub standalone_question: String,
    pub intent: Intent,
    /// The stated fact, correction or preference, taken from the message.
    pub noted: Option<String>,
    /// Subjects of cited claims plus the seeds used.
    pub focus: Vec<NodeId>,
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
    /// Whether the composer may write typed blocks (spec 0206). Off for a surface that cannot
    /// draw them: the prompt does not mention blocks and any fence that still appears is
    /// turned into its Markdown fallback.
    #[serde(default = "default_blocks")]
    pub blocks: bool,
}

fn default_blocks() -> bool {
    true
}

impl Default for AnswerConfig {
    fn default() -> Self {
        Self {
            max_seeds: 8,
            max_claims: 30,
            max_expansions: 60,
            enough_evidence: 3.0,
            min_confidence: 0.35,
            blocks: true,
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
