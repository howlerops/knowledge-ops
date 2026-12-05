//! Reads over versioned item rows, generic over a snapshot or a transaction.

use std::collections::{BTreeMap, HashMap};

use ko_kernel::{BranchName, CommitId, Edge, Node, NodeId};
use ko_store::snapshot::Snapshot;
use ko_store::{Item, ItemValue, Ref, StoreError};
use slate_kernel::security::SecurityContext;
use slate_kernel::{
    AccessHint, Expr, KernelError, Query, RecordSnapshot, RecordTransaction, ScanOrder,
};
use slate_schema::IndexId;
use slate_schema::{Row, TableDef};
use slate_tuple::Value;
use uuid::Uuid;

use crate::model::{CommitRec, ItemRow, Vc, as_u64, commit_from_row, kind_of, winner};
use crate::schema::{Tables, item};

/// Internal error: a logical `StoreError` (never retried) or a slate-orm error (a conflict is
/// retried by the write loop).
#[derive(Debug)]
pub(crate) enum E {
    Store(StoreError),
    Kernel(KernelError),
}

impl From<StoreError> for E {
    fn from(e: StoreError) -> Self {
        E::Store(e)
    }
}

impl From<KernelError> for E {
    fn from(e: KernelError) -> Self {
        E::Kernel(e)
    }
}

impl From<E> for StoreError {
    fn from(e: E) -> Self {
        match e {
            E::Store(s) => s,
            E::Kernel(k) => StoreError::Backend(format!("slate-orm: {k}")),
        }
    }
}

pub(crate) type R<T> = Result<T, E>;

/// Who is asking and which tenant's rows: built once per call from a `TenantCtx`.
pub(crate) struct Cx<'a> {
    pub(crate) sec: SecurityContext,
    pub(crate) tenant: Uuid,
    pub(crate) t: &'a Tables,
}

/// A read view: a point-in-time snapshot, or the transaction of a write.
pub(crate) enum View<'a, 'b> {
    Snap(&'a RecordSnapshot<'b>),
    Txn(&'a RecordTransaction<'b>),
}

impl View<'_, '_> {
    pub(crate) async fn get(&self, cx: &Cx<'_>, table: &TableDef, pk: &[Value]) -> R<Option<Row>> {
        Ok(match self {
            View::Snap(s) => s.get(&cx.sec, table, pk).await?,
            View::Txn(t) => t.get(&cx.sec, table, pk).await?,
        })
    }

    pub(crate) async fn rows(&self, cx: &Cx<'_>, table: &TableDef, filter: Expr) -> R<Vec<Row>> {
        self.rows_hint(cx, table, filter, None).await
    }

    /// A filtered scan; `hint` names the index to walk. The planner is given no statistics here
    /// (it assumes an empty table and picks a table scan), so every query that must use an
    /// index says which.
    pub(crate) async fn rows_hint(
        &self,
        cx: &Cx<'_>,
        table: &TableDef,
        filter: Expr,
        hint: Option<AccessHint>,
    ) -> R<Vec<Row>> {
        let mut q = Query::all().filter(filter).order(ScanOrder::Ascending);
        q.hint = hint;
        Ok(match self {
            View::Snap(s) => s.execute(&cx.sec, table, &q).await?.collect().await?,
            View::Txn(t) => t.execute(&cx.sec, table, &q).await?.collect().await?,
        })
    }
}

pub(crate) fn u(v: Uuid) -> Value {
    Value::Uuid(v)
}

pub(crate) async fn meta_n(v: &View<'_, '_>, cx: &Cx<'_>, key: &str) -> R<Option<u64>> {
    let pk = [u(cx.tenant), Value::Str(key.to_owned())];
    match v.get(cx, &cx.t.meta, &pk).await? {
        Some(row) => Ok(Some(as_u64(&row, 2)?)),
        None => Ok(None),
    }
}

pub(crate) async fn graph_exists(v: &View<'_, '_>, cx: &Cx<'_>) -> R<bool> {
    Ok(meta_n(v, cx, "graph").await?.is_some())
}

pub(crate) async fn require_graph(v: &View<'_, '_>, cx: &Cx<'_>) -> R<()> {
    if graph_exists(v, cx).await? {
        Ok(())
    } else {
        Err(StoreError::GraphNotFound.into())
    }
}

pub(crate) async fn head_of(v: &View<'_, '_>, cx: &Cx<'_>, b: &BranchName) -> R<Option<CommitId>> {
    let pk = [u(cx.tenant), Value::Str(b.to_string())];
    match v.get(cx, &cx.t.rf, &pk).await? {
        Some(row) => Ok(Some(CommitId::new(crate::model::as_str(&row, 2)?))),
        None => Ok(None),
    }
}

pub(crate) async fn commit_rec(
    v: &View<'_, '_>,
    cx: &Cx<'_>,
    id: &CommitId,
) -> R<Option<CommitRec>> {
    let pk = [u(cx.tenant), Value::Str(id.as_str().to_owned())];
    match v.get(cx, &cx.t.commit, &pk).await? {
        Some(row) => Ok(Some(commit_from_row(&row)?)),
        None => Ok(None),
    }
}

pub(crate) async fn all_commits(v: &View<'_, '_>, cx: &Cx<'_>) -> R<HashMap<CommitId, CommitRec>> {
    let mut out = HashMap::new();
    for row in v.rows(cx, &cx.t.commit, Expr::True).await? {
        let rec = commit_from_row(&row)?;
        out.insert(rec.id.clone(), rec);
    }
    Ok(out)
}

/// The commit a ref names, or the error `MemoryStore` gives.
pub(crate) async fn resolve(v: &View<'_, '_>, cx: &Cx<'_>, at: &Ref) -> R<CommitRec> {
    let id = match at {
        Ref::Branch(b) => head_of(v, cx, b)
            .await?
            .ok_or_else(|| StoreError::BranchNotFound(b.to_string()))?,
        Ref::Commit(c) => c.clone(),
    };
    commit_rec(v, cx, &id)
        .await?
        .ok_or_else(|| StoreError::CommitNotFound(id.to_string()).into())
}

fn item_filter(kind: u64, id: Uuid) -> Expr {
    Expr::all([
        Expr::eq(item::KIND, Value::U64(kind)),
        Expr::eq(item::ID, u(id)),
    ])
}

/// Every version row of one item.
pub(crate) async fn item_rows(v: &View<'_, '_>, cx: &Cx<'_>, it: &Item) -> R<Vec<ItemRow>> {
    let (kind, id) = kind_of(it);
    v.rows(cx, &cx.t.item, item_filter(kind, id))
        .await?
        .iter()
        .map(|r| ItemRow::from_row(r).map_err(E::from))
        .collect()
}

/// The value of one item at a vector clock.
pub(crate) async fn item_at(
    v: &View<'_, '_>,
    cx: &Cx<'_>,
    it: &Item,
    vc: &Vc,
) -> R<Option<ItemValue>> {
    let rows = item_rows(v, cx, it).await?;
    Ok(match winner(&rows, vc) {
        Some(w) => w.value()?,
        None => None,
    })
}

/// Winners per (kind, id) among rows, at `vc`; live ones only unless `keep_dead`.
fn group(rows: Vec<ItemRow>, vc: &Vc) -> BTreeMap<(u64, Uuid), ItemRow> {
    let mut best: BTreeMap<(u64, Uuid), ItemRow> = BTreeMap::new();
    for r in rows {
        if !r.visible(vc) {
            continue;
        }
        let k = (r.kind, r.id);
        match best.get(&k) {
            Some(cur) if (cur.gseq, cur.live) >= (r.gseq, r.live) => {}
            _ => {
                best.insert(k, r);
            }
        }
    }
    best
}

/// Winning rows of a filtered scan (one query): the caller's filter picks the index.
pub(crate) async fn winners(
    v: &View<'_, '_>,
    cx: &Cx<'_>,
    filter: Expr,
    index: Option<IndexId>,
    vc: &Vc,
) -> R<BTreeMap<(u64, Uuid), ItemRow>> {
    let rows = v
        .rows_hint(cx, &cx.t.item, filter, index.map(AccessHint::Index))
        .await?
        .iter()
        .map(ItemRow::from_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(group(rows, vc))
}

pub(crate) fn nodes_of(w: &BTreeMap<(u64, Uuid), ItemRow>, ty: Option<&str>) -> R<Vec<Node>> {
    let mut out = Vec::new();
    for r in w.values().filter(|r| r.kind == 0 && r.live) {
        if ty.is_some_and(|t| r.pos.ty != t) {
            continue;
        }
        if let Some(ItemValue::Node(n)) = r.value()? {
            out.push(n);
        }
    }
    Ok(out)
}

pub(crate) fn edges_of(w: &BTreeMap<(u64, Uuid), ItemRow>) -> R<Vec<Edge>> {
    let mut out = Vec::new();
    for r in w.values().filter(|r| r.kind == 1 && r.live) {
        if let Some(ItemValue::Edge(e)) = r.value()? {
            out.push(e);
        }
    }
    Ok(out)
}

pub(crate) async fn nodes_by_type(
    v: &View<'_, '_>,
    cx: &Cx<'_>,
    vc: &Vc,
    ty: &str,
) -> R<Vec<Node>> {
    let f = Expr::all([
        Expr::eq(item::KIND, Value::U64(0)),
        Expr::eq(item::TY, Value::Str(ty.to_owned())),
    ]);
    let w = winners(v, cx, f, Some(IndexId(11)), vc).await?;
    // A live winner of another type cannot appear here: a type change writes a tombstone at the
    // old position, which outranks the old version.
    nodes_of(&w, Some(ty))
}

pub(crate) async fn edges_incident(
    v: &View<'_, '_>,
    cx: &Cx<'_>,
    vc: &Vc,
    node: NodeId,
    outgoing: bool,
    ty: Option<&str>,
) -> R<Vec<Edge>> {
    let col = if outgoing { item::FROM } else { item::TO };
    let mut terms = vec![Expr::eq(col, u(node.as_uuid()))];
    if let Some(t) = ty {
        terms.push(Expr::eq(item::TY, Value::Str(t.to_owned())));
    }
    let w = winners(
        v,
        cx,
        Expr::all(terms),
        Some(IndexId(if outgoing { 12 } else { 13 })),
        vc,
    )
    .await?;
    let mut edges = edges_of(&w)?;
    edges.retain(|e| {
        let end = if outgoing { e.from } else { e.to };
        end == node && ty.is_none_or(|t| e.ty.as_str() == t)
    });
    Ok(edges)
}

/// The whole graph at a vector clock.
pub(crate) async fn load_snapshot(v: &View<'_, '_>, cx: &Cx<'_>, vc: &Vc) -> R<Snapshot> {
    let w = winners(v, cx, Expr::True, None, vc).await?;
    let mut snap = Snapshot::default();
    for n in nodes_of(&w, None)? {
        snap.nodes.insert(n.id, n);
    }
    for e in edges_of(&w)? {
        snap.edges.insert(e.id, e);
    }
    Ok(snap)
}
