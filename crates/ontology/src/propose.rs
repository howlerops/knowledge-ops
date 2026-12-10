use chrono::{DateTime, Utc};
use ko_kernel::{
    BranchName, Cause, CommitMeta, Goal, GoalId, KERNEL_EDGES, KERNEL_TYPES, TenantCtx,
};
use ko_models::{ChatMessage, ChatModel, ChatRequest, ChatRole, ModelError, Purpose};
use ko_store::{Commit, Ref, Store};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::diff::OntologyDiff;
use crate::error::OntologyError;
use crate::model::{Ontology, PropDef, RelationDef, TypeDef};
use crate::storage::{changes_to, load};

#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    pub branch: BranchName,
    pub commit: Commit,
    pub ontology: Ontology,
    pub diff: OntologyDiff,
    pub rationale: String,
}

#[derive(Deserialize)]
struct WireType {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    props: Vec<PropDef>,
    #[serde(default)]
    serves_goals: Vec<String>,
    #[serde(default)]
    half_life_days: Option<f64>,
}

#[derive(Deserialize)]
struct Wire {
    #[serde(default)]
    types: Vec<WireType>,
    #[serde(default)]
    relations: Vec<RelationDef>,
    #[serde(default)]
    rationale: String,
}

/// `^[a-z0-9][a-z0-9-]{0,62}$`
fn valid_slug(slug: &str) -> bool {
    let mut chars = slug.chars();
    let first_ok = matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && slug.len() <= 63
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn schema() -> Value {
    let prop_kind = json!({
        "oneOf": [
            {"type": "string", "enum": ["text", "number", "bool", "date"]},
            {"type": "object", "properties": {"enum": {"type": "array", "items": {"type": "string"}}},
             "required": ["enum"], "additionalProperties": false},
            {"type": "object", "properties": {"ref": {"type": "string"}},
             "required": ["ref"], "additionalProperties": false}
        ]
    });
    json!({
        "type": "object",
        "properties": {
            "types": {"type": "array", "items": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "description": {"type": "string"},
                    "props": {"type": "array", "items": {
                        "type": "object",
                        "properties": {
                            "name": {"type": "string"},
                            "kind": prop_kind,
                            "required": {"type": "boolean"},
                            "description": {"type": "string"}
                        },
                        "required": ["name", "kind", "required", "description"]
                    }},
                    "serves_goals": {"type": "array", "items": {"type": "string"}},
                    "half_life_days": {"type": ["number", "null"]}
                },
                "required": ["name", "description", "props", "serves_goals"]
            }},
            "relations": {"type": "array", "items": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "from": {"type": "string"},
                    "to": {"type": "string"},
                    "description": {"type": "string"}
                },
                "required": ["name", "from", "to", "description"]
            }},
            "rationale": {"type": "string"}
        },
        "required": ["types", "relations", "rationale"]
    })
}

fn system_prompt() -> String {
    format!(
        "You design a tenant's domain ontology: the types and relations of its knowledge graph.\n\
         Rules:\n\
         - Type names are PascalCase, match ^[A-Z][A-Za-z0-9]{{0,63}}$ and are unique.\n\
         - A type name must not equal a kernel type ({kernel}), OntologyType or OntologyRelation.\n\
         - Relation names are snake_case, match ^[a-z][a-z0-9_]{{0,63}}$, are unique and must not equal a kernel edge ({edges}).\n\
         - Prop names are unique within a type. A prop kind is exactly the string \"text\", \"number\", \"bool\" or \"date\" (nothing else inside the quotes; values of a date prop are written as RFC 3339 dates), or an object {{\"enum\": [values]}} or {{\"ref\": \"TypeName\"}}.\n\
         - Every entity automatically has a text prop `name`: never define a prop called `name`. The built-in type Topic exists; do not define it.\n\
         - Ref props must name a kernel type or a type you define. Relation ends (from, to) must be types you define or Person; never another kernel type such as Source or Document.\n\
         - serves_goals lists ids of the given goals that the type exists to serve.\n\
         - Only define what the goals need; prefer few, well-described types.\n\
         Reply with JSON: {{\"types\": [...], \"relations\": [...], \"rationale\": string}}.",
        kernel = KERNEL_TYPES.join(", "),
        edges = KERNEL_EDGES.join(", "),
    )
}

fn goals_text(goals: &[Goal]) -> String {
    if goals.is_empty() {
        return "(none)".to_owned();
    }
    goals
        .iter()
        .map(|g| format!("- {}: {} - {}", g.id, g.title, g.description))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Replies that do not read as an ontology proposal are asked for again (the reply that did
/// not parse is not repeated back, only what was wrong with it), so one stray value does not
/// fail the proposal.
const PROPOSAL_ATTEMPTS: usize = 3;

async fn ask(model: &dyn ChatModel, mut request: ChatRequest) -> Result<Wire, ModelError> {
    let mut attempt = 1;
    loop {
        let reply = model.chat(request.clone()).await?;
        match reply.parse::<Wire>() {
            Ok(wire) => return Ok(wire),
            Err(ModelError::SchemaViolation(why)) if attempt < PROPOSAL_ATTEMPTS => {
                tracing::warn!(
                    purpose = "ontology",
                    attempt,
                    max_attempts = PROPOSAL_ATTEMPTS,
                    error_kind = "schema_violation",
                    "ontology proposal did not match the schema; asking again"
                );
                request.messages.push(ChatMessage {
                    role: ChatRole::User,
                    content: format!(
                        "Your previous reply could not be read ({why}). Reply again with the \
                         complete JSON object. A prop kind is exactly \"text\", \"number\", \
                         \"bool\", \"date\", {{\"enum\": [values]}} or {{\"ref\": \"TypeName\"}}, \
                         with nothing else inside it."
                    ),
                });
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn run(
    store: &dyn Store,
    model: &dyn ChatModel,
    ctx: &TenantCtx,
    request: ChatRequest,
    known_goals: Option<&[GoalId]>,
    slug: &str,
    at: DateTime<Utc>,
) -> Result<Proposal, OntologyError> {
    let wire = ask(model, request).await?;
    let ontology = Ontology {
        types: wire
            .types
            .into_iter()
            .map(|t| TypeDef {
                name: t.name,
                description: t.description,
                props: t.props,
                serves_goals: t
                    .serves_goals
                    .iter()
                    .filter_map(|s| s.parse::<GoalId>().ok())
                    .filter(|g| known_goals.is_none_or(|k| k.contains(g)))
                    .collect(),
                half_life_days: t.half_life_days,
            })
            .collect(),
        relations: wire.relations,
    }
    .sorted();
    ontology.check().map_err(OntologyError::Invalid)?;

    let current = load(store, ctx, &Ref::main()).await?;
    let branch = BranchName::new(&format!("ontology/{slug}"))?;
    store.create_branch(ctx, &branch, &Ref::main()).await?;
    let changes = changes_to(store, ctx, &branch, &ontology).await?;
    let commit = if changes.is_empty() {
        // Nothing to write: the proposal equals main. Report the branch head.
        let head = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
        store.get_commit(ctx, &head).await?
    } else {
        let meta = CommitMeta {
            actor: ctx.actor().clone(),
            cause: Cause::System {
                job: "ontology-proposal".to_owned(),
            },
            message: format!("ontology proposal {slug}"),
            derived_from: vec![],
            at,
        };
        store.commit(ctx, &branch, None, changes, meta).await?
    };
    let diff = current.diff(&ontology);
    Ok(Proposal {
        branch,
        commit,
        ontology,
        diff,
        rationale: wire.rationale,
    })
}

/// Asks the model for a domain ontology from the tenant's goals and a goals-interview
/// transcript, checks it, and writes it to a new branch `ontology/<slug>` off main.
pub async fn propose(
    store: &dyn Store,
    model: &dyn ChatModel,
    ctx: &TenantCtx,
    goals: &[Goal],
    transcript: &str,
    slug: &str,
    at: DateTime<Utc>,
) -> Result<Proposal, OntologyError> {
    if !valid_slug(slug) {
        return Err(OntologyError::BadSlug(slug.to_owned()));
    }
    let user = format!(
        "Goals:\n{}\n\nGoals interview transcript:\n{transcript}",
        goals_text(goals)
    );
    let request = ChatRequest::new(Purpose::Ontology, user)
        .with_system(system_prompt())
        .with_schema(schema())
        .with_max_tokens(4096);
    let ids: Vec<GoalId> = goals.iter().map(|g| g.id).collect();
    run(store, model, ctx, request, Some(&ids), slug, at).await
}

/// Same, extending the current ontology from new evidence (later interviews).
pub async fn propose_extension(
    store: &dyn Store,
    model: &dyn ChatModel,
    ctx: &TenantCtx,
    evidence: &str,
    slug: &str,
    at: DateTime<Utc>,
) -> Result<Proposal, OntologyError> {
    if !valid_slug(slug) {
        return Err(OntologyError::BadSlug(slug.to_owned()));
    }
    let current = load(store, ctx, &Ref::main()).await?;
    let user = format!(
        "Current ontology:\n{}\n\nNew evidence:\n{evidence}\n\n\
         Reply with the complete updated ontology (existing types and relations you keep, plus changes).",
        current.describe()
    );
    let request = ChatRequest::new(Purpose::Ontology, user)
        .with_system(system_prompt())
        .with_schema(schema())
        .with_max_tokens(4096);
    // Goals are not supplied here, so serves_goals ids that parse are kept.
    run(store, model, ctx, request, None, slug, at).await
}
