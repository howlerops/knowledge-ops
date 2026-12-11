//! The upload vault (spec 0051): files people add, the text read from them, perceptions about
//! them, and their attachment to interviews, chats and conflicts as supplementary evidence.
//!
//! An item is a kernel `Document` plus `Source`s (the extracted text), one `FileItem` node of
//! metadata, and the original bytes sealed in `ko-vault`. Everything that already works on
//! sources (sealing, erasure, citations, ingest, conflicts, beliefs, packs) works on uploads.

mod detect;
mod docs;
mod error;
mod files;
mod item;
mod parse;
mod search;
mod types;

pub use docs::{
    DEFAULT_MAX_VERSIONS, DocError, DocKind, DocState, MAX_NOTE_CHARS, NewDocument, Origin, Saved,
    VersionInfo, VersionText,
};
pub use error::FilesError;
pub use files::{Changed, Files};
pub use search::{
    FileGroup, FileHit, FilePage, FilePos, FileQuery, FileSort, Match, ReadState, SearchIn,
    TypeTerm, file_group,
};
pub use types::{
    Attachments, Erased, Extracted, Extraction, Item, ItemFilter, ItemId, Limits, Perception,
    PerceptionScope, Placement, PlacementKind, Target, ThreadId, TurnId, Upload, Uploaded,
};
