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

fn store_moved(e: &StoreError) -> bool {
    matches!(e, StoreError::HeadMoved { .. })
}

fn graph_moved(e: &GraphError) -> bool {
    matches!(e, GraphError::Store(s) if store_moved(s))
}

impl RuntimeError {
    /// Whether this error is another writer having moved the branch head under a commit
    /// pinned to the head it read (`StoreError::HeadMoved`, however deeply an engine wrapped
    /// it). Such a failure is a lost race, not a failure of the work: the same work can be run
    /// again against the new head. See [`crate::Worker::run_once`].
    pub fn is_head_moved(&self) -> bool {
        match self {
            RuntimeError::Store(e) => store_moved(e),
            RuntimeError::Graph(e) => graph_moved(e),
            RuntimeError::Belief(
                ko_belief::BeliefError::Store(s)
                | ko_belief::BeliefError::Graph(GraphError::Store(s)),
            )
            | RuntimeError::Conflict(
                ConflictError::Store(s) | ConflictError::Graph(GraphError::Store(s)),
            )
            | RuntimeError::Interview(
                InterviewError::Store(s) | InterviewError::Graph(GraphError::Store(s)),
            )
            | RuntimeError::Ingest(
                IngestError::Store(s) | IngestError::Graph(GraphError::Store(s)),
            )
            | RuntimeError::Answer(
                AnswerError::Store(s) | AnswerError::Graph(GraphError::Store(s)),
            )
            | RuntimeError::Skill(SkillError::Store(s) | SkillError::Graph(GraphError::Store(s)))
            | RuntimeError::Chat(ChatError::Store(s) | ChatError::Graph(GraphError::Store(s)))
            | RuntimeError::Pack(PackError::Store(s) | PackError::Graph(GraphError::Store(s)))
            | RuntimeError::Files(FilesError::Store(s) | FilesError::Graph(GraphError::Store(s)))
            | RuntimeError::Ontology(OntologyError::Store(s)) => store_moved(s),
            _ => false,
        }
    }
}
