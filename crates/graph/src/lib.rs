//! Authorized access to tenant knowledge: principals, views, governed writes, bootstrap.

mod cache;
mod erase_repin;
mod error;
mod graph;
mod ledger;
mod mark;
mod person_mark;
mod purge;
mod sources;
mod text_search;
mod tx;
mod view;

pub use cache::{DEFAULT_CAPACITY, DEFAULT_PER_TENANT, ScopeCache, ScopeTable};
pub use error::GraphError;
pub use graph::{Bootstrap, Graph, LABEL_CONFIDENTIAL, ROLE_ADMIN, ROLE_LEAD, ROLE_MEMBER};
pub use ledger::ledger_message;
pub use mark::{ERASURE_MARK_TYPE, ErasureMark, ErasureOrigin};
pub use person_mark::{PERSON_ERASED_TYPE, PERSON_RESTORED_TYPE, PersonStanding};
pub use purge::{
    DEFAULT_PURGE_DAYS, DERIVED_TEXT, DerivedText, ErasureRecord, ErasureState, PURGE_DAYS_ENV,
    PURGE_RECORD_TYPE, PurgePlan, PurgeReport, PurgeStatus, Retained, Treatment, purge_days_from,
};
pub use sources::{
    ERASE_MAX_COMMITS, ERASE_PERSON_ROUNDS, ERASED_AT, ERASED_STATEMENT, Erasure, PersonErasure,
    erased_source_of, source_key_id,
};
pub use text_search::TextSearch;
pub use tx::Tx;
pub use view::View;

/// Re-exported so callers that build a vault-backed graph need no direct dependency.
pub use ko_vault::Vault;
