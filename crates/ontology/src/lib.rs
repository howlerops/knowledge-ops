//! Per-tenant domain ontology: generation, validation, diff, migration.

mod diff;
mod error;
mod model;
mod propose;
mod storage;

pub use diff::{OntologyDiff, RelationChange, TypeChange};
pub use error::{OntologyError, OntologyIssue};
pub use model::{
    NAME_PROP, ONTOLOGY_RELATION, ONTOLOGY_TYPE, Ontology, PropDef, PropKind, RelationDef,
    TOPIC_TYPE, TypeDef, value_matches_kind,
};
pub use propose::{Proposal, propose, propose_extension};
pub use storage::{
    CACHE_CAPACITY, changes_to, forget_cached, load, relation_node_id, type_node_id,
};
