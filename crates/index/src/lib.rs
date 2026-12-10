//! Embedding index and hybrid (lexical plus vector) retrieval.
//!
//! The index holds node ids and vectors only, never text. A vector hit is a candidate id and
//! nothing more: callers must read it through the asker's view before using it.

mod changes;
mod indexer;
mod memory;
mod rrf;
mod text;
mod text_indexer;

use async_trait::async_trait;
use ko_kernel::{KernelError, NodeId, TenantId};
use ko_models::ModelError;
use ko_store::StoreError;

pub use changes::{Delta, changes_since};
pub use indexer::Indexer;
pub use memory::MemoryIndex;
pub use rrf::rrf;
pub use text::{TantivyTextIndex, TextDoc, TextIndex, purge_incomplete, text_tokens};
pub use text_indexer::{CatchUp, RebuildReason, TextIndexer, text_doc_of};

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error("indexing needs a system context")]
    NotSystem,
    #[error("embedder returned {got} vectors for {expected} texts")]
    EmbeddingCount { expected: usize, got: usize },
    /// The text index's engine failed (spec 0143; before it travelled as a store error).
    #[error("text index: {0}")]
    Text(String),
    /// A purge of the text index could not remove every file holding old terms: the tenant's
    /// index must be cleared and rebuilt.
    #[error(
        "text index purge incomplete: {files} index file(s) with old terms could not be removed"
    )]
    TextPurgeIncomplete { files: usize },
}

/// Nearest-neighbour index over node embeddings, isolated per tenant.
#[async_trait]
pub trait EmbeddingIndex: Send + Sync {
    /// Inserts or replaces the vectors of the given nodes.
    async fn upsert(
        &self,
        tenant: TenantId,
        items: Vec<(NodeId, Vec<f32>)>,
    ) -> Result<(), IndexError>;
    /// Removes nodes; unknown ids are ignored.
    async fn remove(&self, tenant: TenantId, ids: &[NodeId]) -> Result<(), IndexError>;
    /// Up to `limit` nearest nodes by cosine similarity, best first, ties by id.
    async fn nearest(
        &self,
        tenant: TenantId,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, IndexError>;
    async fn len(&self, tenant: TenantId) -> Result<usize, IndexError>;
}
