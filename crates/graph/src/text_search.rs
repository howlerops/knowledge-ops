//! The seam to a text index (ADR 0017, spec 0143). `ko-graph` and `ko-index` are in the same
//! layer, so the graph only knows this trait; a crate above both implements it.

use async_trait::async_trait;
use ko_kernel::{NodeId, TenantCtx, TypeName};
use ko_store::Commit;

use crate::error::GraphError;

/// Ranked text search over the nodes of a tenant at the head of `main`.
///
/// A hit is a candidate id and nothing more: the caller reads it through its view, which is
/// where permissions are decided.
#[async_trait]
pub trait TextSearch: Send + Sync {
    /// Candidate node ids for `query` at the head of `main`, best first. Candidates only:
    /// the caller reads each through its view.
    async fn search(
        &self,
        ctx: &TenantCtx,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, GraphError>;

    /// A commit to `main` this process just made, called before the commit call returns to
    /// its caller. A failure here must not fail the commit (the index is derived and catches
    /// up on the next search): the implementation logs it, without any content.
    async fn committed(&self, ctx: &TenantCtx, commit: &Commit);
}
