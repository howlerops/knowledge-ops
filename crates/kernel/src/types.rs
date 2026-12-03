//! The fixed kernel ontology as typed structs. Each converts to and from a graph `Node`.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::belief::LogOdds;
use crate::graph::{KernelType, TypeName};
use crate::ids::*;
use crate::label::LabelSet;
use crate::ledger::CommitId;

macro_rules! kernel_type {
    ($name:ident) => {
        impl KernelType for $name {
            const TYPE: &'static str = stringify!($name);
            fn node_id(&self) -> NodeId {
                self.id.into()
            }
        }
    };
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub id: PersonId,
    pub display_name: String,
    pub email: Option<String>,
    pub manager: Option<PersonId>,
    pub locale: Option<String>,
}
kernel_type!(Person);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Team {
    pub id: TeamId,
    pub name: String,
}
kernel_type!(Team);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Role {
    pub id: RoleId,
    pub name: String,
    /// Sensitivity labels that holders of this role are cleared to see.
    #[serde(default)]
    pub clearances: LabelSet,
}
kernel_type!(Role);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalKind {
    Goal,
    Objective,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Goal {
    pub id: GoalId,
    pub kind: GoalKind,
    pub title: String,
    pub description: String,
    pub parent: Option<GoalId>,
}
kernel_type!(Goal);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    InterviewTurn,
    DocumentChunk,
    Message,
    Issue,
    PullRequest,
    Upload,
    AgentNote,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceContent {
    /// `language` is a BCP 47 tag, e.g. "en".
    Inline { text: String, language: String },
    /// Encrypted under the source's own key (`ko-vault`). Only the graph produces and opens
    /// this; callers above the graph see `Inline` or `Shredded`.
    Sealed {
        sealed: SealedText,
        language: String,
    },
    /// Erased; tombstone only.
    Shredded { at: DateTime<Utc> },
}

/// A ciphertext envelope as stored in the graph: base64 strings, no key material.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedText {
    pub nonce: String,
    pub ciphertext: String,
    pub alg: String,
}

impl std::fmt::Debug for SealedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedText")
            .field("alg", &self.alg)
            .field("len", &self.ciphertext.len())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub id: SourceId,
    pub kind: SourceKind,
    pub uri: Option<String>,
    pub content: SourceContent,
    pub author: Option<PersonId>,
    pub captured_at: DateTime<Utc>,
}
kernel_type!(Source);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub id: DocumentId,
    pub title: String,
    pub uri: Option<String>,
    pub connector: Option<String>,
    pub mime: Option<String>,
}
kernel_type!(Document);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterviewMode {
    Text,
    Voice,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterviewStatus {
    Proposed,
    AwaitingApproval,
    Scheduled,
    Active,
    Completed,
    Declined,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Interview {
    pub id: InterviewId,
    pub interviewee: PersonId,
    pub mode: InterviewMode,
    pub status: InterviewStatus,
    pub topic: String,
    pub language: String,
    pub created_at: DateTime<Utc>,
    pub consent_at: Option<DateTime<Utc>>,
}
kernel_type!(Interview);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionStatus {
    Open,
    Asked,
    Answered,
    Dropped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub id: QuestionId,
    pub text: String,
    pub status: QuestionStatus,
    pub priority: f64,
    pub target: Option<NodeId>,
}
kernel_type!(Question);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub id: AnswerId,
    pub question: QuestionId,
    pub interview: Option<InterviewId>,
    pub source: SourceId,
    pub text: String,
}
kernel_type!(Answer);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    Fact,
    Perception,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimStatus {
    Active,
    Retracted,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimObject {
    Node(NodeId),
    Value(serde_json::Value),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    pub id: ClaimId,
    pub subject: NodeId,
    pub predicate: String,
    pub object: ClaimObject,
    pub statement: String,
    pub kind: ClaimKind,
    pub status: ClaimStatus,
    pub belief: LogOdds,
    pub confidential: bool,
    pub asserted_at: DateTime<Utc>,
}
kernel_type!(Claim);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictStatus {
    Open,
    InReview,
    Resolved,
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Resolution {
    pub winner: Option<ClaimId>,
    pub note: String,
    pub resolved_by: PersonId,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conflict {
    pub id: ConflictId,
    pub claims: Vec<ClaimId>,
    pub status: ConflictStatus,
    pub owner: Option<PersonId>,
    pub summary: String,
    pub resolution: Option<Resolution>,
    pub opened_at: DateTime<Utc>,
}
kernel_type!(Conflict);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeKind {
    Tenant,
    Team(TeamId),
    PersonProfile(PersonId),
    PersonPrivate(PersonId),
    Entity(NodeId),
    /// A private scope shared by an explicit set of people (a chat thread). Only members may
    /// act on resources in it; no role grants an exception.
    People(BTreeSet<PersonId>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scope {
    pub id: ScopeId,
    pub kind: ScopeKind,
    pub name: String,
}
kernel_type!(Scope);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackTarget {
    Tenant,
    Node(NodeId),
    Type(TypeName),
    Goal(GoalId),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pack {
    pub id: PackId,
    pub scope: ScopeId,
    pub target: PackTarget,
    pub label_set: LabelSet,
    pub summary: String,
    pub citations: Vec<ClaimId>,
    pub open_conflicts: Vec<ConflictId>,
    pub built_at: DateTime<Utc>,
    pub built_from: CommitId,
}
kernel_type!(Pack);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    OnDemand,
    Schedule { cron: String },
    GraphEvent { event: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    App,
    Slack { channel: String },
    Mcp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skill {
    pub id: SkillId,
    pub name: String,
    pub instructions: String,
    pub tools: Vec<String>,
    pub triggers: Vec<Trigger>,
    pub delivery: Vec<Delivery>,
    pub actions: Vec<String>,
    pub audience_roles: Vec<RoleId>,
    pub enabled: bool,
}
kernel_type!(Skill);

/// Names of all kernel node types (the structs implementing `KernelType`).
pub const KERNEL_TYPES: &[&str] = &[
    "Person",
    "Team",
    "Role",
    "Goal",
    "Source",
    "Document",
    "Interview",
    "Question",
    "Answer",
    "Claim",
    "Conflict",
    "Scope",
    "Pack",
    "Skill",
];
