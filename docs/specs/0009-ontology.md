# 0009: Tenant domain ontology

- **Wave:** 2
- **Crate:** `ko-ontology`
- **Depends on:** 0001, 0004 (store), 0006 (models)
- **Plan reference:** `docs/PLAN.md` sections 4.2, 4.4

## Goal

Each tenant's own vocabulary on top of the fixed kernel: domain types and relations stored in
the graph, generated from a goals interview on a branch for an admin to review, validated on
write, and diffable.

## Files you own

- `crates/ontology/**`

Dependencies: `ko-kernel`, `ko-store`, `ko-models`, `serde`, `serde_json`, `thiserror`,
`chrono`, `async-trait`, `tokio` (workspace). Tests use `MemoryStore` and `MockChat`.

## Public API (contract)

```rust
pub const ONTOLOGY_TYPE: &str = "OntologyType";          // node type holding a TypeDef
pub const ONTOLOGY_RELATION: &str = "OntologyRelation";  // node type holding a RelationDef

pub enum PropKind { Text, Number, Bool, Date, Enum(Vec<String>), Ref(String /* type name */) }
pub struct PropDef { pub name: String, pub kind: PropKind, pub required: bool, pub description: String }
pub struct TypeDef {
    pub name: String,                 // PascalCase, unique, not a kernel type name
    pub description: String,
    pub props: Vec<PropDef>,
    pub serves_goals: Vec<GoalId>,    // why this type exists
    pub half_life_days: Option<f64>,  // belief decay for claims about this type
}
pub struct RelationDef { pub name: String /* snake_case */, pub from: String, pub to: String,
                         pub description: String }

pub struct Ontology { pub types: Vec<TypeDef>, pub relations: Vec<RelationDef> }  // each sorted by name
impl Ontology {
    pub fn empty() -> Self;
    pub fn type_def(&self, name: &str) -> Option<&TypeDef>;
    /// True for kernel types and defined domain types.
    pub fn knows_type(&self, name: &str) -> bool;
    /// Structural rules (see Behaviour 2).
    pub fn check(&self) -> Result<(), Vec<OntologyIssue>>;
    /// Validates a domain node's props against its TypeDef. Kernel-typed nodes always pass.
    pub fn validate_node(&self, node: &Node) -> Result<(), Vec<OntologyIssue>>;
    pub fn diff(&self, newer: &Ontology) -> OntologyDiff;
    /// Compact text description for prompts (types, props, relations), deterministic.
    pub fn describe(&self) -> String;
}

pub enum OntologyIssue {
    DuplicateType(String), ReservedName(String), BadTypeName(String), BadRelationName(String),
    DuplicateProp { ty: String, prop: String }, UnknownRefType { ty: String, prop: String, target: String },
    UnknownRelationEnd { relation: String, ty: String }, DuplicateRelation(String),
    UnknownType(String), MissingProp { ty: String, prop: String },
    WrongKind { ty: String, prop: String, expected: String }, UnknownProp { ty: String, prop: String },
}

pub enum TypeChange { Added(TypeDef), Removed(TypeDef),
                      Changed { name: String, added_props: Vec<PropDef>, removed_props: Vec<PropDef>,
                                changed_props: Vec<(PropDef, PropDef)>, description_changed: bool } }
pub enum RelationChange { Added(RelationDef), Removed(RelationDef), Changed(RelationDef, RelationDef) }
pub struct OntologyDiff { pub types: Vec<TypeChange>, pub relations: Vec<RelationChange> }
impl OntologyDiff {
    pub fn is_empty(&self) -> bool;
    /// True when applying it cannot invalidate existing data: only additions, and added
    /// props are not required.
    pub fn is_backward_compatible(&self) -> bool;
    pub fn render(&self) -> String;   // human-readable, deterministic, for the review UI
}

/// Reads the ontology stored at `at`.
pub async fn load(store: &dyn Store, ctx: &TenantCtx, at: &Ref) -> Result<Ontology, OntologyError>;
/// Changes that turn the ontology stored at the branch head into `target`
/// (puts for added/changed defs, deletes for removed ones). Node ids are stable per name.
pub async fn changes_to(store: &dyn Store, ctx: &TenantCtx, branch: &BranchName, target: &Ontology)
    -> Result<ChangeSet, OntologyError>;

pub struct Proposal { pub branch: BranchName, pub commit: Commit, pub ontology: Ontology,
                      pub diff: OntologyDiff, pub rationale: String }
/// Asks the model for a domain ontology from the tenant's goals and a goals-interview
/// transcript, checks it, and writes it to a new branch `ontology/<slug>` off main.
pub async fn propose(store: &dyn Store, model: &dyn ChatModel, ctx: &TenantCtx,
                     goals: &[Goal], transcript: &str, slug: &str, at: DateTime<Utc>)
    -> Result<Proposal, OntologyError>;
/// Same, extending the current ontology from new evidence (later interviews).
pub async fn propose_extension(store: &dyn Store, model: &dyn ChatModel, ctx: &TenantCtx,
                               evidence: &str, slug: &str, at: DateTime<Utc>)
    -> Result<Proposal, OntologyError>;

#[derive(Debug, thiserror::Error)]
pub enum OntologyError { Store(#[from] StoreError), Model(#[from] ModelError),
                         Invalid(Vec<OntologyIssue>), Kernel(#[from] KernelError),
                         BadSlug(String) }
```

Public data types derive `Debug, Clone, PartialEq, Serialize, Deserialize`.

## Behaviour

1. **Storage.** One node per `TypeDef` (type `OntologyType`) and per `RelationDef`
   (`OntologyRelation`), the def serialised into `props`. Node ids are deterministic from the
   def name (UUID v5 over a fixed namespace and `"type:<name>"` / `"relation:<name>"`), so
   the same type on two branches is the same node and merges field-wise.
2. **`check`** reports: duplicate type or relation names; a type name equal to any entry of
   `ko_kernel::KERNEL_TYPES`, `OntologyType` or `OntologyRelation` (`ReservedName`); type
   names not matching `^[A-Z][A-Za-z0-9]{0,63}$`; relation names not matching
   `^[a-z][a-z0-9_]{0,63}$` or equal to a kernel edge name; duplicate prop names in a type;
   `Ref` props and relation ends naming a type that is neither kernel nor defined.
3. **`validate_node`** for a domain type: required props present, each present prop matches
   its kind (`Text` string, `Number` number, `Bool` bool, `Date` RFC 3339 string, `Enum` one
   of the values, `Ref` a UUID string), no props outside the def. A node whose type is
   neither kernel nor defined is `UnknownType`. All issues are returned, not just the first.
4. **`diff`** is computed by name; output sorted by name. `is_backward_compatible` as
   documented.
5. **`propose`** sends one `ChatRequest` with `Purpose::Ontology`, a system prompt stating
   the rules of Behaviour 2 and listing kernel types, a user message containing the goals
   and the transcript, and a JSON schema for
   `{ types: [...], relations: [...], rationale: string }`. It parses the reply into an
   `Ontology`, sorts it, runs `check`; on failure returns `Invalid` and writes nothing.
   Otherwise it creates branch `ontology/<slug>` from `main`, commits `changes_to` with
   `Cause::System { job: "ontology-proposal" }`, and returns the proposal with the diff
   against main's ontology. `slug` must match `^[a-z0-9][a-z0-9-]{0,62}$` else `BadSlug`.
   `serves_goals` entries that are not ids of the given goals are dropped.
6. **`propose_extension`** includes the current ontology's `describe()` in the prompt and
   asks for the complete updated ontology; the rest is as in 5.
7. Nothing in this crate writes to `main`. Merging the proposal is a governed action
   elsewhere.
8. `load` on a graph with no ontology nodes returns `Ontology::empty()`.
9. `describe` and `render` are deterministic.

## Acceptance tests

In `crates/ontology/tests/`:

- `check_reports_all_issue_kinds` (2)
- `validate_node_kinds_required_unknown` (3), `kernel_nodes_always_valid` (3)
- `diff_and_backward_compatibility` (4), `render_is_deterministic` (9)
- `store_roundtrip_and_stable_ids` (1, 8)
- `changes_to_adds_updates_removes` (1)
- `propose_writes_branch_not_main` (5, 7; uses `MockChat::push_json`)
- `propose_invalid_model_output_writes_nothing` (5)
- `propose_request_has_schema_purpose_and_goals` (5; inspects `MockChat::requests()`)
- `propose_extension_includes_current_ontology` (6)
- `same_type_on_two_branches_merges` (1; uses `Store::merge`)
- `bad_slug_rejected` (5)

## Out of scope

Authorization, migrating existing data when a type changes, deciding who reviews, UI.
