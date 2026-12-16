//! Conversation threads with context, personal memory, and capture of knowledge from chat.
//!
//! Threads live in a private `People` scope, so the graph itself hides them from everyone who
//! was not invited. Each turn is labelled with what it cites, so sharing a thread never shares
//! a restricted answer. Memories live in the person's `PersonPrivate` scope.

mod ask;
mod capture;
mod engine;
mod erase;
mod fork;
mod memory;
mod side;
mod threads;
mod types;

pub use engine::ChatEngine;
pub use erase::{RecordErasure, TextErasure};
pub use types::{
    Asked, CaptureProposal, ChatConfig, ChatError, ChatSettings, Feedback, ForkMode, Forked,
    FromSide, Memory, MemoryId, MemoryKind, Origin, OriginKind, ProposalId, ProposalKind,
    ProposalStatus, Rating, Saved, SideSummary, Stop, Thread, ThreadId, ThreadRole, ThreadView,
    TopicStats, Turn, TurnId, TurnView,
};

pub use memory::rejection_kind as memory_rejection_kind;
