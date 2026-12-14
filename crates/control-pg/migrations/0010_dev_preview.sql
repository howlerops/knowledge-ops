-- Spec 0222: try it, before and after, ask for a change, hand it to an engineer.
--
-- handoff: 'asked' while "Looks good" waits for the pull request to leave draft. follow_up: the
-- person's latest "Ask for a change" message, sent with the revise dispatch.
ALTER TABLE dev_change_requests ADD COLUMN IF NOT EXISTS handoff text;
ALTER TABLE dev_change_requests ADD COLUMN IF NOT EXISTS follow_up text;
ALTER TABLE dev_change_requests DROP CONSTRAINT IF EXISTS dev_change_requests_handoff;
ALTER TABLE dev_change_requests ADD CONSTRAINT dev_change_requests_handoff
    CHECK (handoff IS NULL OR handoff = 'asked');

-- What happened to a request, oldest first. text only for change_asked.
CREATE TABLE IF NOT EXISTS dev_request_events (
    id         bigserial   NOT NULL,
    request_id text        NOT NULL,
    at         timestamptz NOT NULL,
    kind       text        NOT NULL,
    iteration  integer     NOT NULL,
    text       text,
    CONSTRAINT dev_request_events_pkey PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS dev_request_events_request ON dev_request_events (request_id, id);

-- The before and after pictures of the newest try only.
CREATE TABLE IF NOT EXISTS dev_screenshots (
    request_id text        NOT NULL,
    which      text        NOT NULL,
    iteration  integer     NOT NULL,
    png        bytea       NOT NULL,
    at         timestamptz NOT NULL,
    CONSTRAINT dev_screenshots_pkey PRIMARY KEY (request_id, which),
    CONSTRAINT dev_screenshots_which CHECK (which IN ('before', 'after')),
    CONSTRAINT dev_screenshots_size CHECK (octet_length(png) <= 1048576)
);

-- Canary bundles stored by the upload route (the files are on the volume).
CREATE TABLE IF NOT EXISTS dev_canaries (
    canary_id  text        NOT NULL,
    request_id text        NOT NULL,
    bytes      bigint      NOT NULL,
    stored_at  timestamptz NOT NULL,
    CONSTRAINT dev_canaries_pkey PRIMARY KEY (canary_id)
);
CREATE INDEX IF NOT EXISTS dev_canaries_request ON dev_canaries (request_id);

-- Notifications, keyed by workspace slug and normalised email. seq orders ties of `at`.
CREATE TABLE IF NOT EXISTS dev_notifications (
    id          text        NOT NULL,
    tenant_slug text        NOT NULL,
    email       text        NOT NULL,
    kind        text        NOT NULL,
    request_id  text        NOT NULL,
    title       text        NOT NULL,
    at          timestamptz NOT NULL,
    read_at     timestamptz,
    seq         bigserial   NOT NULL,
    CONSTRAINT dev_notifications_pkey PRIMARY KEY (id),
    CONSTRAINT dev_notifications_kind CHECK (kind IN
        ('ready_to_try', 'needs_you', 'shipped', 'not_shipped', 'ready_for_review'))
);
CREATE INDEX IF NOT EXISTS dev_notifications_who ON dev_notifications (tenant_slug, email, at DESC);
