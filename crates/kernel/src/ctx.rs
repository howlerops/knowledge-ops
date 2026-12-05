//! Tenant context: proof that a tenant was resolved.

use serde::{Deserialize, Serialize};

use crate::ids::{AgentId, PersonId, SkillId, TenantId};

/// A data-residency region such as `"us-east"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Region(String);

impl Region {
    pub fn new(region: impl Into<String>) -> Self {
        Self(region.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Who is performing an operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    Person(PersonId),
    Agent {
        agent: AgentId,
        on_behalf_of: PersonId,
    },
    Connector {
        name: String,
    },
    Skill(SkillId),
    System,
}

/// Proof that a tenant was resolved. Fields are private.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TenantCtx {
    tenant: TenantId,
    region: Region,
    actor: Actor,
}

impl TenantCtx {
    pub fn new(tenant: TenantId, region: Region, actor: Actor) -> Self {
        Self {
            tenant,
            region,
            actor,
        }
    }

    pub fn tenant(&self) -> TenantId {
        self.tenant
    }

    pub fn region(&self) -> &Region {
        &self.region
    }

    pub fn actor(&self) -> &Actor {
        &self.actor
    }

    /// Same tenant and region, different actor.
    pub fn with_actor(&self, actor: Actor) -> Self {
        Self {
            tenant: self.tenant,
            region: self.region.clone(),
            actor,
        }
    }

    /// The person whose permissions apply: the person, or `on_behalf_of` for an agent;
    /// `None` for connector, skill and system actors.
    pub fn principal_person(&self) -> Option<PersonId> {
        match &self.actor {
            Actor::Person(p) => Some(*p),
            Actor::Agent { on_behalf_of, .. } => Some(*on_behalf_of),
            Actor::Connector { .. } | Actor::Skill(_) | Actor::System => None,
        }
    }
}
