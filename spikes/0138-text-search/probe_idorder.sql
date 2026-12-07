-- one-word query on a common word: the answer is the first `limit` visible latest Claim nodes holding the word, by node id.
\timing on
SET search_path = t500000;
SELECT v.node_id FROM node_text t JOIN node_versions v ON v.tenant=t.tenant AND v.node_id=t.node_id AND v.seq=t.seq
 WHERE t.tenant='00000000-0000-4000-8000-00000000138a' AND v.tenant=t.tenant AND t.tokens @> ARRAY['the'] AND v.ty='Claim'
 AND v.line = ANY('{1}') AND v.seq <= 300000000 AND v.seq = (SELECT w.seq FROM node_versions w WHERE w.tenant=v.tenant AND w.node_id=v.node_id AND w.seq<=300000000 ORDER BY w.seq DESC LIMIT 1)
 ORDER BY v.node_id LIMIT 8;
SET enable_bitmapscan = off;
EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF) SELECT v.node_id FROM node_text t JOIN node_versions v ON v.tenant=t.tenant AND v.node_id=t.node_id AND v.seq=t.seq
 WHERE t.tenant='00000000-0000-4000-8000-00000000138a' AND v.tenant=t.tenant AND t.tokens @> ARRAY['the'] AND v.ty='Claim'
 AND v.line = ANY('{1}') AND v.seq <= 300000000 AND v.seq = (SELECT w.seq FROM node_versions w WHERE w.tenant=v.tenant AND w.node_id=v.node_id AND w.seq<=300000000 ORDER BY w.seq DESC LIMIT 1)
 ORDER BY v.node_id LIMIT 8;
