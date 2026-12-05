//! Declarative skills, triggers, scheduler, outbound actions. CLOSED.

mod engine;
mod erase;
mod error;
mod gather;
mod types;

pub use engine::SkillEngine;
pub use erase::RunErasure;
pub use error::SkillError;
pub use types::{
    Action, ActionOutcome, ActionRecord, ActionRegistry, EVENTS, SkillIssue, SkillRun,
    SkillSettings, TOOLS, TriggerEvent, brief, validate,
};
