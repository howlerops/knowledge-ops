-- A job may be held back until a time (spec 0164, ADR 0018): the lease skips a queued row whose
-- `not_before` has not come, and the rows behind it are not held up. `kind` is the job's kind
-- word (never content) for the jobs that are queued with a time or once per tenant, so that
-- "is one of this kind already waiting" is one indexed question. Both are NULL for every other
-- job, which is leased exactly as before. Nullable columns without a default: no table rewrite.

ALTER TABLE jobs ADD COLUMN IF NOT EXISTS not_before timestamptz;
ALTER TABLE jobs ADD COLUMN IF NOT EXISTS kind text;
CREATE INDEX IF NOT EXISTS jobs_tenant_kind_queued ON jobs (tenant_id, kind)
    WHERE state = 'queued' AND kind IS NOT NULL;
