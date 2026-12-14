//! Router, acknowledgement, traversal and cited answer assembly.
//!
//! Every read after the router goes through the asker's `Graph::view`; nothing the view did
//! not return is sent to a model, put in a step or returned.

mod behind;
mod blocks;
mod compose;
mod engine;
mod follow_up;
mod readable;
mod renumber;
mod router;
mod sink;
mod types;
mod voice;
mod walk;

pub use blocks::{
    BLOCK_VERSION, Block, BlockError, BlockNote, BlockOutcome, BlockStep, CellValue, ChartBlock,
    ChartKind, ChartSeries, ChartX, ColumnKind, Figure, FiguresBlock, MAX_BLOCKS, MAX_BODY_BYTES,
    MAX_COLUMNS, MAX_FIGURES, MAX_ROWS, MAX_SERIES, MAX_STEPS, MAX_X_VALUES, MIN_STEPS, Sanitized,
    Segment, StepsBlock, TableBlock, TableColumn, TableRow, check_citations, numbers_in,
    parse_blocks, render_block, render_fallback, sanitize_blocks, validate, without_blocks,
};
pub use engine::{AnswerEngine, public_principal};
pub use readable::answer_sources_readable;
pub use router::model_error_kind;
pub use sink::{CollectSteps, NoSteps, StepSink};
pub use types::{
    AnswerBasis, AnswerConfig, AnswerError, Answered, AskContext, Asked, AttachedText, Citation,
    Intent, ModelUsed, NotedKind, Outcome, PriorTurn, Step, ToolName, UnansweredReason,
};
pub use voice::{BLOCKS_VOICE, VOICE, VoiceReport, check_voice};
