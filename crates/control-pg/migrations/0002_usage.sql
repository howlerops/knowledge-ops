-- Usage metering: an append-only event log. Totals are summed over [from, to) per tenant.

CREATE TABLE IF NOT EXISTS usage_events (
    id        bigserial   NOT NULL,
    tenant_id uuid        NOT NULL,
    metric    text        NOT NULL,
    quantity  bigint      NOT NULL CHECK (quantity >= 0),
    at        timestamptz NOT NULL,
    CONSTRAINT usage_events_pkey PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS usage_events_tenant_at ON usage_events (tenant_id, at);
