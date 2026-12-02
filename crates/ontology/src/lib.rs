//! Per-tenant domain ontology: generation, validation, diff, migration.

mod diff;
mod error;
mod model;
mod propose;
mod storage;

pub use diff::{OntologyDiff, RelationChange, TypeChange};
pub use error::{OntologyError, OntologyIssue};
pub use model::{
    ONTOLOGY_RELATION, ONTOLOGY_TYPE, Ontology, PropDef, PropKind, RelationDef, TypeDef,
};
pub use propose::{Proposal, propose, propose_extension};
pub use storage::{changes_to, load, relation_node_id, type_node_id};
