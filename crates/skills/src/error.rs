//! Errors of the skills crate.

use ko_answer::AnswerError;
use ko_conflict::ConflictError;
use ko_graph::GraphError;
use ko_interview::InterviewError;
use ko_kernel::{KernelError, PersonId, SkillId};
use ko_models::ModelError;
use ko_policy::PolicyError;
use ko_store::StoreError;

use crate::types::SkillIssue;

#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Answer(#[from] AnswerError),
    #[error(transparent)]
    Conflict(#[from] ConflictError),
    #[error(transparent)]
    Interview(#[from] InterviewError),
    #[error(transparent)]
    Policy(#[from] PolicyError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error("invalid skill definition: {0:?}")]
    Invalid(Vec<SkillIssue>),
    #[error("unknown skill: {0}")]
    UnknownSkill(SkillId),
    #[error("skill is disabled: {0}")]
    Disabled(SkillId),
    #[error("person is not in the skill's audience: {0}")]
    NotInAudience(PersonId),
}
