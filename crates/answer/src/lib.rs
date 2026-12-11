//! Router, acknowledgement, traversal and cited answer assembly.
//!
//! Every read after the router goes through the asker's `Graph::view`; nothing the view did
//! not return is sent to a model, put in a step or returned.

mod behind;
mod compose;
mod engine;
mod follow_up;
mod renumber;
mod router;
mod sink;
mod types;
mod voice;
mod walk;

pub use engine::{AnswerEngine, public_principal};
pub use router::model_error_kind;
pub use sink::{CollectSteps, NoSteps, StepSink};
pub use types::{
    AnswerBasis, AnswerConfig, AnswerError, Answered, AskContext, Asked, AttachedText, Citation,
    Intent, ModelUsed, NotedKind, Outcome, PriorTurn, Step, ToolName, UnansweredReason,
};
pub use voice::{VOICE, VoiceReport, check_voice};
