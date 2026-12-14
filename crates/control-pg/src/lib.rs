//! Postgres implementations of the control plane: registry, job queue, meter. CLOSED.
//!
//! - [`migrate`] / [`connect`]: open a pool, apply the numbered SQL migrations.
//! - [`PgRegistry`]: `ko_control::TenantRegistry` including model settings.
//! - [`PgMeter`]: `ko_control::Meter`, an append-only `usage_events` table.
//! - [`PgSessions`]: `ko_auth::SessionStore`; only a SHA-256 of the session id is stored.
//! - [`PgSignInCounts`], [`PgPersonalTokens`]: daily sign-in caps and personal MCP tokens
//!   (spec 0217, migration 7).
//! - [`PgTickets`]: one-time download tickets shared by every server process (spec 0070).
//! - [`PgDevRequests`]: change requests filed in the app, their builds, events, notifications,
//!   pictures, bundles and the in-app access list (specs 0220 to 0223, migrations 8 to 11).
//! - [`PgQueue`]: the durable job queue (ADR 0011) behind the local [`JsonJobQueue`] trait.
//!
//! Queries are runtime-checked (no `query!` macros), so building needs no database.

mod dev;
mod error;
mod meter;
mod migrate;
mod queue;
mod registry;
mod sessions;
mod signin;
mod tickets;

pub use dev::{
    AccessActor, AccessOutcome, BudgetScope, Claimed, DevAccessChangeRow, DevAccessRow,
    DevEventRow, DevNotificationRow, DevRequestRow, NewEvent, NewNotification, PgDevRequests,
    RowEffects, RunBudget, Updated,
};
pub use error::PgError;
pub use meter::PgMeter;
pub use migrate::{MIGRATIONS, Migration, connect, migrate};
pub use queue::{
    DEFAULT_LEASE, ERASURE_PAYLOAD_KEYS, JsonJobQueue, MAX_ATTEMPTS, PROMOTED_KINDS, PgQueue,
    QueuedValue,
};
pub use registry::PgRegistry;
pub use sessions::PgSessions;
pub use signin::{PgPersonalTokens, PgSignInCounts};
pub use sqlx::PgPool;
pub use tickets::{MAX_TICKETS, PgTickets, TICKET_TTL};
