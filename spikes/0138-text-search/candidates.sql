-- Spike 0138: candidate SQL. Run with search_path set to one (corpus, size) schema.
-- word_df holds the tenant's document frequency per word (row with word = '' holds the row count).
-- It is not part of the store's schema today; it is the thing candidate 2 and 3 would need.

CREATE TABLE IF NOT EXISTS word_df (
    tenant uuid NOT NULL, word text NOT NULL, df integer NOT NULL, PRIMARY KEY (tenant, word));

-- Candidate 2: exact. Words ordered rarest first by word_df (a missing word counts as 0); candidates are the
-- rows that hold one of the first k words; the top `lim` by (shared words desc, node id) among them is the true
-- top `lim` once the lim-th has more than T-k shared words (a row outside the candidates holds none of the
-- first k words, so it shares at most T-k). Any word_df, however stale, gives the same answer; only k changes.
CREATE OR REPLACE FUNCTION ko_search_exact(p_tenant uuid, q text[], l bigint[], m bigint[], tys text[], lim int,
                                           jump boolean DEFAULT false)
RETURNS TABLE(node_id uuid, ov int, k_used int, rounds int) LANGUAGE plpgsql AS $$
DECLARE ord text[]; T int; k int := 1; r int := 0; ids uuid[]; ovs int[]; s int;
BEGIN
  SELECT coalesce(array_agg(w ORDER BY coalesce(d.df, 0), w), '{}') INTO ord
    FROM unnest(q) w LEFT JOIN word_df d ON d.tenant = p_tenant AND d.word = w;
  T := cardinality(ord);
  IF T = 0 OR lim <= 0 THEN RETURN; END IF;
  LOOP
    r := r + 1;
    SELECT array_agg(z.node_id ORDER BY z.ov DESC, z.node_id), array_agg(z.ov ORDER BY z.ov DESC, z.node_id)
      INTO ids, ovs
      FROM (SELECT v.node_id, (SELECT count(*)::int FROM unnest(t.tokens) x WHERE x = ANY(q)) AS ov
            FROM node_text t JOIN node_versions v ON v.tenant = t.tenant AND v.node_id = t.node_id AND v.seq = t.seq
            WHERE t.tenant = p_tenant AND v.tenant = p_tenant AND t.tokens && ord[1:k]
              AND (tys IS NULL OR v.ty = ANY(tys))
              AND v.line = ANY(l) AND v.seq <= m[array_position(l, v.line)]
              AND v.seq = (SELECT w.seq FROM node_versions w WHERE w.tenant = v.tenant AND w.node_id = v.node_id
                           AND w.line = ANY(l) AND w.seq <= m[array_position(l, w.line)] ORDER BY w.seq DESC LIMIT 1)
            ORDER BY ov DESC, v.node_id LIMIT lim) z;
    s := CASE WHEN ids IS NOT NULL AND cardinality(ids) >= lim THEN ovs[lim] ELSE 0 END;
    EXIT WHEN k >= T OR s > T - k;
    k := CASE WHEN jump AND s > 0 THEN greatest(k + 1, T - s + 1) ELSE k + 1 END;
  END LOOP;
  RETURN QUERY SELECT u.i, u.o, k, r FROM unnest(ids, ovs) AS u(i, o);
END $$;

-- Candidate 3: changed answer. Words in more than `share` of the tenant's rows are dropped from the candidate
-- probe when the query has a rarer word (else the query is used whole). mode 'count': rank by shared words
-- over the whole query; mode 'idf': rank by the sum of ln((N+1)/(df+1)) over the shared words.
CREATE OR REPLACE FUNCTION ko_search_cap(p_tenant uuid, q text[], l bigint[], m bigint[], tys text[], lim int,
                                         share float8, mode text)
RETURNS TABLE(node_id uuid, score float8, kept int) LANGUAGE plpgsql AS $$
DECLARE n float8; kw text[]; wts float8[];
BEGIN
  SELECT df INTO n FROM word_df WHERE tenant = p_tenant AND word = '';
  SELECT array_agg(w ORDER BY w), array_agg(ln((n + 1) / (coalesce(d.df, 0) + 1)) ORDER BY w),
         coalesce(array_agg(w ORDER BY w) FILTER (WHERE coalesce(d.df, 0) <= share * n), '{}')
    INTO q, wts, kw
    FROM unnest(q) w LEFT JOIN word_df d ON d.tenant = p_tenant AND d.word = w;
  IF cardinality(kw) = 0 THEN kw := q; END IF;
  RETURN QUERY
    SELECT v.node_id,
           CASE WHEN mode = 'idf'
                THEN (SELECT sum(wts[array_position(q, x)]) FROM unnest(t.tokens) x WHERE x = ANY(q))
                ELSE (SELECT count(*)::float8 FROM unnest(t.tokens) x WHERE x = ANY(q)) END AS sc,
           cardinality(kw)
    FROM node_text t JOIN node_versions v ON v.tenant = t.tenant AND v.node_id = t.node_id AND v.seq = t.seq
    WHERE t.tenant = p_tenant AND v.tenant = p_tenant AND t.tokens && kw AND (tys IS NULL OR v.ty = ANY(tys))
      AND v.line = ANY(l) AND v.seq <= m[array_position(l, v.line)]
      AND v.seq = (SELECT w.seq FROM node_versions w WHERE w.tenant = v.tenant AND w.node_id = v.node_id
                   AND w.line = ANY(l) AND w.seq <= m[array_position(l, w.line)] ORDER BY w.seq DESC LIMIT 1)
    ORDER BY sc DESC, v.node_id LIMIT lim;
END $$;
