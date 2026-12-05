use ko_graph::GraphError;
use ko_kernel::{ClaimId, ConflictId, KernelError};
use ko_models::ModelError;
use ko_store::StoreError;

#[derive(Debug, thiserror::Error)]
pub enum ConflictError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error("unknown conflict: {0}")]
    UnknownConflict(ConflictId),
    #[error("claim {0} is not part of the conflict")]
    NotInConflict(ClaimId),
    #[error("conflict {0} is already resolved")]
    AlreadyResolved(ConflictId),
    #[error("only the conflict's owner or an admin may resolve it")]
    NotOwner,
}
