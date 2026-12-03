-- Durable job queue (ADR 0011). Leased with FOR UPDATE SKIP LOCKED; a lease that expires
-- makes the job available again. `position` is the FIFO order: a failed job gets a fresh
-- position (back of the queue), an expired lease keeps its own.

CREATE SEQUENCE IF NOT EXISTS jobs_position_seq;

CREATE TABLE IF NOT EXISTS jobs (
    id               bigserial   NOT NULL,
    tenant_id        uuid        NOT NULL,
    payload          jsonb       NOT NULL,
    state            text        NOT NULL DEFAULT 'queued',
    attempts         integer     NOT NULL DEFAULT 0,
    position         bigint      NOT NULL DEFAULT nextval('jobs_position_seq'),
    lease_expires_at timestamptz,
    last_error       text,
    enqueued_at      timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT jobs_pkey PRIMARY KEY (id),
    CONSTRAINT jobs_state_known CHECK (state IN ('queued', 'leased', 'dead'))
);
CREATE INDEX IF NOT EXISTS jobs_live_position ON jobs (position) WHERE state IN ('queued', 'leased');
CREATE INDEX IF NOT EXISTS jobs_tenant_state ON jobs (tenant_id, state);
