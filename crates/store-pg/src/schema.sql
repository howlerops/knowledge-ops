-- ko-store-pg schema. Idempotent. Every table carries `tenant uuid` first in its key and every
-- statement the crate runs filters on it.
--
-- Reading at a commit: every commit has a global, increasing `seq`. A *line* is a first-parent
-- chain of commits; a commit stores its lineage, the (line, max seq) segments of its first-parent
-- history. A row written at (line, seq) is visible at a commit when its line is in the lineage
-- and its seq is at most that line's max. Merge commits store the diff against their first
-- parent, so the first-parent chain is the whole state.
--
-- Erasure: everything that can hold erasable text (node props and the search words derived from
-- them) lives in `node_text`, a table partitioned by tenant (one partition per tenant graph,
-- created with the graph). A purge rewrites rows there; `scrub` replaces that tenant's partition
-- by a new one holding only the live rows (spec 0193: copied in bounded steps while the old one
-- serves reads and commits, then swapped in a few milliseconds), so the old heap, TOAST table and
-- indexes are dropped. `scrub_blocking` is the earlier VACUUM FULL of the partition.
CREATE SEQUENCE IF NOT EXISTS ko_seq;

CREATE TABLE IF NOT EXISTS graphs (
    tenant     uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    -- Set by a purge that rewrote text: the (32-bit part of the) transaction id of the rewrite.
    -- Cleared by a scrub that found no older snapshot able to keep the old tuples. While set,
    -- the erased text may still be in the tenant's data files.
    scrub_xid  bigint
);

CREATE TABLE IF NOT EXISTS lines (
    tenant  uuid   NOT NULL,
    line    bigint NOT NULL,
    tip_seq bigint NOT NULL,
    PRIMARY KEY (tenant, line)
);

CREATE TABLE IF NOT EXISTS commits (
    tenant        uuid        NOT NULL,
    seq           bigint      NOT NULL,
    id            text        NOT NULL,
    parents       text[]      NOT NULL,
    meta          jsonb       NOT NULL,
    at            timestamptz NOT NULL,
    line          bigint      NOT NULL,
    depth         integer     NOT NULL,
    lin_lines     bigint[]    NOT NULL,
    lin_max       bigint[]    NOT NULL,
    changed_nodes uuid[]      NOT NULL,
    changed_edges uuid[]      NOT NULL,
    redacted      boolean     NOT NULL DEFAULT false,
    PRIMARY KEY (tenant, seq),
    UNIQUE (tenant, id)
);

CREATE TABLE IF NOT EXISTS branches (
    tenant     uuid     NOT NULL,
    name       text     NOT NULL,
    head_id    text     NOT NULL,
    head_seq   bigint   NOT NULL,
    head_line  bigint   NOT NULL,
    head_depth integer  NOT NULL,
    lin_lines  bigint[] NOT NULL,
    lin_max    bigint[] NOT NULL,
    PRIMARY KEY (tenant, name)
);

-- Structure of a node version: no property text. A deletion is a row with `deleted = true`.
CREATE TABLE IF NOT EXISTS node_versions (
    tenant  uuid    NOT NULL,
    node_id uuid    NOT NULL,
    seq     bigint  NOT NULL,
    line    bigint  NOT NULL,
    deleted boolean NOT NULL,
    ty      text,
    labels  jsonb,
    scopes  jsonb,
    PRIMARY KEY (tenant, node_id, seq)
);
CREATE INDEX IF NOT EXISTS node_versions_ty ON node_versions (tenant, ty, node_id, seq) WHERE NOT deleted;

-- The text of a live node version: its props and the search words taken from them. One
-- partition per tenant (see `create_graph`). Deleted versions have no row here.
CREATE TABLE IF NOT EXISTS node_text (
    tenant  uuid   NOT NULL,
    node_id uuid   NOT NULL,
    seq     bigint NOT NULL,
    props   jsonb  NOT NULL,
    tokens  text[] NOT NULL,
    PRIMARY KEY (tenant, node_id, seq)
) PARTITION BY LIST (tenant);
-- The type of the version (a copy of `node_versions.ty`, immutable per version), spec 0157. Rows
-- written before it have NULL until `migrate` fills them in; a read also looks for NULL.
ALTER TABLE node_text ADD COLUMN IF NOT EXISTS ty text;
CREATE INDEX IF NOT EXISTS node_text_tokens ON node_text USING gin (tokens);
-- Reads by property value (`nodes_by_prop`): `props @> {"key": value}` (spec 0128). `jsonb_path_ops`
-- stores one 32-bit hash per (path, scalar) of the props, so a long text is one small entry, not
-- its words. ON ONLY: on a database with partitions this makes only the parent; `migrate` builds
-- each partition's index CONCURRENTLY (writers are not blocked) and attaches it. A partition made
-- later gets its index when it is attached to the parent.
CREATE INDEX IF NOT EXISTS node_text_props ON ONLY node_text USING gin (props jsonb_path_ops) WITH (fastupdate = off);

-- Spec 0157, 0160: the same, with the type in the key, so a read by property and type scans only the
-- versions of that type that carry the value. The key is `{"<type>": props}` (a NULL type under `""`):
-- `jsonb_path_ops` hashes whole paths, so a probe `{"Claim": {"subject": v}}` is one entry, whose
-- posting list holds the versions of that type with the value. Built-in functions only (`jsonb_set`
-- is immutable). `sql::TYPED_KEY` spells the same text (a unit test compares them). Its statistics are
-- switched off by `migrate` and `create_graph` (a most-common-values list would copy text into
-- `pg_statistic`), like those of `props` and `tokens`.
-- Spec 0157 had this index over `node_text_key(ty, props)` = `{"t": type, "p": props}` (a SQL function
-- the planner could not inline, with a posting list per type, and statistics): `migrate` replaces it
-- (renamed first, dropped when the new one is built). The function stays for the old index until then.
CREATE OR REPLACE FUNCTION node_text_key(ty text, props jsonb) RETURNS jsonb
    LANGUAGE sql IMMUTABLE PARALLEL SAFE COST 1 AS $$ SELECT jsonb_build_object('t', ty, 'p', props) $$;
CREATE INDEX IF NOT EXISTS node_text_typed ON ONLY node_text USING gin ((jsonb_set('{}'::jsonb, ARRAY[coalesce(ty, '')], props)) jsonb_path_ops) WITH (fastupdate = off);

CREATE TABLE IF NOT EXISTS edge_versions (
    tenant  uuid    NOT NULL,
    edge_id uuid    NOT NULL,
    seq     bigint  NOT NULL,
    line    bigint  NOT NULL,
    deleted boolean NOT NULL,
    ty      text,
    from_id uuid,
    to_id   uuid,
    props   jsonb,
    PRIMARY KEY (tenant, edge_id, seq)
);
CREATE INDEX IF NOT EXISTS edge_versions_from ON edge_versions (tenant, from_id, edge_id) WHERE NOT deleted;
CREATE INDEX IF NOT EXISTS edge_versions_to ON edge_versions (tenant, to_id, edge_id) WHERE NOT deleted;

-- Spec 0193: the scrub of a tenant's text partition in steps. At most one row per tenant, while a
-- scrub is under way. phase 'copy': `shadow` is the new partition (not attached), rows with
-- seq <= wm are in it once `base_done` (the keyset cursor `cur_node`, `cur_seq` walks the old
-- partition up to `base_wm`); phase 'drop': the swap is done and `old_table` (detached, holding the
-- erased text) is to be dropped, which also clears `graphs.scrub_xid` if it still says `due_xid`.
-- A purge that rewrites rows deletes a 'copy' row and drops its shadow (what it copied is stale).
CREATE TABLE IF NOT EXISTS scrub_runs (
    tenant      uuid    PRIMARY KEY,
    phase       text    NOT NULL,
    shadow      text    NOT NULL,
    old_table   text,
    base_wm     bigint  NOT NULL,
    wm          bigint  NOT NULL,
    base_done   boolean NOT NULL DEFAULT false,
    cur_node    uuid    NOT NULL,
    cur_seq     bigint  NOT NULL,
    due_xid     bigint,
    rows_copied bigint  NOT NULL DEFAULT 0,
    bytes_before bigint NOT NULL DEFAULT 0,
    started_at  timestamptz NOT NULL DEFAULT now()
);
