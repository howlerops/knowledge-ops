//! A commit with its lineage, and the commit graph helpers purge and merge need.

use std::collections::{HashMap, HashSet};

use ko_store::StoreError;
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use crate::error::be;

/// A commit with its lineage: what a read needs to know to see exactly that commit.
#[derive(Debug, Clone)]
pub struct Head {
    pub id: String,
    pub seq: i64,
    pub line: i64,
    pub depth: i32,
    pub lines: Vec<i64>,
    pub maxs: Vec<i64>,
}

impl Head {
    pub(crate) fn from_row(row: &PgRow) -> Result<Self, StoreError> {
        Ok(Head {
            id: row.try_get("id").map_err(be)?,
            seq: row.try_get("seq").map_err(be)?,
            line: row.try_get("line").map_err(be)?,
            depth: row.try_get("depth").map_err(be)?,
            lines: row.try_get("lin_lines").map_err(be)?,
            maxs: row.try_get("lin_max").map_err(be)?,
        })
    }
}

pub(crate) struct CommitInfo {
    pub head: Head,
    pub parents: Vec<String>,
}

/// All commits of the tenant, by id.
pub(crate) async fn all_commits(
    conn: &mut PgConnection,
    tenant: Uuid,
) -> Result<HashMap<String, CommitInfo>, StoreError> {
    commits_from(conn, tenant, 0).await
}

/// The commits of the tenant with `seq >= from`, by id. A commit's parents always have a smaller
/// `seq`, so every descendant of the commit at `from` is in this set (spec 0190): a purge reads
/// the few commits after its boundary, not the whole history.
pub(crate) async fn commits_from(
    conn: &mut PgConnection,
    tenant: Uuid,
    from: i64,
) -> Result<HashMap<String, CommitInfo>, StoreError> {
    let rows = sqlx::query(
        "SELECT id, seq, line, depth, lin_lines, lin_max, parents FROM commits WHERE tenant = $1 AND seq >= $2",
    )
    .bind(tenant)
    .bind(from)
    .fetch_all(conn)
    .await
    .map_err(be)?;
    let mut out = HashMap::with_capacity(rows.len());
    for r in &rows {
        let head = Head::from_row(r)?;
        let parents: Vec<String> = r.try_get("parents").map_err(be)?;
        out.insert(head.id.clone(), CommitInfo { head, parents });
    }
    Ok(out)
}

pub(crate) fn ancestors(commits: &HashMap<String, CommitInfo>, id: &str) -> HashSet<String> {
    let mut seen = HashSet::new();
    let mut stack = vec![id.to_owned()];
    while let Some(c) = stack.pop() {
        if !seen.insert(c.clone()) {
            continue;
        }
        if let Some(r) = commits.get(&c) {
            stack.extend(r.parents.iter().cloned());
        }
    }
    seen
}

/// `id` and every commit that descends from it.
pub(crate) fn descendants(commits: &HashMap<String, CommitInfo>, id: &str) -> HashSet<String> {
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (cid, rec) in commits {
        for p in &rec.parents {
            children.entry(p.as_str()).or_default().push(cid.as_str());
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut stack = vec![id];
    while let Some(c) = stack.pop() {
        if !seen.insert(c.to_owned()) {
            continue;
        }
        if let Some(kids) = children.get(c) {
            stack.extend(kids.iter().copied());
        }
    }
    seen
}
