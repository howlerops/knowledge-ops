//! Errors of the runtime and worker.

use ko_answer::AnswerError;
use ko_belief::BeliefError;
use ko_chat::ChatError;
use ko_conflict::ConflictError;
use ko_connectors::ConnectorError;
use ko_control::ControlError;
use ko_files::FilesError;
use ko_graph::GraphError;
use ko_index::IndexError;
use ko_interview::{IngestError, InterviewError};
use ko_kernel::{KernelError, TenantId};
use ko_models::ModelError;
use ko_ontology::OntologyError;
use ko_packs::PackError;
use ko_policy::PolicyError;
use ko_skills::SkillError;
use ko_store::StoreError;
use ko_vault::VaultError;

use crate::queue::QueueError;

/// Everything that can go wrong when composing or running the engines.
#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error(transparent)]
    Control(#[from] ControlError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Policy(#[from] PolicyError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Ontology(#[from] OntologyError),
    #[error(transparent)]
    Belief(#[from] BeliefError),
    #[error(transparent)]
    Conflict(#[from] ConflictError),
    #[error(transparent)]
    Interview(#[from] InterviewError),
    #[error(transparent)]
    Ingest(#[from] IngestError),
    #[error(transparent)]
    Answer(#[from] AnswerError),
    #[error(transparent)]
    Connector(#[from] ConnectorError),
    #[error(transparent)]
    Skill(#[from] SkillError),
    #[error(transparent)]
    Chat(#[from] ChatError),
    #[error(transparent)]
    Pack(#[from] PackError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error(transparent)]
    Queue(#[from] QueueError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error(transparent)]
    Files(#[from] FilesError),
    #[error("this runtime has no vault, so it cannot store uploaded files")]
    NoVault,
    #[error("unknown connector: {0}")]
    UnknownConnector(String),
    #[error("unknown tenant: {0}")]
    UnknownTenant(TenantId),
    /// A delayed pack refresh (spec 0164) ran, but the model gave no summary for this many
    /// packs: they stand as they were, and the job fails so the queue runs it again.
    #[error("{0} pack summaries could not be had from the model; the refresh will be run again")]
    PacksNotBuilt(usize),
}

type Dyn<'a> = &'a (dyn std::error::Error + 'static);

/// The one error an engine error wraps, if it wraps one. Implemented by an exhaustive
/// `match` (no wildcard) per type, through [`wraps!`]: a variant added to any of these
/// enums does not compile here until it is sorted into "wrapping" or "terminal". This is
/// how the walk in [`RuntimeError::is_head_moved`] cannot fall behind. (`Error::source`
/// cannot be used: the `#[error(transparent)]` variants skip the error they wrap.)
trait Wraps {
    fn wrapped(&self) -> Option<Dyn<'_>>;
}

/// `wraps!(Type; wrapping [Variant, ...]; terminal [Variant, ...])`. A wrapping variant has
/// one field, an error. A terminal one holds no error that can hold a store error (any
/// shape: unit, tuple or struct).
macro_rules! wraps {
    ($ty:ty; wrapping [$($w:ident),* $(,)?]; terminal [$($t:ident),* $(,)?]) => {
        impl Wraps for $ty {
            fn wrapped(&self) -> Option<Dyn<'_>> {
                match self {
                    $(Self::$w(inner) => Some(inner),)*
                    $(Self::$t { .. } => None,)*
                }
            }
        }
    };
}

wraps!(GraphError; wrapping [Store];
    terminal [Policy, Kernel, UnknownPerson, UnknownRole, UnknownSource, BranchRequired,
              NotSystem, UnknownScope, Vault, VaultMissing]);
wraps!(OntologyError; wrapping [Store]; terminal [Model, Invalid, Kernel, BadSlug]);
wraps!(BeliefError; wrapping [Graph, Store];
    terminal [Kernel, UnknownClaim, UnknownConflict, Ontology]);
wraps!(ConflictError; wrapping [Graph, Store];
    terminal [Model, Kernel, UnknownConflict, NotInConflict, AlreadyResolved, NotOwner]);
wraps!(PackError; wrapping [Graph, Store]; terminal [Model, Kernel, UnknownScope]);
wraps!(AnswerError; wrapping [Graph, Store, Ontology, Pack];
    terminal [Model, Kernel, EmptyQuestion]);
wraps!(ChatError; wrapping [Graph, Store, Answer];
    terminal [Model, Kernel, Policy, UnknownThread, UnknownTurn, UnknownMemory, UnknownProposal,
              NotOwner, OwnerImmutable, ReadOnly, NotCited, AlreadyDecided, NotAPerson,
              EmptyMessage, TextTooLong, UnknownPerson, NotAllowed, NothingToCarry, Stopped,
              SideFollowsParent, NotASide, NothingToBring]);
wraps!(InterviewError; wrapping [Graph, Store, Ontology];
    terminal [Model, Kernel, Policy, UnknownInterview, UnknownQuestion, NotInterviewee,
              WrongStatus, ConsentRequired, RateLimited]);
wraps!(IngestError; wrapping [Graph, Store, Ontology, Conflict, Belief, Pack];
    terminal [Model, Kernel, UnknownSource]);
wraps!(SkillError; wrapping [Graph, Store, Answer, Conflict, Interview];
    terminal [Model, Policy, Kernel, Invalid, UnknownSkill, Disabled, NotInAudience]);
wraps!(FilesError; wrapping [Graph, Store];
    terminal [Policy, Vault, Kernel, Model, UnknownItem, NotAPerson, NotUploader, Empty,
              TooLarge, BadPlacement, ReadOnly, NotCleared, LabelNotHeld, NotWider, EntryLabels, BadTarget,
              EmptyPerception, ContentGone, Transcription, Corrupt]);
wraps!(ConnectorError; wrapping [Graph, Store];
    terminal [Http, Status, RateLimited, InvalidResponse, Kernel, UnknownScope]);
wraps!(IndexError; wrapping [Store]; terminal [Model, Kernel, NotSystem, EmbeddingCount, Text,
                             TextPurgeIncomplete]);
wraps!(RuntimeError;
    wrapping [Store, Graph, Ontology, Belief, Conflict, Interview, Ingest, Answer, Connector,
              Skill, Chat, Pack, Files, Index];
    terminal [Control, Policy, Model, Kernel, Queue, Vault, NoVault, UnknownConnector,
              UnknownTenant, PacksNotBuilt]);

/// Whether `e`, or any error it wraps, is `StoreError::HeadMoved`.
fn moved(e: Dyn<'_>) -> bool {
    macro_rules! ladder {
        ($($ty:ty),* $(,)?) => {
            $(if let Some(x) = e.downcast_ref::<$ty>() {
                return x.wrapped().is_some_and(moved);
            })*
        };
    }
    if let Some(s) = e.downcast_ref::<StoreError>() {
        return matches!(s, StoreError::HeadMoved { .. });
    }
    ladder!(
        RuntimeError,
        GraphError,
        OntologyError,
        BeliefError,
        ConflictError,
        PackError,
        AnswerError,
        ChatError,
        InterviewError,
        IngestError,
        SkillError,
        FilesError,
        ConnectorError,
        IndexError,
    );
    // A type this table does not know: follow its own source chain.
    e.source().is_some_and(moved)
}

impl RuntimeError {
    /// Whether this error is another writer having moved the branch head under a commit
    /// pinned to the head it read (`StoreError::HeadMoved`, however deeply an engine wrapped
    /// it). Such a failure is a lost race, not a failure of the work: the same work can be run
    /// again against the new head. See [`crate::Worker::run_once`].
    ///
    /// The walk is structural: it follows every wrapping variant of every engine error by an
    /// exhaustive `match`, so a variant added to an engine error breaks the build here instead
    /// of silently turning lost races into job failures.
    pub fn is_head_moved(&self) -> bool {
        moved(self)
    }
}
