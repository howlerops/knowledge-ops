//! Row codecs and the pure parts of the model: version rows, vector clocks, positions.

use std::collections::BTreeMap;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use ko_kernel::{CommitId, CommitMeta, Edge, EdgeId, Node, NodeId};
use ko_store::{Commit, Item, ItemValue, StoreError};
use serde::{Deserialize, Serialize};
use slate_schema::Row;
use slate_tuple::Value;
use uuid::Uuid;

pub(crate) type Vc = BTreeMap<u64, u64>;

/// Stored in `ko_commit.body`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CommitBody {
    pub(crate) parents: Vec<CommitId>,
    pub(crate) meta: CommitMeta,
    pub(crate) changed_nodes: Vec<NodeId>,
    pub(crate) changed_edges: Vec<EdgeId>,
    /// Vector clock: for each line, the highest line-sequence among this commit's ancestors
    /// (itself included). A version row `(line, lseq)` is visible iff `lseq <= vc[line]`.
    pub(crate) vc: Vc,
    pub(crate) depth: u64,
}

/// A commit as stored.
#[derive(Debug, Clone)]
pub(crate) struct CommitRec {
    pub(crate) id: CommitId,
    pub(crate) gseq: u64,
    pub(crate) line: u64,
    pub(crate) lseq: u64,
    pub(crate) body: CommitBody,
}

impl CommitRec {
    pub(crate) fn commit(&self) -> Commit {
        Commit {
            id: self.id.clone(),
            parents: self.body.parents.clone(),
            meta: self.body.meta.clone(),
            changed_nodes: self.body.changed_nodes.clone(),
            changed_edges: self.body.changed_edges.clone(),
        }
    }
    pub(crate) fn at(&self) -> DateTime<Utc> {
        self.body.meta.at
    }
}

pub(crate) fn json<T: Serialize>(v: &T) -> Result<Vec<u8>, StoreError> {
    serde_json::to_vec(v).map_err(|e| StoreError::Backend(format!("encode: {e}")))
}

pub(crate) fn unjson<T: for<'de> Deserialize<'de>>(b: &[u8]) -> Result<T, StoreError> {
    serde_json::from_slice(b).map_err(|e| StoreError::Backend(format!("decode: {e}")))
}

fn col(row: &Row, i: usize) -> Result<&Value, StoreError> {
    row.values()
        .get(i)
        .ok_or_else(|| StoreError::Backend(format!("row has no column {i}")))
}

pub(crate) fn as_u64(row: &Row, i: usize) -> Result<u64, StoreError> {
    match col(row, i)? {
        Value::U64(n) => Ok(*n),
        Value::I64(n) => u64::try_from(*n).map_err(|_| StoreError::Backend("negative".into())),
        other => Err(StoreError::Backend(format!(
            "column {i}: expected u64, got {other:?}"
        ))),
    }
}

pub(crate) fn as_str(row: &Row, i: usize) -> Result<String, StoreError> {
    match col(row, i)? {
        Value::Str(s) => Ok(s.clone()),
        other => Err(StoreError::Backend(format!(
            "column {i}: expected str, got {other:?}"
        ))),
    }
}

pub(crate) fn as_bytes(row: &Row, i: usize) -> Result<Bytes, StoreError> {
    match col(row, i)? {
        Value::Bytes(b) => Ok(b.clone()),
        other => Err(StoreError::Backend(format!(
            "column {i}: expected bytes, got {other:?}"
        ))),
    }
}

fn opt_uuid(row: &Row, i: usize) -> Result<Option<Uuid>, StoreError> {
    match col(row, i)? {
        Value::Null => Ok(None),
        Value::Uuid(u) => Ok(Some(*u)),
        other => Err(StoreError::Backend(format!(
            "column {i}: expected uuid, got {other:?}"
        ))),
    }
}

pub(crate) fn commit_row(tenant: Uuid, rec: &CommitRec) -> Result<Row, StoreError> {
    Ok(Row::new(vec![
        Value::Uuid(tenant),
        Value::Str(rec.id.as_str().to_owned()),
        Value::U64(rec.gseq),
        Value::U64(rec.line),
        Value::U64(rec.lseq),
        Value::Bytes(Bytes::from(json(&rec.body)?)),
    ]))
}

pub(crate) fn commit_from_row(row: &Row) -> Result<CommitRec, StoreError> {
    Ok(CommitRec {
        id: CommitId::new(as_str(row, 1)?),
        gseq: as_u64(row, 2)?,
        line: as_u64(row, 3)?,
        lseq: as_u64(row, 4)?,
        body: unjson(&as_bytes(row, 5)?)?,
    })
}

/// What an index sees of an item version: where it is listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pos {
    pub(crate) ty: String,
    pub(crate) from: Option<Uuid>,
    pub(crate) to: Option<Uuid>,
}

pub(crate) fn pos_of(v: &ItemValue) -> Pos {
    match v {
        ItemValue::Node(n) => Pos {
            ty: n.ty.as_str().to_owned(),
            from: None,
            to: None,
        },
        ItemValue::Edge(e) => Pos {
            ty: e.ty.as_str().to_owned(),
            from: Some(e.from.as_uuid()),
            to: Some(e.to.as_uuid()),
        },
    }
}

pub(crate) fn kind_of(item: &Item) -> (u64, Uuid) {
    match item {
        Item::Node(n) => (0, n.as_uuid()),
        Item::Edge(e) => (1, e.as_uuid()),
    }
}

/// One version row of `ko_item`.
#[derive(Debug, Clone)]
pub(crate) struct ItemRow {
    pub(crate) kind: u64,
    pub(crate) id: Uuid,
    pub(crate) line: u64,
    pub(crate) lseq: u64,
    pub(crate) slot: u64,
    pub(crate) gseq: u64,
    pub(crate) pos: Pos,
    pub(crate) live: bool,
    pub(crate) body: Bytes,
    pub(crate) commit: String,
}

impl ItemRow {
    pub(crate) fn to_row(&self, tenant: Uuid) -> Row {
        let opt = |u: Option<Uuid>| u.map_or(Value::Null, Value::Uuid);
        Row::new(vec![
            Value::Uuid(tenant),
            Value::U64(self.kind),
            Value::Uuid(self.id),
            Value::U64(self.line),
            Value::U64(self.lseq),
            Value::U64(self.slot),
            Value::U64(self.gseq),
            Value::Str(self.pos.ty.clone()),
            opt(self.pos.from),
            opt(self.pos.to),
            Value::Bool(self.live),
            Value::Bytes(self.body.clone()),
            Value::Str(self.commit.clone()),
        ])
    }

    pub(crate) fn from_row(row: &Row) -> Result<Self, StoreError> {
        let id = match col(row, 2)? {
            Value::Uuid(u) => *u,
            other => return Err(StoreError::Backend(format!("item id: {other:?}"))),
        };
        let live = match col(row, 10)? {
            Value::Bool(b) => *b,
            other => return Err(StoreError::Backend(format!("live: {other:?}"))),
        };
        Ok(Self {
            kind: as_u64(row, 1)?,
            id,
            line: as_u64(row, 3)?,
            lseq: as_u64(row, 4)?,
            slot: as_u64(row, 5)?,
            gseq: as_u64(row, 6)?,
            pos: Pos {
                ty: as_str(row, 7)?,
                from: opt_uuid(row, 8)?,
                to: opt_uuid(row, 9)?,
            },
            live,
            body: as_bytes(row, 11)?,
            commit: as_str(row, 12)?,
        })
    }

    pub(crate) fn visible(&self, vc: &Vc) -> bool {
        vc.get(&self.line).is_some_and(|m| self.lseq <= *m)
    }

    pub(crate) fn value(&self) -> Result<Option<ItemValue>, StoreError> {
        if !self.live {
            return Ok(None);
        }
        if self.kind == 0 {
            Ok(Some(ItemValue::Node(unjson::<Node>(&self.body)?)))
        } else {
            Ok(Some(ItemValue::Edge(unjson::<Edge>(&self.body)?)))
        }
    }

    pub(crate) fn live_row(
        item: &Item,
        value: &ItemValue,
        line: u64,
        lseq: u64,
        gseq: u64,
        commit: &CommitId,
    ) -> Result<Self, StoreError> {
        let (kind, id) = kind_of(item);
        let body = match value {
            ItemValue::Node(n) => json(n)?,
            ItemValue::Edge(e) => json(e)?,
        };
        Ok(Self {
            kind,
            id,
            line,
            lseq,
            slot: 0,
            gseq,
            pos: pos_of(value),
            live: true,
            body: Bytes::from(body),
            commit: commit.as_str().to_owned(),
        })
    }

    pub(crate) fn tombstone(
        item: &Item,
        pos: Pos,
        slot: u64,
        line: u64,
        lseq: u64,
        gseq: u64,
        commit: &CommitId,
    ) -> Self {
        let (kind, id) = kind_of(item);
        Self {
            kind,
            id,
            line,
            lseq,
            slot,
            gseq,
            pos,
            live: false,
            body: Bytes::new(),
            commit: commit.as_str().to_owned(),
        }
    }
}

/// The version of an item that is current at `vc`: the visible row with the highest global
/// sequence, a live row beating a tombstone of the same commit.
pub(crate) fn winner<'a>(
    rows: impl IntoIterator<Item = &'a ItemRow>,
    vc: &Vc,
) -> Option<&'a ItemRow> {
    rows.into_iter()
        .filter(|r| r.visible(vc))
        .max_by_key(|r| (r.gseq, r.live))
}
