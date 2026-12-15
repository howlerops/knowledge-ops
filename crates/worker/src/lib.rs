//! Runtime composition (per-tenant engines over shared infrastructure) and the background
//! worker that runs queued jobs.

mod board;
mod error;
mod queue;
mod runtime;
mod secrets;
mod tenant;
mod tenant_models;
mod text_search;
mod worker;

pub use error::RuntimeError;
pub use queue::{Enqueued, Job, JobQueue, MAX_ATTEMPTS, MemoryQueue, QueueError, QueuedJob};
pub use runtime::{
    ChatRetry, ConnectorSource, DEFAULT_MODEL_PHASE_IN_FLIGHT, FixedConnectors, FixedModels,
    IndexHandles, JobRetry, KeptSets, MAX_EXTRACT_READS, ModelSource, NewTenant, NoConnectors,
    Runtime, RuntimeParts, SyncSummary, set_start_step_hook,
};
pub use secrets::VaultSecrets;
pub use tenant::{
    CANNOT_PURGE_REASON, DEFAULT_RECHECK_MODEL_CALLS, ErasureEntry, InterviewWork, PurgeInfo,
    PurgeState, PurgeTick, RecheckStart, STUCK_FILE_AFTER, STUCK_FILE_REASON, SweptFiles,
    TenantRuntime, WorkState,
};
pub use tenant_models::{
    Candidate, ConnectionReport, ConnectionTest, ProviderErrorKind, TEST_INTERVAL, TenantModels,
};
pub use text_search::{TextIndexStats, TextIndexing};
pub use worker::{
    Drain, FILE_INGEST_BATCH, MAX_COALESCED_SOURCES, MAX_REMEMBER_GROUP, PassClock, Unserved,
    Worker, monotonic_clock, uses_read_scope,
};
