//! Ledger metadata: commits, branches and their causes.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ctx::Actor;
use crate::error::KernelError;
use crate::ids::{AgentId, InterviewId, SkillId, SourceId};

/// Opaque commit identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommitId(String);

impl CommitId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A validated branch name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct BranchName(String);

impl BranchName {
    /// 1 to 128 characters from `[A-Za-z0-9._/-]`, not starting or ending with `/`,
    /// with no `..` and no `//`.
    pub fn new(name: &str) -> Result<Self, KernelError> {
        let chars_ok = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'));
        let ok = !name.is_empty()
            && name.len() <= 128
            && chars_ok
            && !name.starts_with('/')
            && !name.ends_with('/')
            && !name.contains("..")
            && !name.contains("//");
        if ok {
            Ok(Self(name.to_owned()))
        } else {
            Err(KernelError::InvalidBranchName(name.to_owned()))
        }
    }

    pub fn main() -> Self {
        Self("main".to_owned())
    }

    pub fn is_main(&self) -> bool {
        self.0 == "main"
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BranchName {
    type Error = KernelError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        BranchName::new(&value)
    }
}

impl fmt::Display for BranchName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a commit happened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    Interview(InterviewId),
    Connector { name: String },
    Agent(AgentId),
    Skill(SkillId),
    Human,
    System { job: String },
}

/// Metadata attached to every ledger commit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommitMeta {
    pub actor: Actor,
    pub cause: Cause,
    pub message: String,
    pub derived_from: Vec<SourceId>,
    pub at: DateTime<Utc>,
}
