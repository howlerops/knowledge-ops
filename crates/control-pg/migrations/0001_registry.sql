-- Tenant registry: tenants, their email domains, and their own model setting.
-- Unique constraints back the slug and domain rules so they hold under concurrency.

CREATE TABLE IF NOT EXISTS tenants (
    id         uuid        NOT NULL,
    slug       text        NOT NULL,
    name       text        NOT NULL,
    region     text        NOT NULL,
    regulated  boolean     NOT NULL,
    status     text        NOT NULL,
    created_at timestamptz NOT NULL,
    CONSTRAINT tenants_pkey PRIMARY KEY (id),
    CONSTRAINT tenants_slug_unique UNIQUE (slug),
    CONSTRAINT tenants_slug_format CHECK (slug ~ '^[a-z0-9][a-z0-9-]{1,62}$'),
    CONSTRAINT tenants_status_known CHECK (status IN ('provisioning', 'active', 'suspended', 'deleted'))
);

CREATE TABLE IF NOT EXISTS tenant_domains (
    domain    text    NOT NULL,
    tenant_id uuid    NOT NULL REFERENCES tenants (id),
    ord       integer NOT NULL,
    CONSTRAINT tenant_domains_domain_unique PRIMARY KEY (domain),
    CONSTRAINT tenant_domains_lowercase CHECK (domain = lower(domain))
);
CREATE INDEX IF NOT EXISTS tenant_domains_tenant ON tenant_domains (tenant_id, ord);

CREATE TABLE IF NOT EXISTS tenant_model_settings (
    tenant_id uuid  NOT NULL REFERENCES tenants (id),
    settings  jsonb NOT NULL,
    CONSTRAINT tenant_model_settings_pkey PRIMARY KEY (tenant_id)
);
