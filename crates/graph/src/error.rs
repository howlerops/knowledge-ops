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

/// Start of the `StoreError::Backend` text that is a refused save by an erased person (spec 0189).
const PERSON_ERASED_PREFIX: &str = "person erased, cannot save: ";

impl GraphError {
    /// The write was refused because it attributes a new source to an erased person (spec 0189).
    /// Nothing is stored; repeating it never succeeds until the person is restored.
    pub fn is_person_erased(&self) -> bool {
        self.erased_person().is_some()
    }

    /// The erased person a refused save named.
    ///
    /// Carried as a `GraphError::Store(StoreError::Backend(..))` with a fixed prefix and no new
    /// variant on purpose: `ko-worker` matches `GraphError` exhaustively (`wraps!`), so a variant
    /// cannot be added from this crate alone. Swap this for a variant, `PersonErased(PersonId)`,
    /// once that list has it. Never retry it: it fails until the person is restored.
    pub fn erased_person(&self) -> Option<PersonId> {
        match self {
            GraphError::Store(StoreError::Backend(m)) => {
                m.strip_prefix(PERSON_ERASED_PREFIX)?.parse().ok()
            }
            _ => None,
        }
    }

    /// The refusal of a save that adds a source authored by `person` (see
    /// [`GraphError::is_person_erased`]).
    pub fn person_erased(person: PersonId) -> Self {
        GraphError::Store(StoreError::Backend(format!(
            "{PERSON_ERASED_PREFIX}{person}"
        )))
    }

    /// The write was refused because it derives knowledge from, or seals under, an erased
    /// source (spec 0187). The job that made it has nothing to write: it is done, not failed.
    pub fn is_source_erased(&self) -> bool {
        matches!(self, GraphError::Vault(VaultError::Shredded))
    }
}
