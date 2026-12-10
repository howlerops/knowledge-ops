//! Writing one commit inside a transaction whose branch row the caller has locked.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use ko_kernel::{CommitId, CommitMeta, Edge, EdgeId, Node, NodeId, TenantCtx};
use ko_store::{Change, Commit, StoreError};
use sqlx::{AssertSqlSafe, PgConnection, Row};
use uuid::Uuid;

use crate::error::be;
use crate::ident::{commit_id, node_token_text};
use crate::lineage::Head;
use crate::rows::json_text;
use crate::sql;

pub(crate) struct Written {
    pub commit: Commit,
    pub head: Head,
}

/// Writes one commit on `branch`. `head` is the branch's current head, `seq` a fresh sequence
/// value. Nothing is cached here: the caller caches the new head after COMMIT, so a rolled-back
/// transaction leaves no phantom commit behind.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn write_commit(
    tx: &mut PgConnection,
    ctx: &TenantCtx,
    branch: &str,
    head: &Head,
    seq: i64,
    parents: Vec<CommitId>,
    depth: i32,
    changes: &[Change],
    meta: CommitMeta,
    typed_text: bool,
) -> Result<Written, StoreError> {
    let tenant = ctx.tenant().as_uuid();
    // Final state of every id the commit touches: the last change to an id wins.
    let mut fnodes: BTreeMap<NodeId, Option<&Node>> = BTreeMap::new();
    let mut fedges: BTreeMap<EdgeId, Option<&Edge>> = BTreeMap::new();
    for c in changes {
        match c {
            Change::PutNode(n) => {
                fnodes.insert(n.id, Some(n));
            }
            Change::DeleteNode(i) => {
                fnodes.insert(*i, None);
            }
            Change::PutEdge(e) => {
                fedges.insert(e.id, Some(e));
            }
            Change::DeleteEdge(i) => {
                fedges.insert(*i, None);
            }
        }
    }
    check_integrity(tx, tenant, head, &fnodes, &fedges).await?;

    let id = commit_id(ctx.tenant(), &parents, &meta, changes)?;
    // Extend the head's line if the head is still its tip, else start a new line.
    let extended = sqlx::query(
        "UPDATE lines SET tip_seq = $3 WHERE tenant = $1 AND line = $2 AND tip_seq = $4",
    )
    .bind(tenant)
    .bind(head.line)
    .bind(seq)
    .bind(head.seq)
    .execute(&mut *tx)
    .await
    .map_err(be)?
    .rows_affected()
        == 1;
    let (line, lines, maxs) = if extended {
        let mut maxs = head.maxs.clone();
        if let Some(last) = maxs.last_mut() {
            *last = seq;
        }
        (head.line, head.lines.clone(), maxs)
    } else {
        sqlx::query("INSERT INTO lines (tenant, line, tip_seq) VALUES ($1, $2, $2)")
            .bind(tenant)
            .bind(seq)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        let mut lines = head.lines.clone();
        let mut maxs = head.maxs.clone();
        lines.push(seq);
        maxs.push(seq);
        (seq, lines, maxs)
    };
    let changed_nodes: Vec<Uuid> = fnodes.keys().map(|n| n.as_uuid()).collect();
    let changed_edges: Vec<Uuid> = fedges.keys().map(|e| e.as_uuid()).collect();
    sqlx::query(sql::INSERT_COMMIT)
        .bind(tenant)
        .bind(seq)
        .bind(id.as_str())
        .bind(parents.iter().map(|p| p.to_string()).collect::<Vec<_>>())
        .bind(serde_json::to_value(&meta).map_err(be)?)
        .bind(meta.at)
        .bind(line)
        .bind(depth)
        .bind(&lines)
        .bind(&maxs)
        .bind(&changed_nodes)
        .bind(&changed_edges)
        .execute(&mut *tx)
        .await
        .map_err(be)?;

    if !fnodes.is_empty() {
        let mut ids = Vec::new();
        let mut del = Vec::new();
        let mut ty: Vec<Option<String>> = Vec::new();
        let mut props: Vec<Option<String>> = Vec::new();
        let mut labels: Vec<Option<String>> = Vec::new();
        let mut scopes: Vec<Option<String>> = Vec::new();
        let mut tok: Vec<Option<String>> = Vec::new();
        for (nid, n) in &fnodes {
            ids.push(nid.as_uuid());
            match n {
                Some(n) => {
                    del.push(false);
                    ty.push(Some(n.ty.to_string()));
                    props.push(Some(json_text(&n.props)?));
                    labels.push(Some(json_text(&n.labels)?));
                    scopes.push(Some(json_text(&n.scopes)?));
                    tok.push(Some(node_token_text(&n.props)));
                }
                None => {
                    del.push(true);
                    ty.push(None);
                    props.push(None);
                    labels.push(None);
                    scopes.push(None);
                    tok.push(None);
                }
            }
        }
        sqlx::query(if typed_text {
            sql::INSERT_NODES
        } else {
            sql::INSERT_NODES_UNTYPED
        })
        .bind(tenant)
        .bind(seq)
        .bind(line)
        .bind(ids)
        .bind(del)
        .bind(ty)
        .bind(props)
        .bind(labels)
        .bind(scopes)
        .bind(tok)
        .execute(&mut *tx)
        .await
        .map_err(be)?;
    }
    if !fedges.is_empty() {
        let mut ids = Vec::new();
        let mut del = Vec::new();
        let mut ty: Vec<Option<String>> = Vec::new();
        let mut from: Vec<Option<Uuid>> = Vec::new();
        let mut to: Vec<Option<Uuid>> = Vec::new();
        let mut props: Vec<Option<String>> = Vec::new();
        for (eid, e) in &fedges {
            ids.push(eid.as_uuid());
            match e {
                Some(e) => {
                    del.push(false);
                    ty.push(Some(e.ty.to_string()));
                    from.push(Some(e.from.as_uuid()));
                    to.push(Some(e.to.as_uuid()));
                    props.push(Some(json_text(&e.props)?));
                }
                None => {
                    del.push(true);
                    ty.push(None);
                    from.push(None);
                    to.push(None);
                    props.push(None);
                }
            }
        }
        sqlx::query(sql::INSERT_EDGES)
            .bind(tenant)
            .bind(seq)
            .bind(line)
            .bind(ids)
            .bind(del)
            .bind(ty)
            .bind(from)
            .bind(to)
            .bind(props)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
    }
    sqlx::query(sql::BRANCH_SET_HEAD)
        .bind(tenant)
        .bind(branch)
        .bind(id.as_str())
        .bind(seq)
        .bind(line)
        .bind(depth)
        .bind(&lines)
        .bind(&maxs)
        .execute(&mut *tx)
        .await
        .map_err(be)?;

    let new_head = Head {
        id: id.to_string(),
        seq,
        line,
        depth,
        lines,
        maxs,
    };
    Ok(Written {
        commit: Commit {
            id,
            parents,
            meta,
            changed_nodes: fnodes.keys().copied().collect(),
            changed_edges: fedges.keys().copied().collect(),
        },
        head: new_head,
    })
}

/// Every edge must have both endpoints in the state after the commit. The state before it held
/// that invariant, so only edges the commit writes and edges at nodes it deletes can be wrong.
async fn check_integrity(
    tx: &mut PgConnection,
    tenant: Uuid,
    head: &Head,
    fnodes: &BTreeMap<NodeId, Option<&Node>>,
    fedges: &BTreeMap<EdgeId, Option<&Edge>>,
) -> Result<(), StoreError> {
    let mut bad: Vec<(EdgeId, NodeId)> = Vec::new();
    let deleted: Vec<Uuid> = fnodes
        .iter()
        .filter(|(_, n)| n.is_none())
        .map(|(id, _)| id.as_uuid())
        .collect();
    // Edges written by the commit: both ends alive after it.
    let mut need: BTreeSet<Uuid> = BTreeSet::new();
    for e in fedges.values().flatten() {
        for end in [e.from, e.to] {
            if !fnodes.contains_key(&end) {
                need.insert(end.as_uuid());
            }
        }
    }
    let mut alive: HashSet<Uuid> = HashSet::new();
    if !need.is_empty() {
        let rows = sqlx::query(AssertSqlSafe(sql::INTEGRITY_ALIVE.as_str()))
            .bind(tenant)
            .bind(&head.lines)
            .bind(&head.maxs)
            .bind(need.iter().copied().collect::<Vec<_>>())
            .fetch_all(&mut *tx)
            .await
            .map_err(be)?;
        for r in &rows {
            alive.insert(r.try_get("node_id").map_err(be)?);
        }
    }
    for e in fedges.values().flatten() {
        for end in [e.from, e.to] {
            let missing = match fnodes.get(&end) {
                Some(Some(_)) => false,
                Some(None) => true,
                None => !alive.contains(&end.as_uuid()),
            };
            if missing {
                bad.push((e.id, end));
                break;
            }
        }
    }
    // Edges that already exist and end at a node the commit deletes.
    if !deleted.is_empty() {
        let rows = sqlx::query(AssertSqlSafe(sql::INTEGRITY_EDGES_AT.as_str()))
            .bind(tenant)
            .bind(&head.lines)
            .bind(&head.maxs)
            .bind(&deleted)
            .fetch_all(&mut *tx)
            .await
            .map_err(be)?;
        for r in &rows {
            let eid = EdgeId::from_uuid(r.try_get("edge_id").map_err(be)?);
            if fedges.contains_key(&eid) {
                continue; // rewritten or deleted by this commit: checked above or gone
            }
            let from: Uuid = r.try_get("from_id").map_err(be)?;
            let to: Uuid = r.try_get("to_id").map_err(be)?;
            for end in [from, to] {
                if deleted.contains(&end) {
                    bad.push((eid, NodeId::from_uuid(end)));
                    break;
                }
            }
        }
    }
    bad.sort_by_key(|(e, _)| *e);
    match bad.first() {
        Some((edge, missing)) => Err(StoreError::DanglingEdge {
            edge: *edge,
            missing: *missing,
        }),
        None => Ok(()),
    }
}
