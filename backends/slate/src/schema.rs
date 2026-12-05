//! The fixed internal schema (see the mapping in `docs/spikes/0090-slate-backend.md`).
//!
//! Every table is tenant-scoped: its first primary key column is `tenant`, so slate-orm puts the
//! tenant first in every row key and index key and a tenant restriction is a narrower scan.

use slate_kernel::security::{Action, Grant, Principal, SecurityCatalog, SecurityContext};
use slate_schema::{Catalog, IndexDef, IndexId, TableDef, TableId};
use slate_tuple::{Value, ValueType};
use uuid::Uuid;

use crate::error::SlateError;

pub(crate) const ROLE: &str = "ko_store";
pub(crate) const DIAG_ROLE: &str = "ko_diag";

pub(crate) const META_T: TableId = TableId(1);
pub(crate) const COMMIT_T: TableId = TableId(2);
pub(crate) const REF_T: TableId = TableId(3);
pub(crate) const LINE_T: TableId = TableId(4);
pub(crate) const ITEM_T: TableId = TableId(5);
pub(crate) const REDACTED_T: TableId = TableId(6);
pub(crate) const VEC_T: TableId = TableId(7);

/// Column ordinals of `ko_item`.
pub(crate) mod item {
    use slate_schema::Ordinal;
    pub(crate) const KIND: Ordinal = Ordinal(1);
    pub(crate) const ID: Ordinal = Ordinal(2);
    pub(crate) const FROM: Ordinal = Ordinal(8);
    pub(crate) const TO: Ordinal = Ordinal(9);
    pub(crate) const TY: Ordinal = Ordinal(7);
}

pub(crate) struct Tables {
    pub(crate) meta: TableDef,
    pub(crate) commit: TableDef,
    pub(crate) rf: TableDef,
    pub(crate) line: TableDef,
    pub(crate) item: TableDef,
    pub(crate) redacted: TableDef,
    pub(crate) vec: TableDef,
}

pub(crate) fn build_tables() -> Result<Tables, SlateError> {
    let schema = |e: slate_schema::SchemaError| SlateError::Schema(e.to_string());
    let meta = TableDef::builder("ko_meta", META_T)
        .column("tenant", ValueType::Uuid)
        .column("k", ValueType::Str)
        .column("n", ValueType::U64)
        .primary_key(["tenant", "k"])
        .tenant_column("tenant")
        .build()
        .map_err(schema)?;
    let commit = TableDef::builder("ko_commit", COMMIT_T)
        .column("tenant", ValueType::Uuid)
        .column("id", ValueType::Str)
        .column("gseq", ValueType::U64)
        .column("line", ValueType::U64)
        .column("lseq", ValueType::U64)
        .column("body", ValueType::Bytes)
        .primary_key(["tenant", "id"])
        .tenant_column("tenant")
        .build()
        .map_err(schema)?;
    let rf = TableDef::builder("ko_ref", REF_T)
        .column("tenant", ValueType::Uuid)
        .column("branch", ValueType::Str)
        .column("head", ValueType::Str)
        .primary_key(["tenant", "branch"])
        .tenant_column("tenant")
        .build()
        .map_err(schema)?;
    let line = TableDef::builder("ko_line", LINE_T)
        .column("tenant", ValueType::Uuid)
        .column("line", ValueType::U64)
        .column("tip", ValueType::U64)
        .primary_key(["tenant", "line"])
        .tenant_column("tenant")
        .build()
        .map_err(schema)?;
    let item = TableDef::builder("ko_item", ITEM_T)
        .column("tenant", ValueType::Uuid) // 0
        .column("kind", ValueType::U64) // 1: 0 node, 1 edge
        .column("id", ValueType::Uuid) // 2
        .column("line", ValueType::U64) // 3
        .column("lseq", ValueType::U64) // 4
        .column("slot", ValueType::U64) // 5: 0 the value, 1.. tombstones of earlier positions
        .column("gseq", ValueType::U64) // 6
        .column("ty", ValueType::Str) // 7
        .nullable_column("from_id", ValueType::Uuid) // 8
        .nullable_column("to_id", ValueType::Uuid) // 9
        .column("live", ValueType::Bool) // 10
        .column("body", ValueType::Bytes) // 11
        .column("commit", ValueType::Str) // 12
        .primary_key(["tenant", "kind", "id", "line", "lseq", "slot"])
        .tenant_column("tenant")
        .index(
            IndexDef::builder("by_ty", IndexId(11))
                .column("kind")
                .column("ty"),
        )
        .index(IndexDef::builder("by_from", IndexId(12)).column("from_id"))
        .index(IndexDef::builder("by_to", IndexId(13)).column("to_id"))
        .build()
        .map_err(schema)?;
    let redacted = TableDef::builder("ko_redacted", REDACTED_T)
        .column("tenant", ValueType::Uuid)
        .column("id", ValueType::Str)
        .primary_key(["tenant", "id"])
        .tenant_column("tenant")
        .build()
        .map_err(schema)?;
    let vec = TableDef::builder("ko_vec", VEC_T)
        .column("tenant", ValueType::Uuid)
        .column("node", ValueType::Uuid)
        .column("embedding", ValueType::Vector)
        .primary_key(["tenant", "node"])
        .tenant_column("tenant")
        .build()
        .map_err(schema)?;
    Ok(Tables {
        vec,
        meta,
        commit,
        rf,
        line,
        item,
        redacted,
    })
}

pub(crate) fn catalog(t: &Tables) -> Result<Catalog, SlateError> {
    Catalog::from_tables([
        t.meta.clone(),
        t.commit.clone(),
        t.rf.clone(),
        t.line.clone(),
        t.item.clone(),
        t.redacted.clone(),
        t.vec.clone(),
    ])
    .map_err(|e| SlateError::Schema(e.to_string()))
}

/// One role, every data action on every table. Isolation between tenants is not a grant: it is
/// the mandatory tenant restriction slate-orm adds for a principal with a tenant.
pub(crate) fn security() -> SecurityCatalog {
    [META_T, COMMIT_T, REF_T, LINE_T, ITEM_T, REDACTED_T, VEC_T]
        .into_iter()
        .fold(SecurityCatalog::new(), |c, t| {
            c.grant(Grant::new(ROLE, t, Action::ALL))
        })
        // Diagnostics only (`SlateGraph::explain`): EXPLAIN is its own action in slate-orm.
        .grant(Grant::new(
            DIAG_ROLE,
            ITEM_T,
            [Action::Explain, Action::Read],
        ))
}

/// The security context of one call: a principal bound to the tenant of the `TenantCtx`.
pub(crate) fn context_for(tenant: Uuid) -> SecurityContext {
    SecurityContext::new(
        Principal::new(Value::Uuid(tenant))
            .with_tenant(Value::Uuid(tenant))
            .with_role(ROLE),
    )
}

pub(crate) fn diag_context_for(tenant: Uuid) -> SecurityContext {
    SecurityContext::new(
        Principal::new(Value::Uuid(tenant))
            .with_tenant(Value::Uuid(tenant))
            .with_role(DIAG_ROLE),
    )
}
