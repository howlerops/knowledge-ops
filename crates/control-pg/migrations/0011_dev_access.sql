-- Spec 0223: who may use the dev panel, edited in the app by an operator, and every change.
-- Email is normalised. KO_DEV_ACCESS stays the bootstrap list of engineers and is not stored.
CREATE TABLE IF NOT EXISTS dev_access (
    id           text        NOT NULL,
    tenant_slug  text        NOT NULL,
    email        text        NOT NULL,
    role         text        NOT NULL,
    monthly_runs integer,
    added_at     timestamptz NOT NULL,
    updated_at   timestamptz NOT NULL,
    CONSTRAINT dev_access_pkey PRIMARY KEY (id),
    CONSTRAINT dev_access_pair UNIQUE (tenant_slug, email),
    CONSTRAINT dev_access_role CHECK (role IN ('shaper', 'engineer')),
    CONSTRAINT dev_access_runs CHECK (monthly_runs IS NULL OR monthly_runs BETWEEN 0 AND 1000)
);

-- dev_access_changes: one row per change, never edited. seq orders ties of `at`.
CREATE TABLE IF NOT EXISTS dev_access_changes (
    id                  text        NOT NULL,
    at                  timestamptz NOT NULL,
    by_email            text        NOT NULL,
    by_tenant_slug      text        NOT NULL,
    action              text        NOT NULL,
    tenant_slug         text        NOT NULL,
    email               text        NOT NULL,
    role_before         text,
    role                text,
    monthly_runs_before integer,
    monthly_runs        integer,
    seq                 bigserial   NOT NULL,
    CONSTRAINT dev_access_changes_pkey PRIMARY KEY (id),
    CONSTRAINT dev_access_changes_action CHECK (action IN ('added', 'changed', 'removed'))
);
CREATE INDEX IF NOT EXISTS dev_access_changes_at ON dev_access_changes (at DESC);
