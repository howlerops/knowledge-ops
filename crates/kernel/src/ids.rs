//! Typed identifiers. Each is a `Copy` newtype over a UUID serialised as a plain UUID string.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! define_ids {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => {$(
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// A fresh time-ordered (UUID v7) id.
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }
            pub fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }
            pub fn as_uuid(&self) -> Uuid {
                self.0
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
                Uuid::parse_str(s).map(Self)
            }
        }
    )*};
}

macro_rules! node_id_conversions {
    ($($name:ident),* $(,)?) => {$(
        impl From<$name> for NodeId {
            fn from(id: $name) -> Self {
                NodeId::from_uuid(id.as_uuid())
            }
        }
        impl From<NodeId> for $name {
            fn from(id: NodeId) -> Self {
                $name::from_uuid(id.as_uuid())
            }
        }
    )*};
}

define_ids!(
    TenantId,
    NodeId,
    EdgeId,
    AgentId,
    PersonId,
    TeamId,
    RoleId,
    GoalId,
    SourceId,
    DocumentId,
    InterviewId,
    QuestionId,
    AnswerId,
    ClaimId,
    ConflictId,
    PackId,
    ScopeId,
    SkillId,
);

node_id_conversions!(
    PersonId,
    TeamId,
    RoleId,
    GoalId,
    SourceId,
    DocumentId,
    InterviewId,
    QuestionId,
    AnswerId,
    ClaimId,
    ConflictId,
    PackId,
    ScopeId,
    SkillId,
);
