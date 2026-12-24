//! Errors of the upload vault. None carries file content or a file name.

use ko_graph::GraphError;
use ko_kernel::KernelError;
use ko_models::ModelError;
use ko_policy::PolicyError;
use ko_store::StoreError;
use ko_vault::VaultError;

use crate::types::ItemId;

#[derive(Debug, thiserror::Error)]
pub enum FilesError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Policy(#[from] PolicyError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error(transparent)]
    Model(#[from] ModelError),
    /// The item does not exist, was erased, or the caller may not read it (the same answer
    /// for all three, so existence never leaks).
    #[error("unknown file: {0}")]
    UnknownItem(ItemId),
    /// The caller is not a person (system, skill and connector actors cannot upload or share).
    #[error("only a person can do this")]
    NotAPerson,
    /// The caller may read the item but this change is for the uploader (or an admin).
    #[error("only the uploader can do this")]
    NotUploader,
    #[error("the file is empty")]
    Empty,
    #[error("the file is {size} bytes; the limit is {limit}")]
    TooLarge { size: usize, limit: usize },
    /// The place the file was to go does not exist or the caller may not use it.
    #[error("unknown or unavailable place for the file")]
    BadPlacement,
    /// A thread member with read-only access cannot add files.
    #[error("read-only access")]
    ReadOnly,
    /// A label was removed by someone who is not cleared for it.
    #[error("not cleared to remove label `{0}`")]
    NotCleared(String),
    /// A label was added (at upload or by relabelling) by someone who is not cleared for it.
    /// Such a file would disappear from the person who added it: the clearance check on a
    /// read has no exception for authorship, so nobody adds a label they could not read.
    #[error("not cleared for label `{0}`, so it cannot be added to a file")]
    LabelNotHeld(String),
    /// A share would not widen the item (it would narrow it, or change nothing).
    #[error("sharing can only widen who sees a file: {0}")]
    NotWider(&'static str),
    /// Sensitivity labels cannot be put on a shared entry (spec 0235).
    #[error("a shared entry has no labels")]
    EntryLabels,
    #[error("the target does not exist or the caller may not use it")]
    BadTarget,
    #[error("the perception is empty")]
    EmptyPerception,
    /// The stored bytes are gone (erased) or unreadable.
    #[error("the file's content is no longer available")]
    ContentGone,
    /// Transcription failed for a reason that may pass; the caller retries the job.
    #[error("transcription failed, will retry")]
    Transcription,
    #[error("stored item is damaged: {0}")]
    Corrupt(String),
}
