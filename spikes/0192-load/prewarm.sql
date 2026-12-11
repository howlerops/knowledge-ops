-- Spike 0163: fills shared_buffers (128 MB) with the tenant's hot relations before a row, smallest first up to about 110 MB (pg_prewarm, the harness database only).
CREATE EXTENSION IF NOT EXISTS pg_prewarm;
DO $$
DECLARE r record; used bigint := 0;
BEGIN
  FOR r IN SELECT c.oid::regclass AS rel, pg_relation_size(c.oid) AS sz FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
           WHERE n.nspname = 'public' AND c.relkind IN ('r', 'i') AND pg_relation_size(c.oid) > 0 AND c.relname NOT LIKE 'usage_events%' AND c.relname NOT LIKE 'jobs%' ORDER BY 2
  LOOP
    EXIT WHEN used + r.sz > 110 * 1024 * 1024;
    PERFORM pg_prewarm(r.rel);
    used := used + r.sz;
  END LOOP;
  RAISE NOTICE 'prewarmed % MB', used / 1024 / 1024;
END $$;
