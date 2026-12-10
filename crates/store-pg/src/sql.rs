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

/// The expression `node_text_typed` is over (spec 0160): the props of a version under its type,
/// `{"<type>": props}` (a version with no type under `""`). `jsonb_path_ops` hashes whole paths,
/// so the type is part of every entry: a probe `{"Claim": {"subject": v}}` is one entry whose
/// posting list holds only the versions of that type that carry the value, and no entry has a
/// posting list as long as a type. Built-in functions only (`jsonb_set` is immutable), so the
/// recheck of a bitmap scan is one call per candidate and the planner has no SQL function to
/// inline. `schema.sql` and `migrate` spell the same text; a unit test compares them.
pub(crate) const TYPED_KEY: &str = "jsonb_set('{}'::jsonb, ARRAY[coalesce(ty, '')], props)";

/// The same expression for the alias `t` of the statements below.
fn typed_key_of_t() -> String {
    TYPED_KEY
        .replace("coalesce(ty,", "coalesce(t.ty,")
        .replace(", props)", ", t.props)")
}

/// The pre-0157 statement, kept to compare against (spec 0160): nodes of type `$2` whose property
/// equals `$5` (`{"key": value}`) or contains it (`$6`, `{"key": [value]}`), of the tenant `$1`
/// whose text partition is `tenant`'s (spec 0149).
///
/// The candidates come first, alone, from the GIN index on `props` (every stored version that
/// matches, of any age and any type): a materialised CTE, which the planner cannot merge into the
/// rest or reorder. Each candidate is then probed by its primary key `(tenant, node_id, seq)` in
/// `node_versions` through a `LATERAL` subquery with `LIMIT 1` (a fence the planner does not pull
/// up), where the type, deletion, visibility and newest-version rules are applied to that one
/// row, as in `SEARCH`. So no plan of this text starts from the rows of the type.
///
/// The candidate scan names the tenant's own partition, and tests the tenant with `IS NOT
/// DISTINCT FROM` (the filter, not an index condition). With `tenant = $1` the planner, with no
/// statistics on the partition (`props` has none by design; a fresh tenant has none at all),
/// adds a bitmap scan of the primary key on the tenant to the GIN probe, which reads the
/// whole tenant's index entries. The partition name is made from a `Uuid` (hex digits only).
/// The caller re-checks equality on the returned props.
pub(crate) fn by_prop_pre0157(tenant: Uuid) -> String {
    format!(
        "WITH cand AS MATERIALIZED (SELECT t.node_id, t.seq, t.props FROM {} t \
         WHERE t.tenant IS NOT DISTINCT FROM $1 AND (t.props @> $5::jsonb OR t.props @> $6::jsonb)) \
         SELECT r.node_id, r.deleted, r.ty, t.props, r.labels, r.scopes FROM cand t \
         CROSS JOIN LATERAL (SELECT v.node_id, v.deleted, v.ty, v.labels, v.scopes FROM node_versions v \
         WHERE v.tenant = $1 AND v.node_id = t.node_id AND v.seq = t.seq AND v.ty = $2 AND NOT v.deleted AND {} AND {} LIMIT 1) r \
         ORDER BY r.node_id",
        crate::purge::partition_name(tenant),
        vis("v", 3, 4),
        node_is_latest(3, 4)
    )
}

/// Spec 0160: the statement of a read whose value is named by few versions of other types (a
/// claim's subject, a pack's target: most reads of the pipeline). The text of
/// [`by_prop_pre0157`] with two changes that leave the plan as it is (same nodes, same buffers):
/// the lateral join is a `LEFT JOIN`, and a candidate the probe rejects comes back as a row with
/// no `node_id` and no props, so the caller counts every candidate the index produced
/// (`PgStore::nodes_by_prop_path` uses the count to see that a (type, key) is wide and switches
/// it to [`by_prop`]). Every row with a `node_id` is what [`by_prop_pre0157`] returns.
pub(crate) fn by_prop_narrow(tenant: Uuid) -> String {
    format!(
        "WITH cand AS MATERIALIZED (SELECT t.node_id, t.seq, t.props FROM {} t \
         WHERE t.tenant IS NOT DISTINCT FROM $1 AND (t.props @> $5::jsonb OR t.props @> $6::jsonb)) \
         SELECT r.node_id, r.deleted, r.ty, CASE WHEN r.node_id IS NULL THEN NULL ELSE t.props END AS props, r.labels, r.scopes FROM cand t \
         LEFT JOIN LATERAL (SELECT v.node_id, v.deleted, v.ty, v.labels, v.scopes FROM node_versions v \
         WHERE v.tenant = $1 AND v.node_id = t.node_id AND v.seq = t.seq AND v.ty = $2 AND NOT v.deleted AND {} AND {} LIMIT 1) r ON true \
         ORDER BY r.node_id",
        crate::purge::partition_name(tenant),
        vis("v", 3, 4),
        node_is_latest(3, 4)
    )
}

/// Spec 0157, 0160: the statement of a read whose value is named by many versions of other types
/// (`Memory` by `person`: 3,250 versions of other types in the spike). Same shape as
/// [`by_prop_pre0157`], but the candidates are looked up in the typed index (`node_text_typed`,
/// over [`TYPED_KEY`]), probed with `{"<type>": {key: value}}` and the array form, built in SQL
/// from `$2`, `$5` and `$6` (the six parameters and their types are those of the other
/// statements), so the versions of other types that carry the same value are not read at all.
/// Two more probes under `""` find a version whose `ty` is NULL (written by a build from before
/// the column, or not reached by `migrate`'s backfill): the same index, nothing found once every
/// row has its type, and the `LATERAL` below still tests the type. It costs 0.1 to 0.2 ms more a
/// call than [`by_prop_narrow`] when the value is narrow (the recheck rebuilds the key of every
/// candidate; the statement has more to plan), which is why a read uses it only for a wide one.
pub(crate) fn by_prop(tenant: Uuid) -> String {
    let key = typed_key_of_t();
    format!(
        "WITH cand AS MATERIALIZED (SELECT t.node_id, t.seq, t.props FROM {} t \
         WHERE t.tenant IS NOT DISTINCT FROM $1 AND (\
           {key} @> jsonb_build_object($2::text, $5::jsonb) \
           OR {key} @> jsonb_build_object($2::text, $6::jsonb) \
           OR {key} @> jsonb_build_object(''::text, $5::jsonb) \
           OR {key} @> jsonb_build_object(''::text, $6::jsonb))) \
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

/// Spec 0190: every stored version of the given nodes, with the commit that wrote it.
pub(crate) const NODE_VERSIONS: &str = "SELECT v.node_id, v.ty, t.props, v.labels, v.scopes, c.id AS commit_id \
    FROM node_versions v \
    JOIN node_text t ON t.tenant = v.tenant AND t.node_id = v.node_id AND t.seq = v.seq \
    JOIN commits c ON c.tenant = v.tenant AND c.seq = v.seq \
    WHERE v.tenant = $1 AND t.tenant = $1 AND v.node_id = ANY($2::uuid[]) AND NOT v.deleted";

/// Spec 0190: the versions whose words hold all the words of one of the given texts (each element
/// of `$2` is the words of one id, space-separated). The words index (`node_text_tokens`, a GIN
/// index) answers the probe; the caller keeps the versions that really contain the id.
pub(crate) const NODE_VERSIONS_BY_WORDS: &str = "SELECT t.node_id, v.ty, t.props, v.labels, v.scopes, c.id AS commit_id, t.seq \
    FROM unnest($2::text[]) AS q(words) \
    CROSS JOIN LATERAL (SELECT n.node_id, n.seq, n.props FROM node_text n \
        WHERE n.tenant = $1 AND n.tokens @> string_to_array(q.words, ' ')) t \
    JOIN node_versions v ON v.tenant = $1 AND v.node_id = t.node_id AND v.seq = t.seq AND NOT v.deleted \
    JOIN commits c ON c.tenant = $1 AND c.seq = t.seq";

/// Spec 0190: the edges of one type that point at one of the given nodes, in any commit.
pub(crate) const EDGES_TO_EVER: &str = "SELECT DISTINCT ON (edge_id) edge_id, ty, from_id, to_id, props \
    FROM edge_versions WHERE tenant = $1 AND to_id = ANY($2::uuid[]) AND ty = $3 AND NOT deleted \
    ORDER BY edge_id, seq DESC";

pub(crate) const PURGE_UPDATE: &str = "UPDATE node_text t SET props = s.props::jsonb, tokens = string_to_array(s.tok, ' ') \
    FROM unnest($2::uuid[], $3::bigint[], $4::text[], $5::text[]) AS s(id, seq, props, tok) \
    WHERE t.tenant = $1 AND t.node_id = s.id AND t.seq = s.seq";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_typed_key_is_spelled_the_same_in_schema_and_statements() {
        assert!(
            include_str!("schema.sql").contains(TYPED_KEY),
            "schema.sql must index {TYPED_KEY}"
        );
        let text = by_prop(Uuid::from_u128(1));
        assert!(
            text.contains("jsonb_set('{}'::jsonb, ARRAY[coalesce(t.ty, '')], t.props)"),
            "{text}"
        );
    }

    #[test]
    fn the_narrow_statement_is_the_old_one_with_a_left_join() {
        let t = Uuid::from_u128(7);
        let old = by_prop_pre0157(t);
        let narrow = by_prop_narrow(t);
        assert_eq!(
            narrow,
            old.replace(
                "SELECT r.node_id, r.deleted, r.ty, t.props, r.labels",
                "SELECT r.node_id, r.deleted, r.ty, CASE WHEN r.node_id IS NULL THEN NULL ELSE t.props END AS props, r.labels"
            )
            .replace("CROSS JOIN LATERAL", "LEFT JOIN LATERAL")
            .replace("LIMIT 1) r ORDER BY", "LIMIT 1) r ON true ORDER BY")
        );
    }
}
