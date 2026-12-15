//! Public data types of the chat crate.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use ko_answer::{AnswerError, Intent, Outcome, Step};
use ko_graph::GraphError;
use ko_kernel::{ClaimId, KernelError, KernelType, NodeId, PersonId, SourceId};
use ko_models::ModelError;
use ko_policy::PolicyError;
use ko_store::{Commit, StoreError};
use serde::{Deserialize, Serialize};

macro_rules! id_type {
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

id_type!(ThreadId, TurnId, MemoryId, ProposalId);

macro_rules! node_type {
    ($name:ident) => {
        impl KernelType for $name {
            const TYPE: &'static str = stringify!($name);
            fn node_id(&self) -> NodeId {
                self.id.into()
            }
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadRole {
    Owner,
    Participant,
    Viewer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    /// Empty until the first turn names it.
    pub title: String,
    pub owner: PersonId,
    pub participants: BTreeSet<PersonId>,
    pub viewers: BTreeSet<PersonId>,
    /// Summary of the turns before `summarised_through`; filled on read, only when the reader
    /// may see every turn it covers. It is stored on a separate labelled node.
    pub summary: Option<String>,
    pub summarised_through: usize,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Set on a thread made from another one (spec 0227); `None` for every other thread, and
    /// for threads stored before the field existed.
    #[serde(default)]
    pub origin: Option<Origin>,
}
node_type!(Thread);

/// How a thread was made from another one (ADR 0023).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginKind {
    /// Branch from here: the readable turns up to one turn were copied.
    Branch,
    /// New chat from here: a summary of the readable turns up to one turn is carried.
    Split,
    /// A side chat anchored to one turn (spec 0231): it lives in the parent's own scope.
    Side,
}

/// Where a thread came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub kind: OriginKind,
    pub parent: ThreadId,
    /// The parent's turn the thread was made from (a side chat's anchor).
    pub turn: TurnId,
    /// That turn's index in the parent.
    pub at_index: usize,
    /// Branch and Split only: the scope made for the parent's audience (ADR 0023 rule 2), if
    /// the parent had other members. Deleted with this thread.
    #[serde(default)]
    pub audience: Option<ko_kernel::ScopeId>,
}

/// Which kind of fork to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkMode {
    Branch,
    Split,
}

/// The result of `ChatEngine::fork`.
#[derive(Debug, Clone, PartialEq)]
pub struct Forked {
    pub thread: Thread,
    /// Turns copied (Branch) or summarised (Split).
    pub carried: usize,
    /// Turns up to `at` the forker could not read, or whose answers they can no longer read.
    pub left_out: usize,
}

impl Thread {
    /// Everyone in the thread's private scope.
    pub fn members(&self) -> BTreeSet<PersonId> {
        let mut all: BTreeSet<PersonId> = self.participants.union(&self.viewers).copied().collect();
        all.insert(self.owner);
        all
    }

    pub fn role_of(&self, person: PersonId) -> Option<ThreadRole> {
        if self.owner == person {
            Some(ThreadRole::Owner)
        } else if self.participants.contains(&person) {
            Some(ThreadRole::Participant)
        } else if self.viewers.contains(&person) {
            Some(ThreadRole::Viewer)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub id: TurnId,
    pub thread: ThreadId,
    pub index: usize,
    pub asker: PersonId,
    pub message: String,
    pub standalone_question: String,
    pub intent: Intent,
    /// The stated fact, correction or preference the router found in the message.
    #[serde(default)]
    pub noted: Option<String>,
    pub steps: Vec<Step>,
    pub outcome: Outcome,
    pub focus: Vec<NodeId>,
    pub at: DateTime<Utc>,
    /// Set on a turn that brought a side chat back into its parent (spec 0231).
    #[serde(default)]
    pub from_side: Option<FromSide>,
}
node_type!(Turn);

/// The side chat a bring-back turn summarises (spec 0231).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FromSide {
    pub thread: ThreadId,
    /// Who asked the summarised turns (for erasure).
    pub askers: BTreeSet<PersonId>,
    /// What the summarised answers drew on (claims, conflicts, packs; no text), so the turn is
    /// left out of later context once a reader can no longer read all of it (spec 0218), and
    /// the purge finds it when one of those claims is erased.
    #[serde(default)]
    pub drew_on: Vec<ko_answer::Answered>,
}

/// A side chat as `ChatEngine::sides_of` lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct SideSummary {
    pub thread: Thread,
    /// The parent's turn the side chat is anchored to.
    pub anchor: TurnId,
    /// The side chat's turns the caller can read.
    pub turns: usize,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum TurnView {
    Visible(Turn),
    /// The reader may not see this turn: index, asker and time only.
    Hidden {
        index: usize,
        asker: PersonId,
        at: DateTime<Utc>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThreadView {
    pub thread: Thread,
    pub role: ThreadRole,
    pub turns: Vec<TurnView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    AboutMe,
    Preference,
    WorkingContext,
}

impl MemoryKind {
    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '-'], "_")
            .as_str()
        {
            "about_me" => Some(MemoryKind::AboutMe),
            "preference" => Some(MemoryKind::Preference),
            "working_context" => Some(MemoryKind::WorkingContext),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub id: MemoryId,
    pub person: PersonId,
    pub kind: MemoryKind,
    pub text: String,
    pub from_thread: Option<ThreadId>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
node_type!(Memory);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    Statement,
    Correction { claim: ClaimId },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Offered,
    Saved { source: SourceId },
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureProposal {
    pub id: ProposalId,
    pub thread: ThreadId,
    pub turn: TurnId,
    pub person: PersonId,
    pub text: String,
    pub kind: ProposalKind,
    pub status: ProposalStatus,
}
node_type!(CaptureProposal);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rating {
    Helpful,
    NotHelpful,
}

/// One person's rating of one turn (stored in the thread's scope).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Feedback {
    pub id: NodeId,
    pub thread: ThreadId,
    pub turn: TurnId,
    pub person: PersonId,
    pub rating: Rating,
    pub comment: Option<String>,
    pub at: DateTime<Utc>,
}
node_type!(Feedback);

/// Per-person chat settings (stored in the person's private scope).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatSettings {
    pub id: NodeId,
    pub person: PersonId,
    pub memory_enabled: bool,
}
node_type!(ChatSettings);

/// How often a subject has been the subject of an answered question. Internal: no person,
/// thread or wording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopicStats {
    pub id: NodeId,
    pub subject: NodeId,
    pub count: u64,
}
node_type!(TopicStats);

/// The summary of a thread's older turns, labelled with the union of what they cite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ThreadSummary {
    pub id: NodeId,
    pub thread: ThreadId,
    pub text: String,
    pub through: usize,
}
node_type!(ThreadSummary);

/// The summary a new chat from here carries (spec 0227), labelled with the union of what the
/// summarised turns carry and scoped like a branch's copies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct CarriedSummary {
    pub id: NodeId,
    pub thread: ThreadId,
    pub text: String,
    /// Who asked the summarised turns (for erasure).
    pub askers: BTreeSet<PersonId>,
    /// What the summarised answers drew on (claims, conflicts, packs; no text), so the summary
    /// is left out once a reader can no longer read all of it (spec 0218).
    #[serde(default)]
    pub drew_on: Vec<ko_answer::Answered>,
}
node_type!(CarriedSummary);

/// The result of `ChatEngine::ask`.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub turn: Turn,
    /// Offered when the message stated a fact or a correction. Nothing is saved yet.
    pub capture: Option<CaptureProposal>,
}

#[derive(Debug, Clone)]
pub struct Saved {
    pub source: SourceId,
    pub claim: Option<ClaimId>,
    pub commit: Commit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatConfig {
    /// Visible turns passed as history; more than twice this many turns are summarised.
    pub history_turns: usize,
    pub answer_chars_in_history: usize,
    /// Per person; the oldest is dropped beyond this.
    pub max_memories: usize,
    pub memories_in_context: usize,
}

impl Default for ChatConfig {
    fn default() -> Self {
        Self {
            history_turns: 6,
            answer_chars_in_history: 1200,
            max_memories: 200,
            memories_in_context: 8,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Answer(#[from] AnswerError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error(transparent)]
    Policy(#[from] PolicyError),
    #[error("unknown thread {0}")]
    UnknownThread(ThreadId),
    #[error("unknown turn {0}")]
    UnknownTurn(TurnId),
    #[error("unknown memory {0}")]
    UnknownMemory(MemoryId),
    #[error("unknown proposal {0}")]
    UnknownProposal(ProposalId),
    #[error("only the owner of the thread may do that")]
    NotOwner,
    #[error("the owner cannot be removed, demoted or added as another role")]
    OwnerImmutable,
    #[error("viewers may read but not act")]
    ReadOnly,
    #[error("claim {0} is not cited by that turn")]
    NotCited(ClaimId),
    #[error("proposal {0} was already decided")]
    AlreadyDecided(ProposalId),
    #[error("only a person may do that")]
    NotAPerson,
    #[error("the message is empty")]
    EmptyMessage,
    #[error("the text is longer than {0} characters")]
    TextTooLong(usize),
    #[error("unknown person {0}")]
    UnknownPerson(PersonId),
    #[error("a person's context may only act on their own turns here")]
    NotAllowed,
    #[error("there is no turn the caller can read to carry into a new thread")]
    NothingToCarry,
    /// The ask was stopped before its turn began to be stored (spec 0229): nothing was stored.
    #[error("the answer was stopped")]
    Stopped,
    /// A side chat has its parent's audience: it is shared and unshared with the parent only.
    #[error("a side chat follows its parent's sharing")]
    SideFollowsParent,
    /// The thread is not a side chat.
    #[error("the thread is not a side chat")]
    NotASide,
    /// The side chat has no turn the caller can read to bring back.
    #[error("there is no turn the caller can read to bring back")]
    NothingToBring,
}

/// Where a [`Stop`] stands: an ask still running, stopped, or past the point of no return
/// (its turn began to be stored).
const RUNNING: u8 = 0;
const STOPPED: u8 = 1;
const STORING: u8 = 2;

struct StopInner {
    state: std::sync::atomic::AtomicU8,
    signal: tokio::sync::watch::Sender<bool>,
}

impl Default for StopInner {
    fn default() -> Self {
        Self {
            state: std::sync::atomic::AtomicU8::new(RUNNING),
            signal: tokio::sync::watch::Sender::new(false),
        }
    }
}

/// Asks a running `ask` to stop (spec 0229). Cloning shares the signal.
///
/// A stop counts only until the ask begins to store its turn: from then on the turn is stored
/// and the ask ends normally, and [`Stop::try_stop`] reports that the stop came too late.
#[derive(Clone, Default)]
pub struct Stop {
    inner: std::sync::Arc<StopInner>,
}

impl fmt::Debug for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stop")
            .field("stopped", &self.is_stopped())
            .field("storing", &self.is_storing())
            .finish()
    }
}

impl Stop {
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the ask to stop. Does nothing once its turn began to be stored.
    pub fn stop(&self) {
        let _ = self.try_stop();
    }

    /// Like [`Stop::stop`], and says whether the stop counts: `false` when the ask already began
    /// to store its turn (the turn will be stored). Stopping twice counts both times.
    pub fn try_stop(&self) -> bool {
        use std::sync::atomic::Ordering;
        match self.inner.state.compare_exchange(
            RUNNING,
            STOPPED,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => {
                self.inner.signal.send_replace(true);
                true
            }
            Err(now) => now == STOPPED,
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.inner.state.load(std::sync::atomic::Ordering::SeqCst) == STOPPED
    }

    /// Whether the ask began to store its turn, after which a stop no longer counts.
    pub fn is_storing(&self) -> bool {
        self.inner.state.load(std::sync::atomic::Ordering::SeqCst) == STORING
    }

    /// Marks that storing begins. `false` when the ask was stopped first: it must then store
    /// nothing. Called by `ChatEngine::ask_stoppable`.
    pub fn begin_storing(&self) -> bool {
        use std::sync::atomic::Ordering;
        match self.inner.state.compare_exchange(
            RUNNING,
            STORING,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => true,
            Err(now) => now == STORING,
        }
    }

    /// Resolves once `stop` was called (and counted).
    pub async fn stopped(&self) {
        let mut rx = self.inner.signal.subscribe();
        if rx.wait_for(|stopped| *stopped).await.is_err() {
            // The sender lives as long as `self`; this is never reached.
            std::future::pending::<()>().await;
        }
    }
}
