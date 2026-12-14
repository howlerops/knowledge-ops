-- Spec 0217: daily sign-in counts and personal MCP tokens.
--
-- signin_counts: how many link requests one key made on one UTC day. The key is a SHA-256 (of a
-- normalised address, or of a client address), never the address itself. Old days are deleted by
-- the store as it counts.
CREATE TABLE IF NOT EXISTS signin_counts (
    kind  text    NOT NULL,
    key   text    NOT NULL,
    day   date    NOT NULL,
    count integer NOT NULL,
    CONSTRAINT signin_counts_pkey PRIMARY KEY (kind, key, day)
);
CREATE INDEX IF NOT EXISTS signin_counts_day ON signin_counts (day);

-- personal_tokens: a person's own bearer tokens for /mcp. The key is the SHA-256 of the token,
-- so a dump of this table cannot be used as a token.
CREATE TABLE IF NOT EXISTS personal_tokens (
    id           uuid        NOT NULL,
    digest       bytea       NOT NULL,
    tenant_id    uuid        NOT NULL,
    person_id    uuid        NOT NULL,
    name         text        NOT NULL,
    created_at   timestamptz NOT NULL,
    expires_at   timestamptz NOT NULL,
    last_used_at timestamptz,
    CONSTRAINT personal_tokens_pkey PRIMARY KEY (id),
    CONSTRAINT personal_tokens_digest UNIQUE (digest),
    CONSTRAINT personal_tokens_digest_len CHECK (octet_length(digest) = 32)
);
CREATE INDEX IF NOT EXISTS personal_tokens_person ON personal_tokens (person_id);
