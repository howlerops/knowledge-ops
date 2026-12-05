-- One-time download tickets (spec 0065, 0070). The key is the SHA-256 of the ticket, so a dump
-- of this table cannot be replayed as a download link. A ticket is redeemed by deleting its row,
-- which only one process can do, so it works once however many servers share the database.

CREATE TABLE IF NOT EXISTS download_tickets (
    digest     bytea       NOT NULL,
    tenant_id  uuid        NOT NULL,
    person_id  uuid        NOT NULL,
    item_id    uuid        NOT NULL,
    created_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    CONSTRAINT download_tickets_pkey PRIMARY KEY (digest),
    CONSTRAINT download_tickets_digest_len CHECK (octet_length(digest) = 32)
);
CREATE INDEX IF NOT EXISTS download_tickets_expires ON download_tickets (expires_at);
