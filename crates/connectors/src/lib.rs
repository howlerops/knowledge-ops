//! Connector trait, sync engine and connectors (GitHub, Slack, Notion, Google Drive, Jira,
//! Linear). CLOSED. Only GitHub's request shape follows a documented, pinned API version;
//! none has been run against the live service yet.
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

pub use gdrive::GDriveConnector;
pub use github::GitHubConnector;
pub use item::{Connector, ConnectorError, ExternalItem, Page};
pub use jira::JiraConnector;
pub use linear::LinearConnector;
pub use notion::NotionConnector;
pub use slack::{SlackChannel, SlackConnector};
pub use sync::{SyncConfig, SyncEngine, SyncReport, chunk, restricted_label};
