//! Postgres implementations of the control plane: registry, job queue, meter. CLOSED.
//!
//! - [`migrate`] / [`connect`]: open a pool, apply the numbered SQL migrations.
//! - [`PgRegistry`]: `ko_control::TenantRegistry` including model settings.
//! - [`PgMeter`]: `ko_control::Meter`, an append-only `usage_events` table.
//! - [`PgQueue`]: the durable job queue (ADR 0011) behind the local [`JsonJobQueue`] trait.
//!
//! Queries are runtime-checked (no `query!` macros), so building needs no database.

mod error;
mod meter;
mod migrate;
mod queue;
mod registry;

pub use error::PgError;
pub use meter::PgMeter;
pub use migrate::{MIGRATIONS, Migration, connect, migrate};
pub use queue::{DEFAULT_LEASE, JsonJobQueue, MAX_ATTEMPTS, PgQueue, QueuedValue};
pub use registry::PgRegistry;
pub use sqlx::PgPool;
