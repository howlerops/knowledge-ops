//! Errors of the graph layer.

use ko_kernel::{KernelError, PersonId, ScopeId, SourceId};
use ko_policy::PolicyError;
use ko_store::StoreError;
use ko_vault::VaultError;

#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Policy(#[from] PolicyError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error("unknown person: {0}")]
    UnknownPerson(PersonId),
    #[error("unknown role: {0}")]
    UnknownRole(String),
    #[error("unknown source: {0}")]
    UnknownSource(SourceId),
    #[error("this change must be made on a branch and merged: {0}")]
    BranchRequired(String),
    #[error("operation requires a system actor")]
    NotSystem,
    #[error("unknown scope: {0}")]
    UnknownScope(ScopeId),
    #[error(transparent)]
    Vault(#[from] VaultError),
    /// A sealed source was read, or one had to be sealed, on a graph without a vault.
    #[error("this graph has no vault configured")]
    VaultMissing,
    /// The write adds a source authored by a person `Graph::erase_person` has erased (spec 0189).
    #[error("person {0} was erased and cannot save")]
    PersonErased(PersonId),
}

impl GraphError {
    /// The write was refused because it attributes a new source to an erased person (spec 0189).
    /// Nothing is stored; repeating it never succeeds until the person is restored.
    pub fn is_person_erased(&self) -> bool {
        matches!(self, GraphError::PersonErased(_))
    }

    /// The write was refused because it derives knowledge from, or seals under, an erased
    /// source (spec 0187). The job that made it has nothing to write: it is done, not failed.
    pub fn is_source_erased(&self) -> bool {
        matches!(self, GraphError::Vault(VaultError::Shredded))
    }
}
