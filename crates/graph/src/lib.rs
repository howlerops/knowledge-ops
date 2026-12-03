//! Authorized access to tenant knowledge: principals, views, governed writes, bootstrap.

mod error;
mod graph;
mod sources;
mod tx;
mod view;

pub use error::GraphError;
pub use graph::{Bootstrap, Graph, LABEL_CONFIDENTIAL, ROLE_ADMIN, ROLE_LEAD, ROLE_MEMBER};
pub use sources::{ERASED_AT, ERASED_STATEMENT, Erasure, PersonErasure, source_key_id};
pub use tx::Tx;
pub use view::View;

/// Re-exported so callers that build a vault-backed graph need no direct dependency.
pub use ko_vault::Vault;
