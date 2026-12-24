//! The upload vault (spec 0051): files people add, the text read from them, perceptions about
//! them, and their attachment to interviews, chats and conflicts as supplementary evidence.
//!
//! An item is a kernel `Document` plus `Source`s (the extracted text), one `FileItem` node of
//! metadata, and the original bytes sealed in `ko-vault`. Everything that already works on
//! sources (sealing, erasure, citations, ingest, conflicts, beliefs, packs) works on uploads.

mod chunks;
mod detect;
mod docs;
mod entries;
mod error;
mod files;
mod item;
mod media;
mod parse;
mod search;
mod space;
mod types;
mod uploads;
mod video;

/// Video bytes are stored and read in pieces of this many bytes: a range read touches only
/// the pieces it needs.
pub use chunks::CHUNK as CHUNK_BYTES;
pub use docs::{
    DEFAULT_MAX_VERSIONS, DocError, DocKind, DocState, MAX_NOTE_CHARS, NewDocument, Origin, Saved,
    VersionInfo, VersionText,
};
pub use entries::{
    EntryChange, EntryChanges, EntryFilter, EntryInfo, EntryKind, EntryRow, EntrySaved, EntryState,
    EntryView, MAX_ENTRY_NAME_CHARS, MAX_ENTRY_PAGE_BYTES, MAX_ENTRY_TEXT_BYTES, NewEntry,
};
pub use error::FilesError;
pub use files::{Changed, Files, MAX_REQUEUES, Prepared, Stuck};
pub use media::{
    DEFAULT_MIN_FREE_BYTES, MAX_VIDEO_CAP, MediaConfig, MediaJobGuard, MediaSettings,
    TimedParagraph, begin_media_job, format_time, media_jobs_running, parse_marker,
    sweep_media_leftovers, timed_paragraphs,
};
pub use search::{
    FileGroup, FileHit, FilePage, FilePos, FileQuery, FileSort, Match, ReadState, SearchIn,
    TypeTerm, file_group,
};
pub use space::{FreeSpaceProbe, NO_SPACE_MESSAGE, NoSpace};
pub use types::{
    Attachments, Erased, Extracted, Extraction, Item, ItemFilter, ItemId, Limits, Perception,
    PerceptionScope, Placement, PlacementKind, SourceQuote, Target, ThreadId, TurnId, Upload,
    Uploaded,
};
pub use uploads::{
    NewUpload, OpenUploads, PART_BYTES, SESSION_TTL, UploadError, UploadId, UploadState,
};
pub use video::{ContentReader, FrameDescriber, FrameInfo, MediaInfo, MediaLimits};
