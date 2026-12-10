//! Row decoding.

use std::collections::BTreeSet;

use ko_kernel::{CommitId, Edge, EdgeId, LabelSet, Node, NodeId, Props, ScopeId, TypeName};
use ko_store::{Commit, StoreError};
use sqlx::Row;
use sqlx::postgres::PgRow;
use uuid::Uuid;

use crate::error::be;

pub(crate) fn node_from_row(row: &PgRow) -> Result<Node, StoreError> {
    let id: Uuid = row.try_get("node_id").map_err(be)?;
    node_from_row_as(row, NodeId::from_uuid(id))
}

/// A node from a row whose id is known (a history row does not select it).
pub(crate) fn node_from_row_as(row: &PgRow, id: NodeId) -> Result<Node, StoreError> {
    let ty: Option<String> = row.try_get("ty").map_err(be)?;
    let props: Option<serde_json::Value> = row.try_get("props").map_err(be)?;
    let labels: Option<serde_json::Value> = row.try_get("labels").map_err(be)?;
    let scopes: Option<serde_json::Value> = row.try_get("scopes").map_err(be)?;
    let props: Props = serde_json::from_value(props.unwrap_or_default()).map_err(be)?;
    let labels: LabelSet = serde_json::from_value(labels.unwrap_or_default()).map_err(be)?;
    let scopes: BTreeSet<ScopeId> =
        serde_json::from_value(scopes.unwrap_or_default()).map_err(be)?;
    Ok(Node {
        id,
        ty: TypeName::new(ty.unwrap_or_default()),
        props,
        labels,
        scopes,
    })
}

/// A stored version (spec 0190): the node and the commit that wrote it.
pub(crate) fn version_from_row(row: &PgRow) -> Result<ko_store::NodeVersion, StoreError> {
    let commit: String = row.try_get("commit_id").map_err(be)?;
    Ok(ko_store::NodeVersion {
        commit: CommitId::new(commit),
        node: node_from_row(row)?,
    })
}

pub(crate) fn edge_from_row(row: &PgRow) -> Result<Edge, StoreError> {
    let id: Uuid = row.try_get("edge_id").map_err(be)?;
    let ty: Option<String> = row.try_get("ty").map_err(be)?;
    let from: Option<Uuid> = row.try_get("from_id").map_err(be)?;
    let to: Option<Uuid> = row.try_get("to_id").map_err(be)?;
    let props: Option<serde_json::Value> = row.try_get("props").map_err(be)?;
    Ok(Edge {
        id: EdgeId::from_uuid(id),
        ty: TypeName::new(ty.unwrap_or_default()),
        from: NodeId::from_uuid(from.unwrap_or_default()),
        to: NodeId::from_uuid(to.unwrap_or_default()),
        props: serde_json::from_value(props.unwrap_or_default()).map_err(be)?,
    })
}

pub(crate) fn commit_from_row(row: &PgRow) -> Result<Commit, StoreError> {
    let id: String = row.try_get("id").map_err(be)?;
    let parents: Vec<String> = row.try_get("parents").map_err(be)?;
    let meta: serde_json::Value = row.try_get("meta").map_err(be)?;
    let cn: Vec<Uuid> = row.try_get("changed_nodes").map_err(be)?;
    let ce: Vec<Uuid> = row.try_get("changed_edges").map_err(be)?;
    Ok(Commit {
        id: CommitId::new(id),
        parents: parents.into_iter().map(CommitId::new).collect(),
        meta: serde_json::from_value(meta).map_err(be)?,
        changed_nodes: cn.into_iter().map(NodeId::from_uuid).collect(),
        changed_edges: ce.into_iter().map(EdgeId::from_uuid).collect(),
    })
}

pub(crate) fn json_text<T: serde::Serialize>(v: &T) -> Result<String, StoreError> {
    serde_json::to_string(v).map_err(be)
}
