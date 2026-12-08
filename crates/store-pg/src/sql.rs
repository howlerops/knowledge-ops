//! The SQL text. Every statement filters on `tenant`; the tenant is always parameter `$1`.
//!
//! Visibility: parameters `$l` (bigint[]) and `$m` (bigint[]) are the lineage of the commit read
//! (lines and their max seq). See `schema.sql`.

use std::sync::LazyLock;

use uuid::Uuid;

/// SQL: row `a` is visible at the lineage in parameters `l` and `m`.
pub(crate) fn vis(a: &str, l: u8, m: u8) -> String {
    format!(
        "{a}.line = ANY(${l}::bigint[]) AND {a}.seq <= (${m}::bigint[])[array_position(${l}::bigint[], {a}.line)]"
    )
}

/// SQL: `v` is the newest visible version of its node (of any type, so a deletion or a type
/// change hides older rows): a correlated probe on the primary key.
pub(crate) fn node_is_latest(l: u8, m: u8) -> String {
    format!(
        "v.seq = (SELECT w.seq FROM node_versions w WHERE w.tenant = v.tenant AND w.node_id = v.node_id AND {} ORDER BY w.seq DESC LIMIT 1)",
        vis("w", l, m)
    )
}

pub(crate) fn edge_is_latest(l: u8, m: u8) -> String {
    format!(
        "v.seq = (SELECT w.seq FROM edge_versions w WHERE w.tenant = v.tenant AND w.edge_id = v.edge_id AND {} ORDER BY w.seq DESC LIMIT 1)",
        vis("w", l, m)
    )
}

const NODE_COLS: &str = "v.node_id, v.deleted, v.ty, t.props, v.labels, v.scopes";
const TEXT_JOIN: &str =
    "LEFT JOIN node_text t ON t.tenant = v.tenant AND t.node_id = v.node_id AND t.seq = v.seq";

pub(crate) static GET_NODE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT {NODE_COLS} FROM node_versions v {TEXT_JOIN} WHERE v.tenant = $1 AND v.node_id = $2 AND {} ORDER BY v.seq DESC LIMIT 1",
        vis("v", 3, 4)
    )
});

/// The newest visible version of each node in `$2` (a uuid array): one probe on the primary key
/// per id, as in `GET_NODE`, in one statement. A node with no visible version has no row.
pub(crate) static GET_NODES: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT {NODE_COLS} FROM unnest($2::uuid[]) AS u(id) CROSS JOIN LATERAL (SELECT * FROM node_versions v0 WHERE v0.tenant = $1 AND v0.node_id = u.id AND {} ORDER BY v0.seq DESC LIMIT 1) v {TEXT_JOIN}",
        vis("v0", 3, 4)
    )
});

pub(crate) static GET_EDGE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT edge_id, deleted, ty, from_id, to_id, props FROM edge_versions v WHERE v.tenant = $1 AND v.edge_id = $2 AND {} ORDER BY v.seq DESC LIMIT 1",
        vis("v", 3, 4)
    )
});

pub(crate) static BY_TYPE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT {NODE_COLS} FROM node_versions v {TEXT_JOIN} WHERE v.tenant = $1 AND v.ty = $2 AND NOT v.deleted AND v.node_id > $5 AND {} AND {} ORDER BY v.node_id LIMIT $6",
        vis("v", 3, 4),
        node_is_latest(3, 4)
    )
});

/// Nodes of type `$2` whose property equals `$5` (`{"key": value}`) or contains it (`$6`,
/// `{"key": [value]}`), of the tenant `$1` whose text partition is `tenant`'s (spec 0149).
///
/// The candidates come first, alone, from the GIN index on `props` (every stored version that
/// matches, of any age): a materialised CTE, which the planner cannot merge into the rest or
/// reorder. Each candidate is then probed by its primary key `(tenant, node_id, seq)` in
/// `node_versions` through a `LATERAL` subquery with `LIMIT 1` (a fence the planner does not pull
/// up), where the type, deletion, visibility and newest-version rules are applied to that one
/// row, as in `SEARCH`. So no plan of this text starts from the rows of the type.
///
/// The candidate scan names the tenant's own partition, and tests the tenant with `IS NOT
/// DISTINCT FROM` (the filter, not an index condition). With `tenant = $1` the planner, with no
/// statistics on the partition (`props` has none by design; a fresh tenant has none at all),
/// adds a bitmap scan of the primary key on the tenant to the GIN probe, which reads the
/// whole tenant's index entries. The partition name is made from a `Uuid` (hex digits only).
///
/// Spec 0157: the candidates are looked up in the typed index (`node_text_typed`, over
/// `node_text_key(ty, props)` = `{"t": type, "p": props}`), so the versions of other types that
/// carry the same value are not read at all. The probes are built here from `$2`, `$5` and
/// `$6`. The two `NULL` probes find a version whose `ty` is not filled in (written by a build
/// from before the column, or not yet reached by `migrate`'s backfill): they are the same index,
/// find nothing once every row has its type, and the `LATERAL` below still tests the type.
/// The caller re-checks equality on the returned props.
pub(crate) fn by_prop(tenant: Uuid) -> String {
    format!(
        "WITH cand AS MATERIALIZED (SELECT t.node_id, t.seq, t.props FROM {} t \
         WHERE t.tenant IS NOT DISTINCT FROM $1 AND (\
           node_text_key(t.ty, t.props) @> node_text_key($2::text, $5::jsonb) \
           OR node_text_key(t.ty, t.props) @> node_text_key($2::text, $6::jsonb) \
           OR node_text_key(t.ty, t.props) @> node_text_key(NULL::text, $5::jsonb) \
           OR node_text_key(t.ty, t.props) @> node_text_key(NULL::text, $6::jsonb))) \
         SELECT r.node_id, r.deleted, r.ty, t.props, r.labels, r.scopes FROM cand t \
         CROSS JOIN LATERAL (SELECT v.node_id, v.deleted, v.ty, v.labels, v.scopes FROM node_versions v \
         WHERE v.tenant = $1 AND v.node_id = t.node_id AND v.seq = t.seq AND v.ty = $2 AND NOT v.deleted AND {} AND {} LIMIT 1) r \
         ORDER BY r.node_id",
        crate::purge::partition_name(tenant),
        vis("v", 3, 4),
        node_is_latest(3, 4)
    )
}

pub(crate) static SEARCH: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT v.node_id, (SELECT count(*) FROM unnest(t.tokens) x WHERE x = ANY($2::text[])) AS ov \
         FROM node_text t JOIN node_versions v ON v.tenant = t.tenant AND v.node_id = t.node_id AND v.seq = t.seq \
         WHERE t.tenant = $1 AND v.tenant = $1 AND t.tokens && $2::text[] AND ($5::text[] IS NULL OR v.ty = ANY($5::text[])) AND {} AND {} \
         ORDER BY ov DESC, v.node_id LIMIT $6",
        vis("v", 3, 4),
        node_is_latest(3, 4)
    )
});

pub(crate) static EDGES_FROM: LazyLock<String> = LazyLock::new(|| edges_sql("from_id"));
pub(crate) static EDGES_TO: LazyLock<String> = LazyLock::new(|| edges_sql("to_id"));

fn edges_sql(col: &str) -> String {
    format!(
        "SELECT edge_id, deleted, ty, from_id, to_id, props FROM edge_versions v WHERE v.tenant = $1 AND v.{col} = $2 AND NOT v.deleted AND ($5::text IS NULL OR v.ty = $5) AND {} AND {} ORDER BY v.edge_id",
        vis("v", 3, 4),
        edge_is_latest(3, 4)
    )
}

pub(crate) static ALL_NODES: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT {NODE_COLS} FROM node_versions v {TEXT_JOIN} WHERE v.tenant = $1 AND NOT v.deleted AND {} AND {}",
        vis("v", 2, 3),
        node_is_latest(2, 3)
    )
});

pub(crate) static ALL_EDGES: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT edge_id, deleted, ty, from_id, to_id, props FROM edge_versions v WHERE v.tenant = $1 AND NOT v.deleted AND {} AND {}",
        vis("v", 2, 3),
        edge_is_latest(2, 3)
    )
});

pub(crate) static LOG: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT id, parents, meta, changed_nodes, changed_edges FROM commits c WHERE c.tenant = $1 AND {} ORDER BY c.seq DESC LIMIT $4",
        vis("c", 2, 3)
    )
});

pub(crate) static COMMIT_AT: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT id FROM commits c WHERE c.tenant = $1 AND {} AND c.at <= $4 ORDER BY c.seq DESC LIMIT 1",
        vis("c", 2, 3)
    )
});

pub(crate) static HISTORY: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT c.id, v.deleted, v.ty, t.props, v.labels, v.scopes FROM node_versions v \
         JOIN commits c ON c.tenant = v.tenant AND c.seq = v.seq {TEXT_JOIN} \
         WHERE v.tenant = $1 AND v.node_id = $2 AND {} ORDER BY v.seq DESC LIMIT $5",
        vis("v", 3, 4)
    )
});

pub(crate) static INTEGRITY_ALIVE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT v.node_id FROM node_versions v WHERE v.tenant = $1 AND v.node_id = ANY($4::uuid[]) AND NOT v.deleted AND {} AND {}",
        vis("v", 2, 3),
        node_is_latest(2, 3)
    )
});

pub(crate) static INTEGRITY_EDGES_AT: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT v.edge_id, v.from_id, v.to_id FROM edge_versions v WHERE v.tenant = $1 AND (v.from_id = ANY($4::uuid[]) OR v.to_id = ANY($4::uuid[])) AND NOT v.deleted AND {} AND {}",
        vis("v", 2, 3),
        edge_is_latest(2, 3)
    )
});

/// One statement writes the structure rows and, for live nodes, the text rows.
pub(crate) const INSERT_NODES: &str = "\
WITH src AS (SELECT * FROM unnest($4::uuid[], $5::bool[], $6::text[], $7::text[], $8::text[], $9::text[], $10::text[]) \
             AS s(id, del, ty, props, labels, scopes, tok)), \
nv AS (INSERT INTO node_versions (tenant, node_id, seq, line, deleted, ty, labels, scopes) \
       SELECT $1::uuid, id, $2::bigint, $3::bigint, del, ty, labels::jsonb, scopes::jsonb FROM src) \
INSERT INTO node_text (tenant, node_id, seq, props, tokens, ty) \
SELECT $1::uuid, id, $2::bigint, props::jsonb, string_to_array(tok, ' '), ty FROM src WHERE NOT del";

/// `INSERT_NODES` for a database that `migrate` has not reached yet (no `node_text.ty`).
pub(crate) const INSERT_NODES_UNTYPED: &str = "\
WITH src AS (SELECT * FROM unnest($4::uuid[], $5::bool[], $6::text[], $7::text[], $8::text[], $9::text[], $10::text[]) \
             AS s(id, del, ty, props, labels, scopes, tok)), \
nv AS (INSERT INTO node_versions (tenant, node_id, seq, line, deleted, ty, labels, scopes) \
       SELECT $1::uuid, id, $2::bigint, $3::bigint, del, ty, labels::jsonb, scopes::jsonb FROM src) \
INSERT INTO node_text (tenant, node_id, seq, props, tokens) \
SELECT $1::uuid, id, $2::bigint, props::jsonb, string_to_array(tok, ' ') FROM src WHERE NOT del";

pub(crate) const INSERT_EDGES: &str = "INSERT INTO edge_versions (tenant, edge_id, seq, line, deleted, ty, from_id, to_id, props) \
    SELECT $1, t.id, $2, $3, t.del, t.ty, t.f, t.t, t.props::jsonb \
    FROM unnest($4::uuid[], $5::bool[], $6::text[], $7::uuid[], $8::uuid[], $9::text[]) AS t(id, del, ty, f, t, props)";

pub(crate) const BRANCH_SET_HEAD: &str = "UPDATE branches SET head_id = $3, head_seq = $4, head_line = $5, head_depth = $6, lin_lines = $7, lin_max = $8 WHERE tenant = $1 AND name = $2";

pub(crate) const INSERT_COMMIT: &str = "INSERT INTO commits (tenant, seq, id, parents, meta, at, line, depth, lin_lines, lin_max, changed_nodes, changed_edges) \
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)";

/// The branch row, locked, the head's lineage, and a fresh sequence value. Also pins the
/// transaction's durability: whatever the session or the server default says, this transaction
/// returns from COMMIT only after its WAL is flushed.
pub(crate) const LOCK_BRANCH: &str = "SELECT head_id AS id, head_seq AS seq, head_line AS line, head_depth AS depth, lin_lines, lin_max, \
    nextval('ko_seq') AS newseq, set_config('synchronous_commit', 'on', true) AS durable \
    FROM branches WHERE tenant = $1 AND name = $2 FOR UPDATE";

/// Purge: the live text rows of the named nodes, with the structure they belong to.
pub(crate) const PURGE_ROWS: &str = "SELECT t.node_id, t.seq, v.ty, t.props, v.labels, v.scopes FROM node_text t \
    JOIN node_versions v ON v.tenant = t.tenant AND v.node_id = t.node_id AND v.seq = t.seq \
    WHERE t.tenant = $1 AND v.tenant = $1 AND t.node_id = ANY($2::uuid[]) AND NOT v.deleted";

pub(crate) const PURGE_UPDATE: &str = "UPDATE node_text t SET props = s.props::jsonb, tokens = string_to_array(s.tok, ' ') \
    FROM unnest($2::uuid[], $3::bigint[], $4::text[], $5::text[]) AS s(id, seq, props, tok) \
    WHERE t.tenant = $1 AND t.node_id = s.id AND t.seq = s.seq";
