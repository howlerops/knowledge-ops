-- Spike 0169: a log of the job queue's state changes, in the harness database only (no product code). Created after each restore.
CREATE TABLE IF NOT EXISTS spike_joblog (n bigserial, ev text, at timestamptz, id bigint, pos bigint, enq timestamptz, kind text, attempts int, older int, payload_len int, ref text, nb timestamptz);
CREATE OR REPLACE FUNCTION spike_jl() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE r jobs; k text; o int;
BEGIN
  IF TG_OP = 'DELETE' THEN r := OLD; ELSE r := NEW; END IF;
  k := coalesce(r.kind, CASE jsonb_typeof(r.payload) WHEN 'object' THEN (SELECT x FROM jsonb_object_keys(r.payload) x LIMIT 1) ELSE r.payload #>> '{}' END);
  o := NULL;
  IF TG_OP = 'UPDATE' AND NEW.state = 'leased' AND OLD.state <> 'leased' AND k LIKE 'pack_refresh%' THEN
    SELECT count(*) INTO o FROM jobs j WHERE j.tenant_id = NEW.tenant_id AND j.state = 'queued' AND j.position < NEW.position;
  END IF;
  IF TG_OP = 'DELETE' THEN
    INSERT INTO spike_joblog (ev, at, id, pos, enq, kind, attempts, older, payload_len, ref, nb) VALUES ('done', clock_timestamp(), OLD.id, OLD.position, OLD.enqueued_at, k, OLD.attempts, NULL, length(OLD.payload::text), coalesce(OLD.payload->'Ingest'->'sources'->>0, OLD.payload->'Remember'->>'turn'), OLD.not_before);
  ELSIF NEW.state = 'leased' AND OLD.state <> 'leased' THEN
    INSERT INTO spike_joblog (ev, at, id, pos, enq, kind, attempts, older, payload_len, ref, nb) VALUES ('lease', clock_timestamp(), NEW.id, NEW.position, NEW.enqueued_at, k, NEW.attempts, o, length(NEW.payload::text), coalesce(NEW.payload->'Ingest'->'sources'->>0, NEW.payload->'Remember'->>'turn'), NEW.not_before);
  ELSIF NEW.state = 'queued' AND OLD.state = 'leased' THEN
    INSERT INTO spike_joblog (ev, at, id, pos, enq, kind, attempts, older, payload_len, ref, nb) VALUES ('requeue', clock_timestamp(), NEW.id, NEW.position, NEW.enqueued_at, k, NEW.attempts, NULL, length(NEW.payload::text), coalesce(NEW.payload->'Ingest'->'sources'->>0, NEW.payload->'Remember'->>'turn'), NEW.not_before);
  END IF;
  RETURN NULL;
END $$;
DROP TRIGGER IF EXISTS spike_jl_t ON jobs;
CREATE TRIGGER spike_jl_t AFTER UPDATE OR DELETE ON jobs FOR EACH ROW EXECUTE FUNCTION spike_jl();
