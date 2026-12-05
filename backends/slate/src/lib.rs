//! Spike (spec 0090): a `ko_store::Store` on slate-orm, a record layer over SlateDB.
//!
//! The mapping, what fits and what fights, and the measurements are in
//! `docs/spikes/0090-slate-backend.md`. In short: every node and edge version is a row of one
//! tenant-scoped table keyed `(tenant, kind, id, line, lseq, slot)`; a commit is a row plus its
//! version rows plus a branch pointer, written in one slate-orm transaction; a read at a commit
//! picks, per item, the newest version visible to that commit's vector clock.

mod commit_id;
mod error;
mod model;
mod read;
mod schema;
mod store;
mod vector;
mod write;

pub use error::SlateError;
pub use store::{Counters, GraphReader, SlateGraph};
pub use vector::SlateVectorIndex;

pub use slate_kernel;
pub use slate_slatedb;
