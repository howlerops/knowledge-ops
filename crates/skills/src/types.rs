//! Public value types, validation, the action registry and the ready-made brief.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_kernel::{CommitId, Delivery, PersonId, RoleId, Skill, SkillId, TenantId, Trigger};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Graph tools a skill may declare.
pub const TOOLS: &[&str] = &[
    "ask",
    "search",
    "list_conflicts",
    "list_questions",
    "recent_changes",
];
/// Graph events a skill may be triggered by.
pub const EVENTS: &[&str] = &["conflict.opened", "claim.added", "question.opened"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillIssue {
    #[error("the skill has no name")]
    EmptyName,
    #[error("the skill has no instructions")]
    EmptyInstructions,
    #[error("unknown tool: {0}")]
    UnknownTool(String),
    #[error("unknown graph event: {0}")]
    UnknownEvent(String),
    #[error("bad cron expression: {0}")]
    BadCron(String),
    #[error("action not allowed: {0}")]
    ActionNotAllowed(String),
    #[error("the skill has no trigger")]
    NoTrigger,
    #[error("the skill has no delivery target")]
    NoDelivery,
}

/// Tenant settings that bound what a skill may do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSettings {
    /// Tenant-approved outbound actions.
    pub allowed_actions: BTreeSet<String>,
    /// Regulated tenants: an action must also be listed in `regulated_actions`.
    pub regulated: bool,
    pub regulated_actions: BTreeSet<String>,
}

impl SkillSettings {
    /// May the tenant's skills use this outbound action at all? An action must be in
    /// `allowed_actions`; on a regulated tenant it must additionally be in `regulated_actions`.
    pub fn permits(&self, action: &str) -> bool {
        self.allowed_actions.contains(action)
            && (!self.regulated || self.regulated_actions.contains(action))
    }
}

/// Parses a five-field UTC cron expression.
pub(crate) fn parse_cron(expr: &str) -> Option<croner::Cron> {
    if expr.split_whitespace().count() != 5 {
        return None;
    }
    expr.parse::<croner::Cron>().ok()
}

/// Structural validation of a skill definition against tenant settings. Reports all issues.
pub fn validate(skill: &Skill, settings: &SkillSettings) -> Result<(), Vec<SkillIssue>> {
    let mut issues = Vec::new();
    if skill.name.trim().is_empty() {
        issues.push(SkillIssue::EmptyName);
    }
    if skill.instructions.trim().is_empty() {
        issues.push(SkillIssue::EmptyInstructions);
    }
    for tool in &skill.tools {
        if !TOOLS.contains(&tool.as_str()) {
            issues.push(SkillIssue::UnknownTool(tool.clone()));
        }
    }
    if skill.triggers.is_empty() {
        issues.push(SkillIssue::NoTrigger);
    }
    for trigger in &skill.triggers {
        match trigger {
            Trigger::OnDemand => {}
            Trigger::Schedule { cron } => {
                if parse_cron(cron).is_none() {
                    issues.push(SkillIssue::BadCron(cron.clone()));
                }
            }
            Trigger::GraphEvent { event } => {
                if !EVENTS.contains(&event.as_str()) {
                    issues.push(SkillIssue::UnknownEvent(event.clone()));
                }
            }
        }
    }
    if skill.delivery.is_empty() {
        issues.push(SkillIssue::NoDelivery);
    }
    for action in &skill.actions {
        if !settings.permits(action) {
            issues.push(SkillIssue::ActionNotAllowed(action.clone()));
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

/// An outbound action implementation, registered by the host (Slack post, create issue, ...).
#[async_trait]
pub trait Action: Send + Sync {
    /// e.g. `"slack.post"`.
    fn name(&self) -> &'static str;
    fn input_schema(&self) -> serde_json::Value;
    async fn execute(&self, tenant: TenantId, args: &serde_json::Value) -> Result<String, String>;
}

#[derive(Default, Clone)]
pub struct ActionRegistry {
    actions: BTreeMap<String, Arc<dyn Action>>,
}

impl std::fmt::Debug for ActionRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.actions.keys()).finish()
    }
}

impl ActionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers (or replaces) an action under its `name()`.
    pub fn register(&mut self, action: Arc<dyn Action>) {
        self.actions.insert(action.name().to_owned(), action);
    }

    /// Builder form of [`ActionRegistry::register`].
    pub fn with(mut self, action: Arc<dyn Action>) -> Self {
        self.register(action);
        self
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Action>> {
        self.actions.get(name).cloned()
    }

    pub fn names(&self) -> Vec<String> {
        self.actions.keys().cloned().collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TriggerEvent {
    OnDemand,
    Schedule { fired_at: DateTime<Utc> },
    GraphEvent { event: String, commit: CommitId },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcome {
    Executed(String),
    Refused(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionRecord {
    pub name: String,
    pub args: serde_json::Value,
    pub outcome: ActionOutcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillRun {
    pub skill: SkillId,
    pub audience: PersonId,
    pub output: String,
    pub tools_used: Vec<String>,
    pub actions: Vec<ActionRecord>,
    pub delivered: Vec<Delivery>,
    pub at: DateTime<Utc>,
}

const BRIEF_NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_6f6e_736b_696c_6c62_0000_0000_0001);

/// A ready-made brief: scheduled digest of changes, open conflicts and open questions.
/// The id is derived from the name, cron and roles, so building the same brief twice updates it.
pub fn brief(name: &str, cron: &str, audience_roles: Vec<RoleId>) -> Skill {
    let mut key = format!("{name}\n{cron}");
    for r in &audience_roles {
        key.push('\n');
        key.push_str(&r.to_string());
    }
    Skill {
        id: SkillId::from_uuid(Uuid::new_v5(&BRIEF_NAMESPACE, key.as_bytes())),
        name: name.to_owned(),
        instructions: "Write a short digest for the reader, relevant to their role. Cover three \
                       things: what changed since the last brief, the open disagreements \
                       (conflicts) they should know about, and the questions they could answer. \
                       Be brief and concrete; leave out anything the reference data does not show."
            .to_owned(),
        tools: vec![
            "recent_changes".to_owned(),
            "list_conflicts".to_owned(),
            "list_questions".to_owned(),
        ],
        triggers: vec![Trigger::Schedule {
            cron: cron.to_owned(),
        }],
        delivery: vec![Delivery::App],
        actions: Vec::new(),
        audience_roles,
        enabled: true,
    }
}
