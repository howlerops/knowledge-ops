//! Cedar authorization, sensitivity labels, Authorized<T>.
//!
//! Check order (first failure decides): system, label clearance, personal scope, unknown
//! scope, then tenant-editable Cedar role policies. Clearance and scope checks are plain Rust
//! and run before Cedar, so no Cedar policy can weaken them.
//!
//! `Authorized<T>` has no public constructor:
//!
//! ```compile_fail
//! use ko_policy::{Action, Authorized};
//! let _ = Authorized { value: 1u8, action: Action::Read };
//! ```
//!
//! ```compile_fail
//! use ko_policy::Authorized;
//! let _ = Authorized::<u8>::new(1);
//! ```

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::str::FromStr;

use cedar_policy::{
    Context, Decision as CedarDecision, Entities, Entity, EntityUid, PolicySet as CedarPolicySet,
    Request, RestrictedExpression,
};
use ko_kernel::{Label, LabelSet, Node, PersonId, ScopeId, ScopeKind, TeamId, TypeName};

/// An operation a principal may attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    Read,
    Write,
    Merge,
    ManageOntology,
    ManagePolicy,
    ConductInterview,
    ApproveInterview,
    ResolveConflict,
    RunSkill,
    ManageSkill,
    Erase,
    Admin,
}

impl Action {
    pub const ALL: &'static [Action] = &[
        Action::Read,
        Action::Write,
        Action::Merge,
        Action::ManageOntology,
        Action::ManagePolicy,
        Action::ConductInterview,
        Action::ApproveInterview,
        Action::ResolveConflict,
        Action::RunSkill,
        Action::ManageSkill,
        Action::Erase,
        Action::Admin,
    ];

    /// The Cedar action id (`Action::"<as_str>"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Action::Read => "Read",
            Action::Write => "Write",
            Action::Merge => "Merge",
            Action::ManageOntology => "ManageOntology",
            Action::ManagePolicy => "ManagePolicy",
            Action::ConductInterview => "ConductInterview",
            Action::ApproveInterview => "ApproveInterview",
            Action::ResolveConflict => "ResolveConflict",
            Action::RunSkill => "RunSkill",
            Action::ManageSkill => "ManageSkill",
            Action::Erase => "Erase",
            Action::Admin => "Admin",
        }
    }
}

/// Who is asking. Built by higher layers from the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// `None` for system.
    pub person: Option<PersonId>,
    pub roles: BTreeSet<String>,
    pub teams: BTreeSet<TeamId>,
    pub clearances: LabelSet,
    /// Everyone in this person's management chain below them.
    pub reports: BTreeSet<PersonId>,
    pub system: bool,
}

impl Principal {
    fn blank() -> Self {
        Self {
            person: None,
            roles: BTreeSet::new(),
            teams: BTreeSet::new(),
            clearances: LabelSet::empty(),
            reports: BTreeSet::new(),
            system: false,
        }
    }

    /// No roles, no clearances.
    pub fn person(person: PersonId) -> Self {
        Self {
            person: Some(person),
            ..Self::blank()
        }
    }

    /// Passes every check.
    pub fn system() -> Self {
        Self {
            system: true,
            ..Self::blank()
        }
    }

    pub fn with_role(mut self, role: &str) -> Self {
        self.roles.insert(role.to_owned());
        self
    }

    pub fn with_team(mut self, team: TeamId) -> Self {
        self.teams.insert(team);
        self
    }

    pub fn with_clearance(mut self, label: Label) -> Self {
        self.clearances.insert(label);
        self
    }

    pub fn with_report(mut self, person: PersonId) -> Self {
        self.reports.insert(person);
        self
    }
}

/// What is being accessed.
#[derive(Debug, Clone, PartialEq)]
pub struct Resource {
    pub ty: TypeName,
    pub labels: LabelSet,
    /// Resolved kinds of the node's scopes.
    pub scopes: Vec<ScopeKind>,
}

impl Resource {
    pub fn of_type(ty: &str) -> Self {
        Self {
            ty: TypeName::new(ty),
            labels: LabelSet::empty(),
            scopes: Vec::new(),
        }
    }

    pub fn with_labels(mut self, labels: LabelSet) -> Self {
        self.labels = labels;
        self
    }

    pub fn with_scope(mut self, scope: ScopeKind) -> Self {
        self.scopes.push(scope);
        self
    }
}

/// Resolves a node's scope ids to kinds. Implemented by higher layers over the store.
pub trait ScopeResolver {
    fn kind(&self, scope: ScopeId) -> Option<ScopeKind>;
}

impl ScopeResolver for BTreeMap<ScopeId, ScopeKind> {
    fn kind(&self, scope: ScopeId) -> Option<ScopeKind> {
        self.get(&scope).cloned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyReason {
    /// Labels on the resource the principal is not cleared for, sorted.
    MissingClearance(Vec<Label>),
    PrivateScope,
    NoPolicyPermits,
    UnknownScope,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny(DenyReason),
}

impl Decision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Decision::Allow)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    #[error("denied: {0:?}")]
    Denied(DenyReason),
    #[error("invalid policy: {0}")]
    InvalidPolicy(String),
}

const DEFAULT_POLICIES: &str = r#"
@id("member-base")
permit (
    principal,
    action in [Action::"Read", Action::"Write", Action::"ConductInterview", Action::"RunSkill"],
    resource
) when { principal.roles.contains("member") };

@id("lead-extra")
permit (
    principal,
    action in [
        Action::"Read", Action::"Write", Action::"ConductInterview", Action::"RunSkill",
        Action::"Merge", Action::"ApproveInterview", Action::"ResolveConflict",
        Action::"ManageSkill"
    ],
    resource
) when { principal.roles.contains("lead") };

@id("admin-all")
permit (principal, action, resource) when { principal.roles.contains("admin") };
"#;

/// Compiled tenant-editable Cedar role policies.
///
/// # Cedar entity model
///
/// - Principal: `User::"<person uuid>"`, attributes `roles: Set<String>` (role names) and
///   `teams: Set<String>` (team uuids), parents `Role::"<name>"` for each role.
/// - Action: `Action::"<Action::as_str()>"`, e.g. `Action::"Read"`, `Action::"Merge"`.
/// - Resource: `Resource::"resource"`, attributes `ty: String` (node type name, e.g. "Deal")
///   and `labels: Set<String>`.
///
/// Example: `forbid (principal, action == Action::"Read", resource)
/// when { resource.ty == "Deal" && !principal.roles.contains("sales") };`
///
/// Clearance and personal-scope rules are not expressed in Cedar and cannot be overridden.
#[derive(Debug, Clone)]
pub struct PolicySet {
    source: String,
    cedar: CedarPolicySet,
}

impl PolicySet {
    /// The default role policies: `member`, `lead`, `admin`.
    pub fn default_policies() -> Self {
        match Self::from_cedar(DEFAULT_POLICIES) {
            Ok(p) => p,
            // Unreachable for the constant above (covered by tests); fail closed.
            Err(_) => Self {
                source: String::new(),
                cedar: CedarPolicySet::new(),
            },
        }
    }

    pub fn from_cedar(source: &str) -> Result<Self, PolicyError> {
        let cedar = CedarPolicySet::from_str(source)
            .map_err(|e| PolicyError::InvalidPolicy(e.to_string()))?;
        Ok(Self {
            source: source.to_owned(),
            cedar,
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }
}

/// Proof that a value passed an authorization check. No public constructor.
#[derive(Debug, Clone)]
pub struct Authorized<T> {
    value: T,
    action: Action,
}

impl<T> Authorized<T> {
    pub fn get(&self) -> &T {
        &self.value
    }

    pub fn into_inner(self) -> T {
        self.value
    }

    pub fn action(&self) -> Action {
        self.action
    }

    /// Transform the value while keeping the proof.
    pub fn try_map<U, E>(self, f: impl FnOnce(T) -> Result<U, E>) -> Result<Authorized<U>, E> {
        let action = self.action;
        f(self.value).map(|value| Authorized { value, action })
    }
}

impl<T> std::ops::Deref for Authorized<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

/// Labels a derived item must carry: the union of its sources' labels.
pub fn propagate_labels<'a>(sources: impl IntoIterator<Item = &'a LabelSet>) -> LabelSet {
    sources
        .into_iter()
        .fold(LabelSet::empty(), |acc, s| acc.union(s))
}

pub struct Authorizer {
    policies: PolicySet,
}

impl Authorizer {
    pub fn new(policies: PolicySet) -> Self {
        Self { policies }
    }

    pub fn decide(&self, principal: &Principal, action: Action, resource: &Resource) -> Decision {
        self.decide_inner(principal, action, resource, false)
    }

    pub fn authorize<T>(
        &self,
        principal: &Principal,
        action: Action,
        resource: &Resource,
        value: T,
    ) -> Result<Authorized<T>, PolicyError> {
        match self.decide(principal, action, resource) {
            Decision::Allow => Ok(Authorized { value, action }),
            Decision::Deny(r) => Err(PolicyError::Denied(r)),
        }
    }

    /// Keeps the nodes the principal may `Read`; drops the rest silently.
    pub fn filter_nodes(
        &self,
        principal: &Principal,
        scopes: &dyn ScopeResolver,
        nodes: Vec<Node>,
    ) -> Vec<Authorized<Node>> {
        nodes
            .into_iter()
            .filter_map(|n| self.authorize_node(principal, Action::Read, scopes, n).ok())
            .collect()
    }

    pub fn authorize_node(
        &self,
        principal: &Principal,
        action: Action,
        scopes: &dyn ScopeResolver,
        node: Node,
    ) -> Result<Authorized<Node>, PolicyError> {
        let mut resource = Resource::of_type(node.ty.as_str()).with_labels(node.labels.clone());
        let mut unknown = false;
        for id in &node.scopes {
            match scopes.kind(*id) {
                Some(kind) => resource.scopes.push(kind),
                None => unknown = true,
            }
        }
        match self.decide_inner(principal, action, &resource, unknown) {
            Decision::Allow => Ok(Authorized {
                value: node,
                action,
            }),
            Decision::Deny(r) => Err(PolicyError::Denied(r)),
        }
    }

    /// True when the principal is cleared for every label in the set.
    pub fn cleared_for(&self, principal: &Principal, labels: &LabelSet) -> bool {
        principal.system || labels.is_subset(&principal.clearances)
    }

    fn decide_inner(
        &self,
        principal: &Principal,
        action: Action,
        resource: &Resource,
        unknown_scope: bool,
    ) -> Decision {
        if principal.system {
            return Decision::Allow;
        }
        let missing: Vec<Label> = resource
            .labels
            .iter()
            .filter(|l| !principal.clearances.contains(l))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Decision::Deny(DenyReason::MissingClearance(missing));
        }
        for scope in &resource.scopes {
            let ok = match scope {
                ScopeKind::PersonPrivate(p) => principal.person == Some(*p),
                ScopeKind::PersonProfile(p) => {
                    principal.person == Some(*p)
                        || (action == Action::Read && principal.reports.contains(p))
                }
                ScopeKind::People(set) => principal.person.is_some_and(|p| set.contains(&p)),
                ScopeKind::Tenant | ScopeKind::Team(_) | ScopeKind::Entity(_) => true,
            };
            if !ok {
                return Decision::Deny(DenyReason::PrivateScope);
            }
        }
        if unknown_scope {
            return Decision::Deny(DenyReason::UnknownScope);
        }
        if self.cedar_permits(principal, action, resource) {
            Decision::Allow
        } else {
            Decision::Deny(DenyReason::NoPolicyPermits)
        }
    }

    /// Fails closed on any Cedar construction or evaluation error.
    fn cedar_permits(&self, principal: &Principal, action: Action, resource: &Resource) -> bool {
        self.try_cedar(principal, action, resource).unwrap_or(false)
    }

    fn try_cedar(
        &self,
        principal: &Principal,
        action: Action,
        resource: &Resource,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let uid = |ty: &str, id: &str| -> Result<EntityUid, Box<dyn std::error::Error>> {
            Ok(EntityUid::from_str(&format!("{ty}::{id:?}"))?)
        };
        let principal_id = principal
            .person
            .map(|p| p.to_string())
            .unwrap_or_else(|| "anonymous".to_owned());
        let p_uid = uid("User", &principal_id)?;
        let a_uid = uid("Action", action.as_str())?;
        let r_uid = uid("Resource", "resource")?;

        let strings = |it: Vec<String>| {
            RestrictedExpression::new_set(it.into_iter().map(RestrictedExpression::new_string))
        };
        let mut entities = Vec::new();
        let mut parents = HashSet::new();
        for role in &principal.roles {
            let role_uid = uid("Role", role)?;
            entities.push(Entity::new_no_attrs(role_uid.clone(), HashSet::new()));
            parents.insert(role_uid);
        }
        let p_attrs: HashMap<String, RestrictedExpression> = HashMap::from([
            (
                "roles".to_owned(),
                strings(principal.roles.iter().cloned().collect()),
            ),
            (
                "teams".to_owned(),
                strings(principal.teams.iter().map(|t| t.to_string()).collect()),
            ),
        ]);
        entities.push(Entity::new(p_uid.clone(), p_attrs, parents)?);
        entities.push(Entity::new_no_attrs(a_uid.clone(), HashSet::new()));
        let r_attrs: HashMap<String, RestrictedExpression> = HashMap::from([
            (
                "ty".to_owned(),
                RestrictedExpression::new_string(resource.ty.as_str().to_owned()),
            ),
            (
                "labels".to_owned(),
                strings(
                    resource
                        .labels
                        .iter()
                        .map(|l| l.as_str().to_owned())
                        .collect(),
                ),
            ),
        ]);
        entities.push(Entity::new(r_uid.clone(), r_attrs, HashSet::new())?);

        let entities = Entities::from_entities(entities, None)?;
        let request = Request::new(p_uid, a_uid, r_uid, Context::empty(), None)?;
        let response = cedar_policy::Authorizer::new().is_authorized(
            &request,
            &self.policies.cedar,
            &entities,
        );
        if response.diagnostics().errors().next().is_some() {
            return Ok(false);
        }
        Ok(response.decision() == CedarDecision::Allow)
    }
}
