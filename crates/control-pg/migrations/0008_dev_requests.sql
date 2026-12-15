-- Spec 0220: change requests filed in the app (operator data, not tenant data) and the builds
-- they used, so a request survives the Machine sleeping and the monthly caps hold across
-- processes.
--
-- dev_change_requests: one row per request. requester_email is normalised and never returned by
-- a route; it is the key of the request's notifications (spec 0222). The screenshot is at most
-- 2 MiB. canary_id is unique where set.
CREATE TABLE IF NOT EXISTS dev_change_requests (
    id               text        NOT NULL,
    tenant_id        uuid        NOT NULL,
    person_id        uuid        NOT NULL,
    title            text        NOT NULL,
    description      text        NOT NULL,
    route            text,
    screenshot       bytea,
    status           text        NOT NULL,
    reason           text,
    branch           text,
    pull_request_url text,
    canary_id        text,
    created_at       timestamptz NOT NULL,
    updated_at       timestamptz NOT NULL,
    lane             text        NOT NULL DEFAULT 'ui',
    iteration        integer     NOT NULL DEFAULT 1,
    run_url          text,
    ci               text,
    requester_name   text        NOT NULL,
    requester_slug   text        NOT NULL,
    requester_email  text        NOT NULL,
    dispatched_at    timestamptz,
    CONSTRAINT dev_change_requests_pkey PRIMARY KEY (id),
    CONSTRAINT dev_change_requests_status CHECK (status IN (
        'queued', 'dispatched', 'failed', 'cancelled', 'opened', 'check_failed', 'refused',
        'shaping', 'planned', 'in_review', 'merged', 'closed')),
    CONSTRAINT dev_change_requests_lane CHECK (lane IN ('ui', 'wide')),
    CONSTRAINT dev_change_requests_iteration CHECK (iteration BETWEEN 1 AND 99),
    CONSTRAINT dev_change_requests_ci CHECK (ci IS NULL OR ci IN ('will_run', 'needs_a_push')),
    CONSTRAINT dev_change_requests_screenshot CHECK (screenshot IS NULL OR octet_length(screenshot) <= 2097152)
);
CREATE INDEX IF NOT EXISTS dev_change_requests_person ON dev_change_requests (person_id, created_at DESC);
CREATE INDEX IF NOT EXISTS dev_change_requests_created ON dev_change_requests (created_at DESC);
CREATE INDEX IF NOT EXISTS dev_change_requests_status ON dev_change_requests (status);
CREATE UNIQUE INDEX IF NOT EXISTS dev_change_requests_canary ON dev_change_requests (canary_id)
    WHERE canary_id IS NOT NULL;

-- dev_runs: one row per build (a dispatch with action build or revise). A build is counted when
-- it is approved and deleted again when it is given back (cancelled before it started, or its
-- dispatch failed).
CREATE TABLE IF NOT EXISTS dev_runs (
    id         bigserial   NOT NULL,
    request_id text        NOT NULL,
    tenant_id  uuid        NOT NULL,
    person_id  uuid        NOT NULL,
    iteration  integer     NOT NULL,
    kind       text        NOT NULL,
    counted_at timestamptz NOT NULL,
    CONSTRAINT dev_runs_pkey PRIMARY KEY (id),
    CONSTRAINT dev_runs_kind CHECK (kind IN ('build', 'revise'))
);
CREATE INDEX IF NOT EXISTS dev_runs_counted ON dev_runs (counted_at);
CREATE INDEX IF NOT EXISTS dev_runs_person ON dev_runs (person_id, counted_at);
CREATE INDEX IF NOT EXISTS dev_runs_request ON dev_runs (request_id);
