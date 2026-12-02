//! Runtime composition (per-tenant engines over shared infrastructure) and the background
//! worker that runs queued jobs.

mod error;
mod queue;
mod runtime;
mod tenant;
mod tenant_models;
mod worker;

pub use error::RuntimeError;
pub use queue::{Job, JobQueue, MAX_ATTEMPTS, MemoryQueue, QueuedJob};
pub use runtime::{
    ChatRetry, ConnectorSource, FixedConnectors, FixedModels, ModelSource, NewTenant, NoConnectors,
    Runtime, RuntimeParts, SyncSummary,
};
pub use tenant::TenantRuntime;
pub use tenant_models::{
    Candidate, ConnectionReport, ConnectionTest, ProviderErrorKind, TEST_INTERVAL, TenantModels,
};
pub use worker::Worker;
