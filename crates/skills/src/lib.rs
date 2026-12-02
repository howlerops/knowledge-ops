//! Declarative skills, triggers, scheduler, outbound actions. CLOSED.

mod engine;
mod error;
mod gather;
mod types;

pub use engine::SkillEngine;
pub use error::SkillError;
pub use types::{
    Action, ActionOutcome, ActionRecord, ActionRegistry, EVENTS, SkillIssue, SkillRun,
    SkillSettings, TOOLS, TriggerEvent, brief, validate,
};
