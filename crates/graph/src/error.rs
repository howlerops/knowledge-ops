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
}
