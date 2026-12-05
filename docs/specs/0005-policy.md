# 0005: Authorization: Cedar policies, labels, scopes, `Authorized<T>`

- **Wave:** 1
- **Crate:** `ko-policy`
- **Depends on:** 0001
- **Plan reference:** `docs/PLAN.md` sections 4.3, 7

## Goal

One place that decides who may do what. Role-based permissions are tenant-editable Cedar
policies; label clearance and personal-scope privacy are hard rules in Rust that no tenant
policy can override. Values that passed a check are wrapped in `Authorized<T>`, which cannot
be constructed any other way, so higher layers can require proof of authorization in their
signatures.

## Files you own

- `crates/policy/**`

Dependencies: `ko-kernel`, `serde`, `serde_json`, `thiserror` (workspace) and `cedar-policy`
(add to this crate's manifest; use the current 4.x release).

## Public API (contract)

```rust
pub enum Action { Read, Write, Merge, ManageOntology, ManagePolicy, ConductInterview,
                  ApproveInterview, ResolveConflict, RunSkill, ManageSkill, Erase, Admin }
impl Action { pub fn as_str(&self) -> &'static str; pub const ALL: &'static [Action]; }

/// Who is asking. Built by higher layers from the graph (Person, roles, teams, reports).
pub struct Principal {
    pub person: Option<PersonId>,          // None for system
    pub roles: BTreeSet<String>,           // role names, e.g. "member", "lead", "admin"
    pub teams: BTreeSet<TeamId>,
    pub clearances: LabelSet,              // labels this principal may see
    pub reports: BTreeSet<PersonId>,       // everyone in this person's management chain below them
    pub system: bool,
}
impl Principal {
    pub fn person(person: PersonId) -> Self;      // no roles, no clearances
    pub fn system() -> Self;                      // passes every check
    pub fn with_role(self, role: &str) -> Self;
    pub fn with_team(self, team: TeamId) -> Self;
    pub fn with_clearance(self, label: Label) -> Self;
    pub fn with_report(self, person: PersonId) -> Self;
}

/// What is being accessed.
pub struct Resource {
    pub ty: TypeName,
    pub labels: LabelSet,
    pub scopes: Vec<ScopeKind>,            // resolved kinds of the node's scopes
}
impl Resource {
    pub fn of_type(ty: &str) -> Self;
    pub fn with_labels(self, labels: LabelSet) -> Self;
    pub fn with_scope(self, scope: ScopeKind) -> Self;
}

/// Resolves a node's scope ids to kinds. Implemented by higher layers over the store.
pub trait ScopeResolver { fn kind(&self, scope: ScopeId) -> Option<ScopeKind>; }
impl ScopeResolver for BTreeMap<ScopeId, ScopeKind>;

pub enum Decision { Allow, Deny(DenyReason) }
pub enum DenyReason { MissingClearance(Vec<Label>), PrivateScope, NoPolicyPermits, UnknownScope }
impl Decision { pub fn is_allowed(&self) -> bool; }

pub struct PolicySet { /* compiled Cedar policies */ }
impl PolicySet {
    /// The default role policies shipped with the kernel (see Behaviour 5).
    pub fn default_policies() -> Self;
    pub fn from_cedar(source: &str) -> Result<Self, PolicyError>;
    pub fn source(&self) -> &str;
}

pub struct Authorizer { /* PolicySet */ }
impl Authorizer {
    pub fn new(policies: PolicySet) -> Self;
    pub fn decide(&self, principal: &Principal, action: Action, resource: &Resource) -> Decision;
    pub fn authorize<T>(&self, principal: &Principal, action: Action, resource: &Resource, value: T)
        -> Result<Authorized<T>, PolicyError>;
    /// Keeps the nodes the principal may `Read`; drops the rest silently.
    pub fn filter_nodes(&self, principal: &Principal, scopes: &dyn ScopeResolver, nodes: Vec<Node>)
        -> Vec<Authorized<Node>>;
    pub fn authorize_node(&self, principal: &Principal, action: Action, scopes: &dyn ScopeResolver,
                          node: Node) -> Result<Authorized<Node>, PolicyError>;
    /// True when the principal is cleared for every label in the set (pack selection).
    pub fn cleared_for(&self, principal: &Principal, labels: &LabelSet) -> bool;
}

/// Proof that a value passed an authorization check. No public constructor.
pub struct Authorized<T> { /* private */ }
impl<T> Authorized<T> {
    pub fn get(&self) -> &T;
    pub fn into_inner(self) -> T;
    pub fn action(&self) -> Action;
    /// Transform the value while keeping the proof (e.g. Node -> Record<Claim>).
    pub fn try_map<U, E>(self, f: impl FnOnce(T) -> Result<U, E>) -> Result<Authorized<U>, E>;
}
impl<T> std::ops::Deref for Authorized<T> { type Target = T; }

/// Labels a derived item must carry: the union of its sources' labels.
pub fn propagate_labels<'a>(sources: impl IntoIterator<Item = &'a LabelSet>) -> LabelSet;

#[derive(Debug, thiserror::Error)]
pub enum PolicyError { Denied(DenyReason), InvalidPolicy(String) }
```

## Behaviour

Checks run in this order; the first failure decides.

1. **System** principals are allowed everything.
2. **Clearance (hard rule).** For any action, every label on the resource must be in the
   principal's `clearances`, else `Deny(MissingClearance(missing labels, sorted))`.
3. **Personal scope (hard rule).** If any of the resource's scopes is:
   - `PersonPrivate(p)`: only the principal whose `person == Some(p)` passes, for any action;
     managers and admins do not. Else `Deny(PrivateScope)`.
   - `PersonProfile(p)`: for `Read`, `p` and anyone with `p` in `reports` pass; for any other
     action only `p` passes. Else `Deny(PrivateScope)`.
   `Tenant`, `Team` and `Entity` scopes are organisational, not restrictive: they never deny.
4. In `authorize_node`/`filter_nodes`, a scope id the resolver does not know is
   `Deny(UnknownScope)` (fail closed).
5. **Role policies (Cedar).** The request is evaluated against the `PolicySet` with the
   principal's roles, the action, and the resource type as Cedar entities/attributes. No
   permitting policy means `Deny(NoPolicyPermits)`; Cedar `forbid` wins over `permit`.
   `default_policies()` grants:
   - role `member`: `Read`, `Write`, `ConductInterview`, `RunSkill`;
   - role `lead`: everything `member` has, plus `Merge`, `ApproveInterview`,
     `ResolveConflict`, `ManageSkill`;
   - role `admin`: every action.
   A principal with no roles is denied everything by default policies.
6. Tenant policies loaded with `from_cedar` can express at least: permit or forbid an action
   for a role, and restrict by resource type (for example forbid `Read` on type `Deal` unless
   role `sales`). Document the Cedar entity model (entity types, attribute names) in the
   crate `AGENTS.md` and in a doc comment on `PolicySet`.
7. `from_cedar` on invalid source returns `InvalidPolicy` with the parser's message.
8. Hard rules 2 to 4 cannot be weakened by any Cedar policy, including a blanket `permit`.
9. `Authorized<T>` can only be obtained from `Authorizer` methods or `try_map`.
10. `propagate_labels` returns the union of all inputs; empty input gives the empty set.
11. Decisions are deterministic and involve no I/O.

## Acceptance tests

In `crates/policy/tests/`:

- `system_allows_everything` (1)
- `clearance_required_for_every_action` (2), `clearance_lists_missing_labels` (2)
- `private_scope_owner_only_even_for_admin` (3)
- `profile_scope_read_by_owner_and_manager_chain` (3)
- `organisational_scopes_do_not_restrict` (3)
- `unknown_scope_fails_closed` (4)
- `default_role_matrix` (5; table-driven over every role and every `Action`)
- `no_roles_denied` (5)
- `tenant_policy_forbid_by_type_and_role` (6), `invalid_policy_rejected` (7)
- `blanket_permit_cannot_bypass_hard_rules` (8)
- `filter_nodes_drops_unreadable` and `cleared_for_label_sets`
- `propagate_labels_union` (10)
- A compile-fail doc test or comment-documented check showing `Authorized` has no public
  constructor (9)

## Out of scope

Loading principals from the graph, storing policies, authentication, audit logging.
