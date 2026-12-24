//! Public types of the upload vault.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ko_kernel::{
    ClaimId, ConflictId, DocumentId, InterviewId, LabelSet, NodeId, PersonId, SourceId, TeamId,
};
use serde::{Deserialize, Serialize};

macro_rules! node_id_type {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => {$(
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(NodeId);

        impl $name {
            pub fn new() -> Self {
                Self(NodeId::new())
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                NodeId::from_str(s).map(Self)
            }
        }

        impl From<$name> for NodeId {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl From<NodeId> for $name {
            fn from(id: NodeId) -> Self {
                Self(id)
            }
        }
    )*};
}

node_id_type!(
    /// The id of an uploaded item (the id of its `FileItem` node).
    ItemId,
    /// A chat thread. Same value as `ko_chat::ThreadId` (both wrap the thread's node id);
    /// convert with `ThreadId::from(NodeId::from(chat_id))`. `ko-files` sits below `ko-chat`.
    ThreadId,
    /// A chat turn, as `ko_chat::TurnId`.
    TurnId,
);

/// Where an item lives, which decides who can read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// Only the uploader, until shared.
    Personal,
    /// The team (and admins).
    Team(TeamId),
    /// The whole company.
    Company,
    /// Uploaded into an interview: company scope, like the interview's own knowledge.
    Interview(InterviewId),
    /// Uploaded into a chat thread: the thread's readers only.
    Thread(ThreadId),
}

impl Placement {
    /// Whether the text of an item placed here is turned into company claims (ingested) as
    /// soon as it is extracted. Personal and thread items wait until shared or saved.
    pub fn is_ingested(&self) -> bool {
        matches!(
            self,
            Placement::Team(_) | Placement::Company | Placement::Interview(_)
        )
    }
}

/// What a file's text extraction came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Extraction {
    /// Not extracted yet (the worker has the job).
    Pending,
    /// `chars` characters of text in `parts` sources.
    Done { chars: usize, parts: usize },
    /// Stored and attachable, but no text comes from this kind of file (an image, a scanned
    /// PDF, an archive, audio with no transcription available). `why` is plain language.
    None { why: String },
    /// The parser failed or ran past a limit. The file is still stored.
    Failed { why: String },
}

/// An uploaded file as the reader sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: ItemId,
    /// The kernel `Document` the item's text hangs from (`uri` is `upload:<item id>`).
    pub document: DocumentId,
    /// The file name as uploaded.
    pub title: String,
    /// The type decided from the file's content, never from its name or declared type.
    pub mime: String,
    pub size: u64,
    pub uploader: PersonId,
    pub placement: Placement,
    pub labels: LabelSet,
    pub extraction: Extraction,
    /// The sources of the extracted text, in order. Empty until extraction is `Done`.
    pub sources: Vec<SourceId>,
    pub uploaded_at: DateTime<Utc>,
    /// Set on a shared entry (spec 0235): a decision, plan or idea.
    pub entry: Option<crate::entries::EntryInfo>,
}

impl Item {
    /// Whether the item's text is turned into company claims: by where it is placed, and never
    /// for a shared entry, whose text no model reads by itself (spec 0235).
    pub fn is_ingested(&self) -> bool {
        self.entry.is_none() && self.placement.is_ingested()
    }
}

/// The start of a source cut from a file's text, as an answer quotes it (spec 0214):
/// [`Files::quotes`](crate::Files::quotes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceQuote {
    pub source: SourceId,
    /// The item the source was cut from.
    pub item: ItemId,
    /// That item's type (`video/mp4`).
    pub mime: String,
    /// The first characters of the source's text: for a video, the time it was said first
    /// (`[12:40] ...`).
    pub text: String,
}

/// A file to upload.
#[derive(Debug, Clone)]
pub struct Upload {
    pub name: String,
    /// The type the client said; only a hint, never trusted.
    pub declared_mime: Option<String>,
    pub bytes: Vec<u8>,
    pub placement: Placement,
    /// Sensitivity labels the uploader puts on it. The uploader must be cleared for each
    /// (`FilesError::LabelNotHeld` otherwise): a file under a label its uploader cannot read
    /// would be hidden from them.
    pub labels: LabelSet,
    pub now: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Uploaded {
    pub item: Item,
    /// The same bytes were already in this scope; `item` is the existing one and nothing was
    /// written.
    pub duplicate: bool,
}

/// What `Files::extract` did.
#[derive(Debug, Clone, PartialEq)]
pub struct Extracted {
    /// The item after extraction.
    pub item: Item,
    /// This call wrote the sources (false when extraction had already happened).
    pub written: bool,
}

/// What `Files::erase` did. The caller settles beliefs and packs for `commits` and drops the
/// retracted claims from the index.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Erased {
    pub retracted_claims: Vec<ClaimId>,
    /// Commits on `main` the erasure made (one per source, one for the item).
    pub commits: Vec<ko_kernel::CommitId>,
    pub sources_erased: usize,
}

/// A perception about an item: someone's view, never a fact.
#[derive(Debug, Clone, PartialEq)]
pub struct Perception {
    pub claim: ClaimId,
    pub author: Option<PersonId>,
    pub text: String,
    pub at: DateTime<Utc>,
}

/// Who may read a perception.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerceptionScope {
    /// The item's own scope (the default).
    Item,
    /// The author only.
    Personal,
    /// A team the author belongs to.
    Team(TeamId),
    /// The whole company.
    Company,
}

/// Something an item can be attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    Interview(InterviewId),
    Thread(ThreadId),
    Turn(TurnId),
    /// Evidence in a conflict, optionally for one side (a claim of the conflict).
    Conflict {
        conflict: ConflictId,
        side: Option<ClaimId>,
    },
}

/// The items attached to a target, as one reader sees them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Attachments {
    /// Items the reader may read.
    pub items: Vec<Item>,
    /// Attached items the reader may not read ("an attachment you don't have access to").
    pub hidden: usize,
}

/// Which items `Files::list` returns. Every field narrows; the default lists everything the
/// reader may see.
#[derive(Debug, Clone, Default)]
pub struct ItemFilter {
    pub uploader: Option<PersonId>,
    /// `Personal`, `Company`, ... compared by kind (the team or thread is ignored).
    pub placement: Option<PlacementKind>,
    /// Case-insensitive part of the file name.
    pub name_contains: Option<String>,
    /// For example `application/pdf` or `audio/`.
    pub mime_prefix: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlacementKind {
    Personal,
    Team,
    Company,
    Interview,
    Thread,
}

impl Placement {
    pub fn kind(&self) -> PlacementKind {
        match self {
            Placement::Personal => PlacementKind::Personal,
            Placement::Team(_) => PlacementKind::Team,
            Placement::Company => PlacementKind::Company,
            Placement::Interview(_) => PlacementKind::Interview,
            Placement::Thread(_) => PlacementKind::Thread,
        }
    }
}

/// Limits on what is accepted and what a parser may produce.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Largest file (25 MB).
    pub max_bytes: usize,
    /// Most text an extraction may produce (5 MB). More is a failure, not a truncation.
    pub max_text_bytes: usize,
    /// A zip (DOCX) whose parts expand more than this many times is refused (100).
    pub max_zip_ratio: u64,
    /// Longest a parser may run before the item is marked failed (30 s).
    pub parse_timeout: Duration,
    /// Characters per source (2000).
    pub chunk_chars: usize,
    /// Most pages read from a PDF (2000).
    pub max_pdf_pages: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 25 * 1024 * 1024,
            max_text_bytes: 5 * 1024 * 1024,
            max_zip_ratio: 100,
            parse_timeout: Duration::from_secs(30),
            chunk_chars: 2000,
            max_pdf_pages: 2000,
        }
    }
}
