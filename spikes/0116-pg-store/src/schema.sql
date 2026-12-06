-- Spike 0116. Every table carries the tenant id and every query filters on it.
-- A commit has a global, increasing `seq`. Commits form lines: a line is a first-parent chain.
-- A commit's lineage is the list of (line, max seq) segments that make up its first-parent
-- history; a row written at (line, seq) is visible at a commit when its line is in the commit's
-- lineage and its seq is at most that line's max. Merge commits store the diff against their
-- first parent, so the first-parent chain is the whole state.
CREATE SEQUENCE IF NOT EXISTS ko_seq;

CREATE TABLE IF NOT EXISTS graphs (
    tenant     uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now()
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
    tenant   uuid   NOT NULL,
    name     text   NOT NULL,
    head_id    text     NOT NULL,
    head_seq   bigint   NOT NULL,
    head_line  bigint   NOT NULL,
    head_depth integer  NOT NULL,
    lin_lines  bigint[] NOT NULL,
    lin_max    bigint[] NOT NULL,
    PRIMARY KEY (tenant, name)
);

CREATE TABLE IF NOT EXISTS node_versions (
    tenant  uuid    NOT NULL,
    node_id uuid    NOT NULL,
    seq     bigint  NOT NULL,
    line    bigint  NOT NULL,
    deleted boolean NOT NULL,
    ty      text,
    props   jsonb,
    labels  jsonb,
    scopes  jsonb,
    tokens  text[],
    PRIMARY KEY (tenant, node_id, seq)
);
CREATE INDEX IF NOT EXISTS node_versions_ty ON node_versions (tenant, ty, node_id, seq) WHERE NOT deleted;
CREATE INDEX IF NOT EXISTS node_versions_tokens ON node_versions USING gin (tokens);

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
