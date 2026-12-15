//! Pre-built summaries per scope and label set; invalidation.
//!
//! A pack is a cited, belief-weighted summary of one target inside one scope, built for one
//! clearance profile. Selection is the security boundary: only claims whose labels are a
//! subset of the profile and that live in the pack's scope ever reach the model.

mod build;
mod conflicts;
mod delta;
mod incremental;
mod key;
mod readable;
mod stale;

use ko_graph::GraphError;
use ko_kernel::{KernelError, ScopeId};
use ko_models::ModelError;
use ko_store::StoreError;

pub use build::{
    MAX_COMMIT_ATTEMPTS, MAX_CONCURRENT_SUMMARIES, MAX_REPIN_ATTEMPTS, PackBuilder, PackKept,
    Refreshed, best_pack, packs_of_target,
};
pub use key::{PackConfig, PackKey};
pub use readable::pack_sources_readable;

#[derive(Debug, thiserror::Error)]
pub enum PackError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error("unknown scope: {0}")]
    UnknownScope(ScopeId),
}
