//! The connector contract: normalised items, pages and errors.

use chrono::{DateTime, Utc};
use ko_graph::GraphError;
use ko_kernel::{KernelError, ScopeId, SourceKind};
use ko_store::StoreError;
use serde::{Deserialize, Serialize};

/// One piece of external content, normalised.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternalItem {
    /// Stable id within the connector, e.g. `"acme/api#42"`.
    pub external_id: String,
    pub kind: SourceKind,
    pub title: Option<String>,
    pub uri: Option<String>,
    /// Plain text or markdown.
    pub text: String,
    /// BCP 47; `"und"` when unknown.
    pub language: String,
    pub author_email: Option<String>,
    pub updated_at: DateTime<Utc>,
    /// Repo, channel, project, folder.
    pub container: Option<String>,
    /// Not visible to the whole workspace in the source system.
    pub restricted: bool,
    /// Tombstone: content was removed at the source.
    pub deleted: bool,
}

/// One page of changed items.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Page {
    pub items: Vec<ExternalItem>,
    pub next_cursor: Option<String>,
    pub done: bool,
}

/// An external system that can be pulled incrementally.
#[async_trait::async_trait]
pub trait Connector: Send + Sync {
    /// Lowercase identifier, e.g. "github". Used in labels, ids and `Cause::Connector`.
    fn name(&self) -> &'static str;
    /// Items changed since `cursor` (None = from the beginning), oldest first, one page.
    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError>;
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectorError {
    #[error("http error: {0}")]
    Http(String),
    #[error("unexpected status {status}: {body}")]
    Status { status: u16, body: String },
    #[error("rate limited (retry after {retry_after_secs:?}s)")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error("unknown scope: {0}")]
    UnknownScope(ScopeId),
}
