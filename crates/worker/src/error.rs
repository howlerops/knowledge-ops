//! Errors of the runtime and worker.

use ko_answer::AnswerError;
use ko_belief::BeliefError;
use ko_chat::ChatError;
use ko_conflict::ConflictError;
use ko_connectors::ConnectorError;
use ko_control::ControlError;
use ko_files::FilesError;
use ko_graph::GraphError;
use ko_index::IndexError;
use ko_interview::{IngestError, InterviewError};
use ko_kernel::{KernelError, TenantId};
use ko_models::ModelError;
use ko_ontology::OntologyError;
use ko_packs::PackError;
use ko_policy::PolicyError;
use ko_skills::SkillError;
use ko_store::StoreError;
use ko_vault::VaultError;

use crate::queue::QueueError;

/// Everything that can go wrong when composing or running the engines.
#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error(transparent)]
    Control(#[from] ControlError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Policy(#[from] PolicyError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Ontology(#[from] OntologyError),
    #[error(transparent)]
    Belief(#[from] BeliefError),
    #[error(transparent)]
    Conflict(#[from] ConflictError),
    #[error(transparent)]
    Interview(#[from] InterviewError),
    #[error(transparent)]
    Ingest(#[from] IngestError),
    #[error(transparent)]
    Answer(#[from] AnswerError),
    #[error(transparent)]
    Connector(#[from] ConnectorError),
    #[error(transparent)]
    Skill(#[from] SkillError),
    #[error(transparent)]
    Chat(#[from] ChatError),
    #[error(transparent)]
    Pack(#[from] PackError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error(transparent)]
    Queue(#[from] QueueError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error(transparent)]
    Files(#[from] FilesError),
    #[error("this runtime has no vault, so it cannot store uploaded files")]
    NoVault,
    #[error("unknown connector: {0}")]
    UnknownConnector(String),
    #[error("unknown tenant: {0}")]
    UnknownTenant(TenantId),
}
