//! Graph storage, ledger (commits), branches and merge behind the Store trait.
//!
//! `MemoryStore` is the deterministic in-memory backend used by every crate's tests.

pub mod job_reads;
mod memory;
pub mod merge;
pub mod snapshot;
mod store;
mod types;

#[cfg(feature = "testkit")]
pub mod testkit;

pub use memory::MemoryStore;
pub use store::{
    SearchHit, Store, check_prop_path, check_prop_value, get_record, prop_matches,
    prop_path_matches, props_mention, records_of,
};
pub use types::{
    BranchInfo, Change, ChangeSet, Choice, Commit, Diff, DiffEntry, Item, ItemValue, MergeConflict,
    MergeOutcome, MergeResolution, NodeVersion, Purge, PurgeBlock, Purged, Ref, Replacement,
    StoreError, VersionPurge,
};
