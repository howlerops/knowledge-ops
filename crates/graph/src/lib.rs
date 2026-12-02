//! Authorized access to tenant knowledge: principals, views, governed writes, bootstrap.

mod error;
mod graph;
mod tx;
mod view;

pub use error::GraphError;
pub use graph::{Bootstrap, Graph, LABEL_CONFIDENTIAL, ROLE_ADMIN, ROLE_LEAD, ROLE_MEMBER};
pub use tx::Tx;
pub use view::View;
