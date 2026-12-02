//! Errors of the interview crate.

use ko_graph::GraphError;
use ko_kernel::{InterviewId, InterviewStatus, KernelError, QuestionId};
use ko_models::ModelError;
use ko_ontology::OntologyError;
use ko_policy::PolicyError;
use ko_store::StoreError;

#[derive(Debug, thiserror::Error)]
pub enum InterviewError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Ontology(#[from] OntologyError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error(transparent)]
    Policy(#[from] PolicyError),
    #[error("unknown interview: {0}")]
    UnknownInterview(InterviewId),
    #[error("unknown question: {0}")]
    UnknownQuestion(QuestionId),
    #[error("only the interviewee may do this")]
    NotInterviewee,
    #[error("wrong interview status: expected {expected}, found {found:?}")]
    WrongStatus {
        expected: &'static str,
        found: InterviewStatus,
    },
    #[error("consent to recording is required for voice interviews")]
    ConsentRequired,
    #[error("the interviewee has reached the weekly invitation limit")]
    RateLimited,
}
