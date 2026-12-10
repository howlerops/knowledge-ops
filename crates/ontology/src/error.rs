use ko_kernel::KernelError;
use ko_models::ModelError;
use ko_store::StoreError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
pub enum OntologyIssue {
    #[error("duplicate type name {0}")]
    DuplicateType(String),
    #[error("reserved type name {0}")]
    ReservedName(String),
    #[error("bad type name {0}")]
    BadTypeName(String),
    #[error("bad relation name {0}")]
    BadRelationName(String),
    #[error("duplicate prop {prop} in type {ty}")]
    DuplicateProp { ty: String, prop: String },
    #[error("prop {ty}.{prop} refers to unknown type {target}")]
    UnknownRefType {
        ty: String,
        prop: String,
        target: String,
    },
    #[error("relation {relation} refers to unknown type {ty}")]
    UnknownRelationEnd { relation: String, ty: String },
    #[error("type {0} defines a prop `name` that is not text; `name` is built in")]
    NameNotText(String),
    #[error(
        "relation {relation} connects kernel type {ty}; relations must join domain types or Person"
    )]
    KernelRelationEnd { relation: String, ty: String },
    #[error("duplicate relation name {0}")]
    DuplicateRelation(String),
    #[error("unknown type {0}")]
    UnknownType(String),
    #[error("missing required prop {ty}.{prop}")]
    MissingProp { ty: String, prop: String },
    #[error("prop {ty}.{prop} is not of kind {expected}")]
    WrongKind {
        ty: String,
        prop: String,
        expected: String,
    },
    #[error("unknown prop {ty}.{prop}")]
    UnknownProp { ty: String, prop: String },
}

#[derive(Debug, thiserror::Error)]
pub enum OntologyError {
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("model error: {0}")]
    Model(#[from] ModelError),
    #[error("invalid ontology: {}", join_issues(.0))]
    Invalid(Vec<OntologyIssue>),
    #[error("kernel error: {0}")]
    Kernel(#[from] KernelError),
    #[error("bad slug: {0}")]
    BadSlug(String),
}

fn join_issues(issues: &[OntologyIssue]) -> String {
    issues
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}
