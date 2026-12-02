//! Connector trait, sync engine and the GitHub connector. CLOSED.
//!
//! To add a connector: create `src/<name>.rs`, add `pub mod <name>;` and a `pub use` below.

pub mod gdrive;
pub mod github;
mod http;
pub mod item;
pub mod jira;
pub mod linear;
pub mod notion;
pub mod slack;
pub mod sync;

pub use github::GitHubConnector;
pub use item::{Connector, ConnectorError, ExternalItem, Page};
pub use sync::{SyncConfig, SyncEngine, SyncReport, chunk, restricted_label};
