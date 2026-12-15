-- Spec 0221: the shape step. kind is the starting point the person picked, pointed the part of
-- the app they pointed at, shape the assistant's questions and plan (JSON), approved_at when the
-- person approved the plan. dev_shape_calls counts assistant calls per person per day.
ALTER TABLE dev_change_requests ADD COLUMN IF NOT EXISTS kind text;
ALTER TABLE dev_change_requests ADD COLUMN IF NOT EXISTS pointed jsonb;
ALTER TABLE dev_change_requests ADD COLUMN IF NOT EXISTS shape jsonb;
ALTER TABLE dev_change_requests ADD COLUMN IF NOT EXISTS approved_at timestamptz;
ALTER TABLE dev_change_requests DROP CONSTRAINT IF EXISTS dev_change_requests_kind;
ALTER TABLE dev_change_requests ADD CONSTRAINT dev_change_requests_kind
    CHECK (kind IS NULL OR kind IN ('words', 'looks', 'broken', 'idea'));

CREATE TABLE IF NOT EXISTS dev_shape_calls (
    person_id uuid        NOT NULL,
    tenant_id uuid        NOT NULL,
    at        timestamptz NOT NULL
);
CREATE INDEX IF NOT EXISTS dev_shape_calls_person ON dev_shape_calls (person_id, at);
