//! The write path: versions, lines, vector clocks, integrity and the commit record.

use std::collections::{BTreeMap, BTreeSet};

use ko_kernel::{CommitId, CommitMeta, EdgeId, NodeId, TenantId};
use ko_store::{Change, Commit, Item, ItemValue, StoreError};
use slate_kernel::RecordTransaction;
use slate_tuple::Value;

use crate::commit_id::commit_id;
use crate::model::{CommitBody, CommitRec, ItemRow, Pos, Vc, commit_row, pos_of, winner};
use crate::read::{Cx, R, View, edges_incident, item_at, item_rows, meta_n, u};

/// Dedupes a change list the way `Snapshot::apply` would: the last change to an id wins.
pub(crate) fn final_state(changes: &[Change]) -> BTreeMap<Item, Option<ItemValue>> {
    let mut out = BTreeMap::new();
    for c in changes {
        match c {
            Change::PutNode(n) => {
                out.insert(Item::Node(n.id), Some(ItemValue::Node(n.clone())));
            }
            Change::DeleteNode(i) => {
                out.insert(Item::Node(*i), None);
            }
            Change::PutEdge(e) => {
                out.insert(Item::Edge(e.id), Some(ItemValue::Edge(e.clone())));
            }
            Change::DeleteEdge(i) => {
                out.insert(Item::Edge(*i), None);
            }
        }
    }
    out
}

pub(crate) fn changed_ids(changes: &[Change]) -> (Vec<NodeId>, Vec<EdgeId>) {
    let mut nodes = BTreeSet::new();
    let mut edges = BTreeSet::new();
    for c in changes {
        match c {
            Change::PutNode(n) => {
                nodes.insert(n.id);
            }
            Change::DeleteNode(i) => {
                nodes.insert(*i);
            }
            Change::PutEdge(e) => {
                edges.insert(e.id);
            }
            Change::DeleteEdge(i) => {
                edges.insert(*i);
            }
        }
    }
    (nodes.into_iter().collect(), edges.into_iter().collect())
}

pub(crate) fn max_vc(a: &Vc, b: &Vc) -> Vc {
    let mut out = a.clone();
    for (l, s) in b {
        let e = out.entry(*l).or_insert(0);
        *e = (*e).max(*s);
    }
    out
}

/// Incremental referential integrity of a change set against the state at `parent`.
/// `Err(DanglingEdge)` names the violation with the lowest edge id, as a full check would.
pub(crate) async fn check_integrity(
    v: &View<'_, '_>,
    cx: &Cx<'_>,
    parent: &Vc,
    fin: &BTreeMap<Item, Option<ItemValue>>,
) -> R<()> {
    let mut bad: Vec<(EdgeId, u8, NodeId)> = Vec::new();
    let node_live = |id: NodeId| fin.get(&Item::Node(id)).map(Option::is_some);
    for (item, val) in fin {
        if let (Item::Edge(eid), Some(ItemValue::Edge(e))) = (item, val) {
            for (ord, end) in [(0u8, e.from), (1u8, e.to)] {
                let exists = match node_live(end) {
                    Some(b) => b,
                    None => item_at(v, cx, &Item::Node(end), parent).await?.is_some(),
                };
                if !exists {
                    bad.push((*eid, ord, end));
                }
            }
        }
    }
    for (item, val) in fin {
        if let (Item::Node(nid), None) = (item, val) {
            for outgoing in [true, false] {
                for e in edges_incident(v, cx, parent, *nid, outgoing, None).await? {
                    // An edge in the change set is judged by its new value above.
                    if !fin.contains_key(&Item::Edge(e.id)) {
                        bad.push((e.id, u8::from(!outgoing), *nid));
                    }
                }
            }
        }
    }
    match bad.into_iter().min() {
        Some((edge, _, missing)) => Err(StoreError::DanglingEdge { edge, missing }.into()),
        None => Ok(()),
    }
}

/// What a commit writes besides its own `changes`: items whose merged value must be pinned.
pub(crate) struct Written {
    pub(crate) commit: Commit,
}

/// Writes one commit: version rows (and the tombstones that keep the position indexes honest),
/// the commit record, the counters. The caller moves the branch pointer.
///
/// `parents[0]` is the line the new commit extends. `values` holds every item that gets a
/// version at this commit, with its value after the commit (`None` = deleted); items outside
/// `changes` (merge pins) are written the same way.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn write_commit(
    txn: &RecordTransaction<'_>,
    cx: &Cx<'_>,
    parents: &[CommitRec],
    meta: CommitMeta,
    changes: &[Change],
    values: &BTreeMap<Item, Option<ItemValue>>,
) -> R<Written> {
    let v = View::Txn(txn);
    let tenant = cx.tenant;
    let parent_ids: Vec<CommitId> = parents.iter().map(|p| p.id.clone()).collect();
    let id = commit_id(TenantId::from_uuid(tenant), &parent_ids, &meta, changes)?;

    // Counters. Every commit of a tenant reads and writes these rows, so concurrent commits on
    // one tenant conflict here by construction (see the report).
    let gseq = meta_n(&v, cx, "gseq").await?.unwrap_or(0) + 1;
    let first = parents.first();
    let (line, lseq, new_line) = match first {
        None => (1, 1, true),
        Some(p) => {
            let tip_pk = [u(tenant), Value::U64(p.line)];
            let tip = match v.get(cx, &cx.t.line, &tip_pk).await? {
                Some(row) => crate::model::as_u64(&row, 2)?,
                None => 0,
            };
            if tip == p.lseq {
                (p.line, p.lseq + 1, false)
            } else {
                let next = meta_n(&v, cx, "line_next").await?.unwrap_or(2);
                txn.upsert(
                    &cx.sec,
                    &cx.t.meta,
                    &meta_row(tenant, "line_next", next + 1),
                )
                .await?;
                (next, 1, true)
            }
        }
    };
    let _ = new_line;
    txn.upsert(&cx.sec, &cx.t.meta, &meta_row(tenant, "gseq", gseq))
        .await?;
    txn.upsert(
        &cx.sec,
        &cx.t.line,
        &slate_schema::Row::new(vec![u(tenant), Value::U64(line), Value::U64(lseq)]),
    )
    .await?;

    let mut vc = Vc::new();
    for p in parents {
        vc = max_vc(&vc, &p.body.vc);
    }
    vc.insert(line, lseq);

    // Version rows.
    let mut rows: Vec<slate_schema::Row> = Vec::new();
    let parent_vcs: Vec<&Vc> = parents.iter().map(|p| &p.body.vc).collect();
    for (item, value) in values {
        let existing = item_rows(&v, cx, item).await?;
        let mut preds: Vec<Pos> = Vec::new();
        for pvc in &parent_vcs {
            if let Some(w) = winner(&existing, pvc)
                && w.live
                && !preds.contains(&w.pos)
            {
                preds.push(w.pos.clone());
            }
        }
        let new_pos = value.as_ref().map(pos_of);
        if let Some(val) = value {
            rows.push(ItemRow::live_row(item, val, line, lseq, gseq, &id)?.to_row(tenant));
        }
        let mut slot = 1;
        for p in preds {
            if Some(&p) != new_pos.as_ref() {
                rows.push(ItemRow::tombstone(item, p, slot, line, lseq, gseq, &id).to_row(tenant));
                slot += 1;
            }
        }
    }
    if !rows.is_empty() {
        txn.insert_many(&cx.sec, &cx.t.item, &rows).await?;
    }

    let (changed_nodes, changed_edges) = changed_ids(changes);
    let depth = parents.iter().map(|p| p.body.depth + 1).max().unwrap_or(0);
    let rec = CommitRec {
        id,
        gseq,
        line,
        lseq,
        body: CommitBody {
            parents: parent_ids,
            meta,
            changed_nodes,
            changed_edges,
            vc,
            depth,
        },
    };
    txn.insert(&cx.sec, &cx.t.commit, &commit_row(tenant, &rec)?)
        .await?;
    Ok(Written {
        commit: rec.commit(),
    })
}

pub(crate) fn meta_row(tenant: uuid::Uuid, key: &str, n: u64) -> slate_schema::Row {
    slate_schema::Row::new(vec![u(tenant), Value::Str(key.to_owned()), Value::U64(n)])
}

pub(crate) fn ref_row(tenant: uuid::Uuid, branch: &str, head: &CommitId) -> slate_schema::Row {
    slate_schema::Row::new(vec![
        u(tenant),
        Value::Str(branch.to_owned()),
        Value::Str(head.as_str().to_owned()),
    ])
}
