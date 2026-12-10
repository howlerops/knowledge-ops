-- Sign-in sessions (ko-auth's SessionStore). The key is the SHA-256 of the session id, so a
-- dump of this table cannot be replayed as a cookie.

CREATE TABLE IF NOT EXISTS sessions (
    digest     bytea       NOT NULL,
    tenant_id  uuid        NOT NULL,
    person_id  uuid        NOT NULL,
    created_at timestamptz NOT NULL,
    last_seen  timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    CONSTRAINT sessions_pkey PRIMARY KEY (digest),
    CONSTRAINT sessions_digest_len CHECK (octet_length(digest) = 32)
);
CREATE INDEX IF NOT EXISTS sessions_person ON sessions (person_id);
