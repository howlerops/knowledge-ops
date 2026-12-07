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
-- created with the graph). A purge rewrites rows there; `scrub` runs VACUUM FULL on that
-- tenant's partition only, which rewrites its heap, its TOAST table and its indexes.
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
CREATE INDEX IF NOT EXISTS node_text_tokens ON node_text USING gin (tokens);
-- Reads by property value (`nodes_by_prop`): `props @> {"key": value}` (spec 0128). `jsonb_path_ops`
-- stores one 32-bit hash per (path, scalar) of the props, so a long text is one small entry, not
-- its words. ON ONLY: on a database with partitions this makes only the parent; `migrate` builds
-- each partition's index CONCURRENTLY (writers are not blocked) and attaches it. A partition made
-- later gets its index when it is attached to the parent.
CREATE INDEX IF NOT EXISTS node_text_props ON ONLY node_text USING gin (props jsonb_path_ops) WITH (fastupdate = off);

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
