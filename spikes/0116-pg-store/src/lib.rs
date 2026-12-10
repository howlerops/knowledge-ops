//! Spike 0116: a prototype `ko_store::Store` on Postgres. Enough to measure, not to ship.
//!
//! Design in one paragraph (the report has the long form). Every commit gets a global,
//! increasing `seq`. Commits form *lines*, a line being a first-parent chain; a commit stores
//! its *lineage*, the `(line, max seq)` segments of its first-parent history. A row of
//! `node_versions` or `edge_versions` is visible at a commit when its line is in the lineage
//! and its seq is at most the line's max; the state of an item at a commit is its newest
//! visible version. Merge commits store the diff against their first parent (the trait says
//! so), so the first-parent chain is the whole state. A commit takes the branch row `FOR
//! UPDATE`, checks the expected head, and inserts its rows in one transaction: that row lock is
//! the single writer per branch which `HeadMoved` makes part of the contract.
//!
//! Lane note: nothing here is wired into the product; see `docs/spikes/0116-postgres-graph-store.md`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::str::FromStr;
use std::sync::{Arc, LazyLock, Mutex};

use chrono::{DateTime, Utc};
use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, LabelSet, Node, NodeId, Props, ScopeId,
    TenantCtx, TenantId, TypeName,
};
use ko_store::merge::{Merge, three_way};
use ko_store::snapshot::{Snapshot, changes_from_diff};
use ko_store::{
    BranchInfo, Change, ChangeSet, Choice, Commit, Diff, Item, MergeOutcome, MergeResolution,
    Purge, Purged, Ref, Replacement, SearchHit, Store, StoreError,
};
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgRow};
use sqlx::{AssertSqlSafe, PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

const SCHEMA: &str = include_str!("schema.sql");

fn be(e: impl std::fmt::Display) -> StoreError {
    StoreError::Backend(e.to_string())
}

// ---------------------------------------------------------------------------------------------
// Commit ids and tokens (the same as MemoryStore, so ids are comparable across backends)
// ---------------------------------------------------------------------------------------------

fn canonical(v: &serde_json::Value, out: &mut String) {
    use serde_json::Value;
    match v {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, &Value> = map.iter().collect();
            out.push('{');
            for (i, (k, v)) in sorted.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                canonical(v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(v, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

fn commit_id(
    tenant: TenantId,
    parents: &[CommitId],
    meta: &CommitMeta,
    changes: &[Change],
) -> Result<CommitId, StoreError> {
    let value = serde_json::json!([
        serde_json::to_value(tenant).map_err(be)?,
        serde_json::to_value(parents).map_err(be)?,
        serde_json::to_value(meta).map_err(be)?,
        serde_json::to_value(changes).map_err(be)?,
    ]);
    let mut text = String::new();
    canonical(&value, &mut text);
    Ok(CommitId::new(hex::encode(Sha256::digest(text.as_bytes()))))
}

/// Lower-cased alphanumeric words of `text`.
pub fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn collect_strings(v: &serde_json::Value, out: &mut BTreeSet<String>) {
    match v {
        serde_json::Value::String(s) => out.extend(tokens(s)),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        serde_json::Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

fn node_tokens(props: &Props) -> BTreeSet<String> {
    let mut words = BTreeSet::new();
    props.values().for_each(|v| collect_strings(v, &mut words));
    words
}

// ---------------------------------------------------------------------------------------------
// Lineage
// ---------------------------------------------------------------------------------------------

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
    fn from_row(row: &PgRow) -> Result<Self, StoreError> {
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

/// SQL: row `a` is visible at the lineage in parameters `$l` (bigint[]) and `$m` (bigint[]).
fn vis(a: &str, l: u8, m: u8) -> String {
    format!(
        "{a}.line = ANY(${l}::bigint[]) AND {a}.seq <= (${m}::bigint[])[array_position(${l}::bigint[], {a}.line)]"
    )
}

/// SQL: `v` is the newest visible version of its node (of any type, so a deletion or a type
/// change hides older rows). A correlated "newest visible row" probe on the primary key; the
/// first version of this spike used `NOT EXISTS (newer visible row)`, which the planner turned
/// into a merge anti-join that is quadratic in the versions of one node (251 ms against 33 ms
/// for a page that contained a node with 1,000 versions).
fn node_is_latest(l: u8, m: u8) -> String {
    format!(
        "v.seq = (SELECT w.seq FROM node_versions w WHERE w.tenant = v.tenant AND w.node_id = v.node_id AND {} ORDER BY w.seq DESC LIMIT 1)",
        vis("w", l, m)
    )
}

fn edge_is_latest(l: u8, m: u8) -> String {
    format!(
        "v.seq = (SELECT w.seq FROM edge_versions w WHERE w.tenant = v.tenant AND w.edge_id = v.edge_id AND {} ORDER BY w.seq DESC LIMIT 1)",
        vis("w", l, m)
    )
}

static SQL_GET_NODE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT node_id, deleted, ty, props, labels, scopes FROM node_versions v WHERE v.tenant = $1 AND v.node_id = $2 AND {} ORDER BY v.seq DESC LIMIT 1",
        vis("v", 3, 4)
    )
});

static SQL_GET_EDGE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT edge_id, deleted, ty, from_id, to_id, props FROM edge_versions v WHERE v.tenant = $1 AND v.edge_id = $2 AND {} ORDER BY v.seq DESC LIMIT 1",
        vis("v", 3, 4)
    )
});

static SQL_BY_TYPE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT node_id, deleted, ty, props, labels, scopes FROM node_versions v WHERE v.tenant = $1 AND v.ty = $2 AND NOT v.deleted AND v.node_id > $5 AND {} AND {} ORDER BY v.node_id LIMIT $6",
        vis("v", 3, 4),
        node_is_latest(3, 4)
    )
});

static SQL_SEARCH: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT v.node_id, (SELECT count(*) FROM unnest(v.tokens) t WHERE t = ANY($2::text[])) AS ov FROM node_versions v WHERE v.tenant = $1 AND v.tokens && $2::text[] AND ($5::text[] IS NULL OR v.ty = ANY($5::text[])) AND {} AND {} ORDER BY ov DESC, v.node_id LIMIT $6",
        vis("v", 3, 4),
        node_is_latest(3, 4)
    )
});

static SQL_EDGES_FROM: LazyLock<String> = LazyLock::new(|| edges_sql("from_id"));
static SQL_EDGES_TO: LazyLock<String> = LazyLock::new(|| edges_sql("to_id"));

fn edges_sql(col: &str) -> String {
    format!(
        "SELECT edge_id, deleted, ty, from_id, to_id, props FROM edge_versions v WHERE v.tenant = $1 AND v.{col} = $2 AND NOT v.deleted AND ($5::text IS NULL OR v.ty = $5) AND {} AND {} ORDER BY v.edge_id",
        vis("v", 3, 4),
        edge_is_latest(3, 4)
    )
}

static SQL_ALL_NODES: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT node_id, deleted, ty, props, labels, scopes FROM node_versions v WHERE v.tenant = $1 AND NOT v.deleted AND {} AND {}",
        vis("v", 2, 3),
        node_is_latest(2, 3)
    )
});

static SQL_ALL_EDGES: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT edge_id, deleted, ty, from_id, to_id, props FROM edge_versions v WHERE v.tenant = $1 AND NOT v.deleted AND {} AND {}",
        vis("v", 2, 3),
        edge_is_latest(2, 3)
    )
});

static SQL_LOG: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT id, parents, meta, changed_nodes, changed_edges FROM commits c WHERE c.tenant = $1 AND {} ORDER BY c.seq DESC LIMIT $4",
        vis("c", 2, 3)
    )
});

static SQL_COMMIT_AT: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT id FROM commits c WHERE c.tenant = $1 AND {} AND c.at <= $4 ORDER BY c.seq DESC LIMIT 1",
        vis("c", 2, 3)
    )
});

static SQL_HISTORY: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT c.id, v.deleted, v.ty, v.props, v.labels, v.scopes FROM node_versions v JOIN commits c ON c.tenant = v.tenant AND c.seq = v.seq WHERE v.tenant = $1 AND v.node_id = $2 AND {} ORDER BY v.seq DESC LIMIT $5",
        vis("v", 3, 4)
    )
});

static SQL_INSERT_NODES: &str = "INSERT INTO node_versions (tenant, node_id, seq, line, deleted, ty, props, labels, scopes, tokens) \
    SELECT $1, t.id, $2, $3, t.del, t.ty, t.props::jsonb, t.labels::jsonb, t.scopes::jsonb, \
    CASE WHEN t.tok IS NULL THEN NULL ELSE string_to_array(t.tok, ' ') END \
    FROM unnest($4::uuid[], $5::bool[], $6::text[], $7::text[], $8::text[], $9::text[], $10::text[]) AS t(id, del, ty, props, labels, scopes, tok)";

static SQL_INSERT_EDGES: &str = "INSERT INTO edge_versions (tenant, edge_id, seq, line, deleted, ty, from_id, to_id, props) \
    SELECT $1, t.id, $2, $3, t.del, t.ty, t.f, t.t, t.props::jsonb \
    FROM unnest($4::uuid[], $5::bool[], $6::text[], $7::uuid[], $8::uuid[], $9::text[]) AS t(id, del, ty, f, t, props)";

// ---------------------------------------------------------------------------------------------
// Row decoding
// ---------------------------------------------------------------------------------------------

fn node_from_row(row: &PgRow) -> Result<Node, StoreError> {
    let id: Uuid = row.try_get("node_id").map_err(be)?;
    let ty: Option<String> = row.try_get("ty").map_err(be)?;
    let props: Option<serde_json::Value> = row.try_get("props").map_err(be)?;
    let labels: Option<serde_json::Value> = row.try_get("labels").map_err(be)?;
    let scopes: Option<serde_json::Value> = row.try_get("scopes").map_err(be)?;
    let props: Props = serde_json::from_value(props.unwrap_or_default()).map_err(be)?;
    let labels: LabelSet = serde_json::from_value(labels.unwrap_or_default()).map_err(be)?;
    let scopes: BTreeSet<ScopeId> =
        serde_json::from_value(scopes.unwrap_or_default()).map_err(be)?;
    Ok(Node {
        id: NodeId::from_uuid(id),
        ty: TypeName::new(ty.unwrap_or_default()),
        props,
        labels,
        scopes,
    })
}

fn edge_from_row(row: &PgRow) -> Result<Edge, StoreError> {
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

fn commit_from_row(row: &PgRow) -> Result<Commit, StoreError> {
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

fn json_text<T: serde::Serialize>(v: &T) -> Result<String, StoreError> {
    serde_json::to_string(v).map_err(be)
}

// ---------------------------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------------------------

/// Postgres-backed store. Clones share the pool and the lineage cache.
#[derive(Clone)]
pub struct PgStore {
    pool: PgPool,
    /// Commit lineages never change, so they are cached by (tenant, commit id).
    cache: Arc<Mutex<HashMap<(Uuid, String), Head>>>,
    /// Group commit for commits without an expected head (0 = off); see `commit_grouped`.
    group_max: usize,
    groups: Arc<Mutex<GroupMap>>,
}

type GroupMap = HashMap<(Uuid, String), Arc<Group>>;

type Reply = tokio::sync::oneshot::Sender<Result<Commit, StoreError>>;

struct GroupReq {
    ctx: TenantCtx,
    changes: ChangeSet,
    meta: CommitMeta,
    reply: Reply,
}

/// Commits waiting for one branch, and whether a worker is draining them.
#[derive(Default)]
struct Group {
    queue: Mutex<Vec<GroupReq>>,
    running: std::sync::atomic::AtomicBool,
}

/// A connection pool whose connections use `schema` first on the search path (if given).
pub async fn connect(url: &str, schema: Option<&str>, max: u32) -> Result<PgPool, StoreError> {
    connect_with(url, schema, max, &[]).await
}

/// As [`connect`], with extra session settings, e.g. `("synchronous_commit", "off")`.
pub async fn connect_with(
    url: &str,
    schema: Option<&str>,
    max: u32,
    extra: &[(&str, &str)],
) -> Result<PgPool, StoreError> {
    let mut opts = PgConnectOptions::from_str(url).map_err(be)?;
    let mut settings: Vec<(&str, &str)> = extra.to_vec();
    if let Some(s) = schema {
        settings.push(("search_path", s));
    }
    if !settings.is_empty() {
        opts = opts.options(settings);
    }
    PgPoolOptions::new()
        .max_connections(max)
        .connect_with(opts)
        .await
        .map_err(be)
}

impl PgStore {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            cache: Arc::default(),
            group_max: 0,
            groups: Arc::default(),
        }
    }

    /// Commits made without an expected head are sequenced together: up to `max` of them that
    /// queued while a transaction was running are written in the next one (one branch lock, one
    /// WAL flush), each still its own commit with its own id. Commits with an expected head are
    /// not grouped: the contract gives one winner per head, so they cannot share a head.
    pub fn with_group_commit(mut self, max: usize) -> Self {
        self.group_max = max;
        self
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Creates the tables (idempotent).
    pub async fn migrate(&self) -> Result<(), StoreError> {
        sqlx::raw_sql(SCHEMA)
            .execute(&self.pool)
            .await
            .map_err(be)?;
        Ok(())
    }

    fn cache_get(&self, tenant: Uuid, id: &str) -> Option<Head> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(tenant, id.to_owned()))
            .cloned()
    }

    fn cache_put(&self, tenant: Uuid, head: &Head) {
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if c.len() > 100_000 {
            c.clear();
        }
        c.insert((tenant, head.id.clone()), head.clone());
    }

    async fn graph_exists_raw(&self, tenant: Uuid) -> Result<bool, StoreError> {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM graphs WHERE tenant = $1")
            .bind(tenant)
            .fetch_one(&self.pool)
            .await
            .map_err(be)?;
        Ok(n > 0)
    }

    /// `GraphNotFound` if the tenant has no graph, else `otherwise`.
    async fn not_found(&self, tenant: Uuid, otherwise: StoreError) -> StoreError {
        match self.graph_exists_raw(tenant).await {
            Ok(true) => otherwise,
            Ok(false) => StoreError::GraphNotFound,
            Err(e) => e,
        }
    }

    async fn require_graph(&self, ctx: &TenantCtx) -> Result<(), StoreError> {
        if self.graph_exists_raw(ctx.tenant().as_uuid()).await? {
            Ok(())
        } else {
            Err(StoreError::GraphNotFound)
        }
    }

    /// The commit a ref names, with its lineage.
    pub async fn lineage(&self, ctx: &TenantCtx, at: &Ref) -> Result<Head, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        match at {
            Ref::Branch(b) => {
                let row = sqlx::query(
                    "SELECT head_id AS id, head_seq AS seq, head_line AS line, head_depth AS depth, lin_lines, lin_max FROM branches WHERE tenant = $1 AND name = $2",
                )
                .bind(tenant)
                .bind(b.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(be)?;
                match row {
                    Some(r) => Head::from_row(&r),
                    None => Err(self
                        .not_found(tenant, StoreError::BranchNotFound(b.to_string()))
                        .await),
                }
            }
            Ref::Commit(c) => {
                if let Some(h) = self.cache_get(tenant, c.as_str()) {
                    return Ok(h);
                }
                let row = sqlx::query(
                    "SELECT id, seq, line, depth, lin_lines, lin_max FROM commits WHERE tenant = $1 AND id = $2",
                )
                .bind(tenant)
                .bind(c.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(be)?;
                match row {
                    Some(r) => {
                        let h = Head::from_row(&r)?;
                        self.cache_put(tenant, &h);
                        Ok(h)
                    }
                    None => Err(self
                        .not_found(tenant, StoreError::CommitNotFound(c.to_string()))
                        .await),
                }
            }
        }
    }

    /// One page of `nodes_by_type`, in id order, after `after` (exclusive). Not in the trait:
    /// the trait returns every node of the type; a real implementation would add this.
    pub async fn nodes_by_type_page(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        after: Option<NodeId>,
        limit: i64,
    ) -> Result<Vec<Node>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let rows = sqlx::query(AssertSqlSafe(SQL_BY_TYPE.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(ty.as_str())
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(after.map(|n| n.as_uuid()).unwrap_or(Uuid::nil()))
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        rows.iter().map(node_from_row).collect()
    }

    /// The stored versions of one node visible at `at`, newest first, with the commit that wrote
    /// each (`None` node = a deletion). Not in the trait.
    pub async fn node_history(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
        limit: i64,
    ) -> Result<Vec<(CommitId, Option<Node>)>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let rows = sqlx::query(AssertSqlSafe(SQL_HISTORY.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(id.as_uuid())
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let cid: String = r.try_get("id").map_err(be)?;
            let deleted: bool = r.try_get("deleted").map_err(be)?;
            let node = if deleted {
                None
            } else {
                let mut n = node_from_row_as(r, id)?;
                n.id = id;
                Some(n)
            };
            out.push((CommitId::new(cid), node));
        }
        Ok(out)
    }

    async fn load_snapshot(&self, ctx: &TenantCtx, h: &Head) -> Result<Snapshot, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        let mut snap = Snapshot::default();
        let rows = sqlx::query(AssertSqlSafe(SQL_ALL_NODES.as_str()))
            .bind(tenant)
            .bind(&h.lines)
            .bind(&h.maxs)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        for r in &rows {
            let n = node_from_row(r)?;
            snap.nodes.insert(n.id, n);
        }
        let rows = sqlx::query(AssertSqlSafe(SQL_ALL_EDGES.as_str()))
            .bind(tenant)
            .bind(&h.lines)
            .bind(&h.maxs)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        for r in &rows {
            let e = edge_from_row(r)?;
            snap.edges.insert(e.id, e);
        }
        Ok(snap)
    }

    /// All commits of the tenant (merge and purge need the graph of commits).
    async fn all_commits(&self, tenant: Uuid) -> Result<HashMap<String, CommitInfo>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, seq, line, depth, lin_lines, lin_max, parents FROM commits WHERE tenant = $1",
        )
        .bind(tenant)
        .fetch_all(&self.pool)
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

    /// Writes one commit on `branch` inside `tx`, whose branch row the caller has locked.
    /// `head` is the branch's current head, `seq` a fresh sequence value.
    #[allow(clippy::too_many_arguments)]
    async fn write_commit(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        ctx: &TenantCtx,
        branch: &BranchName,
        head: &Head,
        seq: i64,
        parents: Vec<CommitId>,
        depth: i32,
        changes: &[Change],
        meta: CommitMeta,
    ) -> Result<(Commit, Head), StoreError> {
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
        .execute(&mut **tx)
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
                .execute(&mut **tx)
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
        sqlx::query(
            "INSERT INTO commits (tenant, seq, id, parents, meta, at, line, depth, lin_lines, lin_max, changed_nodes, changed_edges) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        )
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
        .execute(&mut **tx)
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
                        tok.push(Some(
                            node_tokens(&n.props)
                                .into_iter()
                                .collect::<Vec<_>>()
                                .join(" "),
                        ));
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
            sqlx::query(SQL_INSERT_NODES)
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
                .execute(&mut **tx)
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
            sqlx::query(SQL_INSERT_EDGES)
                .bind(tenant)
                .bind(seq)
                .bind(line)
                .bind(ids)
                .bind(del)
                .bind(ty)
                .bind(from)
                .bind(to)
                .bind(props)
                .execute(&mut **tx)
                .await
                .map_err(be)?;
        }
        sqlx::query("UPDATE branches SET head_id = $3, head_seq = $4, head_line = $5, head_depth = $6, lin_lines = $7, lin_max = $8 WHERE tenant = $1 AND name = $2")
            .bind(tenant)
            .bind(branch.as_str())
            .bind(id.as_str())
            .bind(seq)
            .bind(line)
            .bind(depth)
            .bind(&lines)
            .bind(&maxs)
            .execute(&mut **tx)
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
        self.cache_put(tenant, &new_head);
        Ok((
            Commit {
                id,
                parents,
                meta,
                changed_nodes: fnodes.keys().copied().collect(),
                changed_edges: fedges.keys().copied().collect(),
            },
            new_head,
        ))
    }

    /// Takes the branch row `FOR UPDATE` and returns the head and a fresh sequence value.
    async fn lock_branch(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        tenant: Uuid,
        branch: &BranchName,
    ) -> Result<(Head, i64), StoreError> {
        let row = sqlx::query(
            "SELECT head_id AS id, head_seq AS seq, head_line AS line, head_depth AS depth, lin_lines, lin_max, nextval('ko_seq') AS newseq FROM branches WHERE tenant = $1 AND name = $2 FOR UPDATE",
        )
        .bind(tenant)
        .bind(branch.as_str())
        .fetch_optional(&mut **tx)
        .await
        .map_err(be)?;
        match row {
            Some(r) => Ok((Head::from_row(&r)?, r.try_get("newseq").map_err(be)?)),
            None => Err(self
                .not_found(tenant, StoreError::BranchNotFound(branch.to_string()))
                .await),
        }
    }
}

/// `node_from_row` for a history row, whose id column is not selected.
fn node_from_row_as(row: &PgRow, id: NodeId) -> Result<Node, StoreError> {
    let ty: Option<String> = row.try_get("ty").map_err(be)?;
    let props: Option<serde_json::Value> = row.try_get("props").map_err(be)?;
    let labels: Option<serde_json::Value> = row.try_get("labels").map_err(be)?;
    let scopes: Option<serde_json::Value> = row.try_get("scopes").map_err(be)?;
    Ok(Node {
        id,
        ty: TypeName::new(ty.unwrap_or_default()),
        props: serde_json::from_value(props.unwrap_or_default()).map_err(be)?,
        labels: serde_json::from_value(labels.unwrap_or_default()).map_err(be)?,
        scopes: serde_json::from_value(scopes.unwrap_or_default()).map_err(be)?,
    })
}

struct CommitInfo {
    head: Head,
    parents: Vec<String>,
}

fn ancestors(commits: &HashMap<String, CommitInfo>, id: &str) -> HashSet<String> {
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

fn descendants(commits: &HashMap<String, CommitInfo>, id: &str) -> HashSet<String> {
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

/// Every edge must have both endpoints in the state after the commit. The state before it held
/// that invariant, so only edges the commit writes and edges at nodes it deletes can be wrong.
async fn check_integrity(
    tx: &mut Transaction<'_, Postgres>,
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
        let sql = format!(
            "SELECT v.node_id FROM node_versions v WHERE v.tenant = $1 AND v.node_id = ANY($4::uuid[]) AND NOT v.deleted AND {} AND {}",
            vis("v", 2, 3),
            node_is_latest(2, 3)
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(tenant)
            .bind(&head.lines)
            .bind(&head.maxs)
            .bind(need.iter().copied().collect::<Vec<_>>())
            .fetch_all(&mut **tx)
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
        let sql = format!(
            "SELECT v.edge_id, v.from_id, v.to_id FROM edge_versions v WHERE v.tenant = $1 AND (v.from_id = ANY($4::uuid[]) OR v.to_id = ANY($4::uuid[])) AND NOT v.deleted AND {} AND {}",
            vis("v", 2, 3),
            edge_is_latest(2, 3)
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(tenant)
            .bind(&head.lines)
            .bind(&head.maxs)
            .bind(&deleted)
            .fetch_all(&mut **tx)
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

/// The node as a purge leaves it, or `None` if the purge changes nothing in it.
fn redact(node: &Node, purge: &Purge) -> Option<Node> {
    let mut new = node.clone();
    if let Some(replacement) = purge.nodes.get(&node.id) {
        match replacement {
            Replacement::Props(set) => {
                for (k, v) in set {
                    if let Some(slot) = new.props.get_mut(k) {
                        *slot = v.clone();
                    }
                }
            }
            Replacement::Remove => new.props.clear(),
        }
    } else if let Some(v) = purge
        .versions
        .iter()
        .find(|v| v.node == node.id && v.old == node.props)
    {
        new.props = v.new.clone();
    }
    (new != *node).then_some(new)
}

#[async_trait::async_trait]
impl Store for PgStore {
    async fn create_graph(&self, ctx: &TenantCtx, meta: CommitMeta) -> Result<Commit, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        let mut tx = self.pool.begin().await.map_err(be)?;
        let inserted =
            sqlx::query("INSERT INTO graphs (tenant) VALUES ($1) ON CONFLICT DO NOTHING")
                .bind(tenant)
                .execute(&mut *tx)
                .await
                .map_err(be)?
                .rows_affected();
        if inserted == 0 {
            return Err(StoreError::GraphExists);
        }
        let seq: i64 = sqlx::query_scalar("SELECT nextval('ko_seq')")
            .fetch_one(&mut *tx)
            .await
            .map_err(be)?;
        let id = commit_id(ctx.tenant(), &[], &meta, &[])?;
        sqlx::query("INSERT INTO lines (tenant, line, tip_seq) VALUES ($1, $2, $2)")
            .bind(tenant)
            .bind(seq)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        sqlx::query(
            "INSERT INTO commits (tenant, seq, id, parents, meta, at, line, depth, lin_lines, lin_max, changed_nodes, changed_edges) \
             VALUES ($1, $2, $3, '{}', $4, $5, $2, 0, ARRAY[$2], ARRAY[$2], '{}', '{}')",
        )
        .bind(tenant)
        .bind(seq)
        .bind(id.as_str())
        .bind(serde_json::to_value(&meta).map_err(be)?)
        .bind(meta.at)
        .execute(&mut *tx)
        .await
        .map_err(be)?;
        sqlx::query("INSERT INTO branches (tenant, name, head_id, head_seq, head_line, head_depth, lin_lines, lin_max) VALUES ($1, 'main', $2, $3, $3, 0, ARRAY[$3], ARRAY[$3])")
            .bind(tenant)
            .bind(id.as_str())
            .bind(seq)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        tx.commit().await.map_err(be)?;
        Ok(Commit {
            id,
            parents: vec![],
            meta,
            changed_nodes: vec![],
            changed_edges: vec![],
        })
    }

    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError> {
        self.graph_exists_raw(ctx.tenant().as_uuid()).await
    }

    async fn branches(&self, ctx: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        self.require_graph(ctx).await?;
        let rows = sqlx::query(
            "SELECT name, head_id FROM branches WHERE tenant = $1 ORDER BY name COLLATE \"C\"",
        )
        .bind(ctx.tenant().as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(be)?;
        let mut out = Vec::new();
        for r in &rows {
            let name: String = r.try_get("name").map_err(be)?;
            let head: String = r.try_get("head_id").map_err(be)?;
            out.push(BranchInfo {
                name: BranchName::new(&name)?,
                head: CommitId::new(head),
            });
        }
        Ok(out)
    }

    async fn create_branch(
        &self,
        ctx: &TenantCtx,
        name: &BranchName,
        from: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        self.require_graph(ctx).await?;
        let tenant = ctx.tenant().as_uuid();
        let exists: i64 =
            sqlx::query_scalar("SELECT count(*) FROM branches WHERE tenant = $1 AND name = $2")
                .bind(tenant)
                .bind(name.as_str())
                .fetch_one(&self.pool)
                .await
                .map_err(be)?;
        if exists > 0 {
            return Err(StoreError::BranchExists(name.to_string()));
        }
        let head = self.lineage(ctx, from).await?;
        let n = sqlx::query(
            "INSERT INTO branches (tenant, name, head_id, head_seq, head_line, head_depth, lin_lines, lin_max) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT DO NOTHING",
        )
        .bind(tenant)
        .bind(name.as_str())
        .bind(&head.id)
        .bind(head.seq)
        .bind(head.line)
        .bind(head.depth)
        .bind(&head.lines)
        .bind(&head.maxs)
        .execute(&self.pool)
        .await
        .map_err(be)?
        .rows_affected();
        if n == 0 {
            return Err(StoreError::BranchExists(name.to_string()));
        }
        Ok(BranchInfo {
            name: name.clone(),
            head: CommitId::new(head.id),
        })
    }

    async fn delete_branch(&self, ctx: &TenantCtx, name: &BranchName) -> Result<(), StoreError> {
        self.require_graph(ctx).await?;
        if name.is_main() {
            return Err(StoreError::ProtectedBranch(name.to_string()));
        }
        let n = sqlx::query("DELETE FROM branches WHERE tenant = $1 AND name = $2")
            .bind(ctx.tenant().as_uuid())
            .bind(name.as_str())
            .execute(&self.pool)
            .await
            .map_err(be)?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::BranchNotFound(name.to_string()));
        }
        Ok(())
    }

    async fn resolve(&self, ctx: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        match at {
            Ref::Branch(b) => {
                let id: Option<String> = sqlx::query_scalar(
                    "SELECT head_id FROM branches WHERE tenant = $1 AND name = $2",
                )
                .bind(tenant)
                .bind(b.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(be)?;
                match id {
                    Some(id) => Ok(CommitId::new(id)),
                    None => Err(self
                        .not_found(tenant, StoreError::BranchNotFound(b.to_string()))
                        .await),
                }
            }
            Ref::Commit(_) => Ok(CommitId::new(self.lineage(ctx, at).await?.id)),
        }
    }

    async fn commit(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        expected_head: Option<&CommitId>,
        changes: ChangeSet,
        meta: CommitMeta,
    ) -> Result<Commit, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        if expected_head.is_none() && self.group_max > 0 {
            return self.commit_grouped(ctx, branch, changes, meta).await;
        }
        // A caller with a stale expected head learns it without queueing for the row lock.
        if let Some(expected) = expected_head
            && !changes.is_empty()
        {
            let head: Option<String> =
                sqlx::query_scalar("SELECT head_id FROM branches WHERE tenant = $1 AND name = $2")
                    .bind(tenant)
                    .bind(branch.as_str())
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(be)?;
            if let Some(actual) = head
                && actual != expected.as_str()
            {
                return Err(StoreError::HeadMoved {
                    expected: expected.to_string(),
                    actual,
                });
            }
        }
        let mut tx = self.pool.begin().await.map_err(be)?;
        let (head, seq) = self.lock_branch(&mut tx, tenant, branch).await?;
        if changes.is_empty() {
            return Err(StoreError::EmptyCommit);
        }
        if let Some(expected) = expected_head
            && expected.as_str() != head.id
        {
            return Err(StoreError::HeadMoved {
                expected: expected.to_string(),
                actual: head.id,
            });
        }
        let commit = self
            .write_commit(
                &mut tx,
                ctx,
                branch,
                &head,
                seq,
                vec![CommitId::new(head.id.clone())],
                head.depth + 1,
                &changes.changes,
                meta,
            )
            .await?
            .0;
        tx.commit().await.map_err(be)?;
        Ok(commit)
    }

    async fn merge(
        &self,
        ctx: &TenantCtx,
        source: &BranchName,
        target: &BranchName,
        resolutions: &[MergeResolution],
        meta: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        let s_head = self.lineage(ctx, &Ref::Branch(source.clone())).await?;
        let mut tx = self.pool.begin().await.map_err(be)?;
        let (t_head, seq) = self.lock_branch(&mut tx, tenant, target).await?;
        let commits = self.all_commits(tenant).await?;
        let t_anc = ancestors(&commits, &t_head.id);
        if t_anc.contains(&s_head.id) {
            return Ok(MergeOutcome::UpToDate);
        }
        let s_anc = ancestors(&commits, &s_head.id);
        if s_anc.contains(&t_head.id) {
            sqlx::query(
                "UPDATE branches SET head_id = $3, head_seq = $4, head_line = $5, head_depth = $6, lin_lines = $7, lin_max = $8 WHERE tenant = $1 AND name = $2",
            )
            .bind(tenant)
            .bind(target.as_str())
            .bind(&s_head.id)
            .bind(s_head.seq)
            .bind(s_head.line)
            .bind(s_head.depth)
            .bind(&s_head.lines)
            .bind(&s_head.maxs)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
            tx.commit().await.map_err(be)?;
            return Ok(MergeOutcome::FastForward(CommitId::new(s_head.id)));
        }
        let mut base: Option<(i32, String)> = None;
        for c in t_anc.intersection(&s_anc) {
            let depth = commits.get(c).map(|r| r.head.depth).unwrap_or(0);
            let better = match &base {
                None => true,
                Some((d, id)) => depth > *d || (depth == *d && c < id),
            };
            if better {
                base = Some((depth, c.clone()));
            }
        }
        let (_, base_id) = base.ok_or_else(|| be("no common ancestor"))?;
        let base_head = commits
            .get(&base_id)
            .map(|r| r.head.clone())
            .ok_or_else(|| be("base commit missing"))?;
        let map: HashMap<Item, Choice> = resolutions
            .iter()
            .map(|r| (r.item, r.choice.clone()))
            .collect();
        // Merge is linear in the graph: `three_way` is defined over whole snapshots.
        let base_s = self.load_snapshot(ctx, &base_head).await?;
        let ours = self.load_snapshot(ctx, &t_head).await?;
        let theirs = self.load_snapshot(ctx, &s_head).await?;
        let merged = match three_way(&base_s, &ours, &theirs, &map)? {
            Merge::Conflicts(c) => return Ok(MergeOutcome::Conflicts(c)),
            Merge::Clean(s) => s,
        };
        merged.check_integrity()?;
        let changes = changes_from_diff(&ours.diff(&merged));
        let depth = t_head.depth.max(s_head.depth) + 1;
        let parents = vec![
            CommitId::new(t_head.id.clone()),
            CommitId::new(s_head.id.clone()),
        ];
        let commit = self
            .write_commit(
                &mut tx, ctx, target, &t_head, seq, parents, depth, &changes, meta,
            )
            .await?
            .0;
        tx.commit().await.map_err(be)?;
        Ok(MergeOutcome::Merged(commit))
    }

    async fn get_commit(&self, ctx: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        let row = sqlx::query(
            "SELECT id, parents, meta, changed_nodes, changed_edges FROM commits WHERE tenant = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(be)?;
        match row {
            Some(r) => commit_from_row(&r),
            None => Err(self
                .not_found(tenant, StoreError::CommitNotFound(id.to_string()))
                .await),
        }
    }

    async fn log(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        limit: usize,
    ) -> Result<Vec<Commit>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let rows = sqlx::query(AssertSqlSafe(SQL_LOG.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(i64::try_from(limit).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        rows.iter().map(commit_from_row).collect()
    }

    async fn commit_at(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        let h = self.lineage(ctx, &Ref::Branch(branch.clone())).await?;
        let id: Option<String> = sqlx::query_scalar(AssertSqlSafe(SQL_COMMIT_AT.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(at)
            .fetch_optional(&self.pool)
            .await
            .map_err(be)?;
        Ok(id.map(CommitId::new))
    }

    async fn diff(&self, ctx: &TenantCtx, from: &Ref, to: &Ref) -> Result<Diff, StoreError> {
        let a = self.lineage(ctx, from).await?;
        let b = self.lineage(ctx, to).await?;
        let sa = self.load_snapshot(ctx, &a).await?;
        let sb = self.load_snapshot(ctx, &b).await?;
        Ok(Diff {
            entries: sa.diff(&sb),
        })
    }

    async fn get_node(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let row = sqlx::query(AssertSqlSafe(SQL_GET_NODE.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(id.as_uuid())
            .bind(&h.lines)
            .bind(&h.maxs)
            .fetch_optional(&self.pool)
            .await
            .map_err(be)?;
        match row {
            Some(r) if !r.try_get::<bool, _>("deleted").map_err(be)? => {
                Ok(Some(node_from_row(&r)?))
            }
            _ => Ok(None),
        }
    }

    async fn get_edge(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let row = sqlx::query(AssertSqlSafe(SQL_GET_EDGE.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(id.as_uuid())
            .bind(&h.lines)
            .bind(&h.maxs)
            .fetch_optional(&self.pool)
            .await
            .map_err(be)?;
        match row {
            Some(r) if !r.try_get::<bool, _>("deleted").map_err(be)? => {
                Ok(Some(edge_from_row(&r)?))
            }
            _ => Ok(None),
        }
    }

    async fn nodes_by_type(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        self.nodes_by_type_page(ctx, at, ty, None, i64::MAX).await
    }

    async fn edges_from(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.edges_at(ctx, at, node, ty, &SQL_EDGES_FROM).await
    }

    async fn edges_to(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.edges_at(ctx, at, node, ty, &SQL_EDGES_TO).await
    }

    async fn search_text(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let q: Vec<String> = tokens(query).into_iter().collect();
        if q.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let tys: Option<Vec<String>> = types.map(|t| t.iter().map(|x| x.to_string()).collect());
        let rows = sqlx::query(AssertSqlSafe(SQL_SEARCH.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(&q)
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(tys)
            .bind(i64::try_from(limit).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        let mut hits = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: Uuid = r.try_get("node_id").map_err(be)?;
            let ov: i64 = r.try_get("ov").map_err(be)?;
            hits.push(SearchHit {
                node: NodeId::from_uuid(id),
                score: ov as f32 / q.len() as f32,
            });
        }
        Ok(hits)
    }

    async fn purge_history(&self, ctx: &TenantCtx, purge: &Purge) -> Result<Purged, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        self.require_graph(ctx).await?;
        let commits = self.all_commits(tenant).await?;
        if !commits.contains_key(purge.before.as_str()) {
            return Err(StoreError::CommitNotFound(purge.before.to_string()));
        }
        let keep = descendants(&commits, purge.before.as_str());
        let older: HashMap<i64, &str> = commits
            .iter()
            .filter(|(id, _)| !keep.contains(*id))
            .map(|(id, r)| (r.head.seq, id.as_str()))
            .collect();
        let ids: BTreeSet<Uuid> = purge
            .nodes
            .keys()
            .copied()
            .chain(purge.versions.iter().map(|v| v.node))
            .map(|n| n.as_uuid())
            .collect();
        if ids.is_empty() {
            return Ok(Purged::default());
        }
        let rows = sqlx::query(
            "SELECT node_id, seq, ty, props, labels, scopes FROM node_versions \
             WHERE tenant = $1 AND node_id = ANY($2::uuid[]) AND NOT deleted",
        )
        .bind(tenant)
        .bind(ids.iter().copied().collect::<Vec<_>>())
        .fetch_all(&self.pool)
        .await
        .map_err(be)?;
        let mut up_ids = Vec::new();
        let mut up_seqs = Vec::new();
        let mut up_props = Vec::new();
        let mut up_tok = Vec::new();
        let mut redacted: BTreeSet<CommitId> = BTreeSet::new();
        let mut redacted_seqs: Vec<i64> = Vec::new();
        for r in &rows {
            let seq: i64 = r.try_get("seq").map_err(be)?;
            let Some(commit) = older.get(&seq) else {
                continue;
            };
            let node = node_from_row(r)?;
            let Some(new) = redact(&node, purge) else {
                continue;
            };
            up_ids.push(node.id.as_uuid());
            up_seqs.push(seq);
            up_props.push(json_text(&new.props)?);
            up_tok.push(
                node_tokens(&new.props)
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            redacted.insert(CommitId::new(*commit));
            redacted_seqs.push(seq);
        }
        if up_ids.is_empty() {
            return Ok(Purged::default());
        }
        let mut tx = self.pool.begin().await.map_err(be)?;
        sqlx::query(
            "UPDATE node_versions v SET props = t.props::jsonb, tokens = string_to_array(t.tok, ' ') \
             FROM unnest($2::uuid[], $3::bigint[], $4::text[], $5::text[]) AS t(id, seq, props, tok) \
             WHERE v.tenant = $1 AND v.node_id = t.id AND v.seq = t.seq",
        )
        .bind(tenant)
        .bind(&up_ids)
        .bind(&up_seqs)
        .bind(&up_props)
        .bind(&up_tok)
        .execute(&mut *tx)
        .await
        .map_err(be)?;
        sqlx::query(
            "UPDATE commits SET redacted = true WHERE tenant = $1 AND seq = ANY($2::bigint[])",
        )
        .bind(tenant)
        .bind(&redacted_seqs)
        .execute(&mut *tx)
        .await
        .map_err(be)?;
        tx.commit().await.map_err(be)?;
        Ok(Purged {
            versions: up_ids.len(),
            commits: redacted.into_iter().collect(),
        })
    }

    async fn redacted_commits(&self, ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.require_graph(ctx).await?;
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM commits WHERE tenant = $1 AND redacted ORDER BY id COLLATE \"C\"",
        )
        .bind(ctx.tenant().as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(be)?;
        Ok(ids.into_iter().map(CommitId::new).collect())
    }
}

impl PgStore {
    async fn edges_at(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
        sql: &'static LazyLock<String>,
    ) -> Result<Vec<Edge>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let rows = sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(node.as_uuid())
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(ty)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        rows.iter().map(edge_from_row).collect()
    }
}

impl PgStore {
    async fn commit_grouped(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        changes: ChangeSet,
        meta: CommitMeta,
    ) -> Result<Commit, StoreError> {
        let key = (ctx.tenant().as_uuid(), branch.to_string());
        let group = {
            let mut g = self.groups.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(g.entry(key).or_default())
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        group
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(GroupReq {
                ctx: ctx.clone(),
                changes,
                meta,
                reply: tx,
            });
        if !group
            .running
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            let (store, branch, group) = (self.clone(), branch.clone(), Arc::clone(&group));
            tokio::spawn(async move { store.drain_group(branch, group).await });
        }
        rx.await.map_err(|_| be("group commit worker stopped"))?
    }

    /// Writes queued commits, a batch per transaction, until the queue is empty.
    async fn drain_group(&self, branch: BranchName, group: Arc<Group>) {
        use std::sync::atomic::Ordering::SeqCst;
        loop {
            let batch: Vec<GroupReq> = {
                let mut q = group.queue.lock().unwrap_or_else(|e| e.into_inner());
                let n = q.len().min(self.group_max.max(1));
                q.drain(..n).collect()
            };
            if batch.is_empty() {
                group.running.store(false, SeqCst);
                let empty = group
                    .queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty();
                if empty || group.running.swap(true, SeqCst) {
                    return;
                }
                continue;
            }
            self.write_batch(&branch, batch).await;
        }
    }

    async fn write_batch(&self, branch: &BranchName, batch: Vec<GroupReq>) {
        let mut results: Vec<Result<Commit, StoreError>> = Vec::with_capacity(batch.len());
        let outcome = self.write_batch_tx(branch, &batch, &mut results).await;
        match outcome {
            Ok(()) => {
                for (req, res) in batch.into_iter().zip(results) {
                    let _ = req.reply.send(res);
                }
            }
            Err(e) => {
                // The transaction failed as a whole: nothing was written.
                let msg = e.to_string();
                for req in batch {
                    let _ = req.reply.send(Err(StoreError::Backend(msg.clone())));
                }
            }
        }
    }

    async fn write_batch_tx(
        &self,
        branch: &BranchName,
        batch: &[GroupReq],
        results: &mut Vec<Result<Commit, StoreError>>,
    ) -> Result<(), StoreError> {
        let Some(first) = batch.first() else {
            return Ok(());
        };
        let tenant = first.ctx.tenant().as_uuid();
        let mut tx = self.pool.begin().await.map_err(be)?;
        let (mut head, seq0) = match self.lock_branch(&mut tx, tenant, branch).await {
            Ok(x) => x,
            Err(e) => {
                // e.g. no such branch: every request gets the same answer.
                let text = e.to_string();
                let _ = text;
                for _ in batch {
                    results.push(Err(match &e {
                        StoreError::BranchNotFound(b) => StoreError::BranchNotFound(b.clone()),
                        StoreError::GraphNotFound => StoreError::GraphNotFound,
                        other => StoreError::Backend(other.to_string()),
                    }));
                }
                return Ok(());
            }
        };
        // One sequence value per request, increasing.
        let mut seqs: Vec<i64> = vec![seq0];
        if batch.len() > 1 {
            let more: Vec<i64> =
                sqlx::query_scalar("SELECT nextval('ko_seq') FROM generate_series(1, $1::int)")
                    .bind(i32::try_from(batch.len() - 1).unwrap_or(i32::MAX))
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(be)?;
            seqs.extend(more);
        }
        for (req, seq) in batch.iter().zip(seqs) {
            if req.changes.is_empty() {
                results.push(Err(StoreError::EmptyCommit));
                continue;
            }
            match self
                .write_commit(
                    &mut tx,
                    &req.ctx,
                    branch,
                    &head,
                    seq,
                    vec![CommitId::new(head.id.clone())],
                    head.depth + 1,
                    &req.changes.changes,
                    req.meta.clone(),
                )
                .await
            {
                Ok((commit, new_head)) => {
                    head = new_head;
                    results.push(Ok(commit));
                }
                // A refused request (dangling edge) wrote nothing: its checks run before its
                // first insert.
                Err(e @ StoreError::DanglingEdge { .. }) => results.push(Err(e)),
                Err(e) => return Err(e),
            }
        }
        tx.commit().await.map_err(be)?;
        Ok(())
    }
}
