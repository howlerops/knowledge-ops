#!/usr/bin/env python3
"""Spike 0138 runner (standard library + psql; connection from PG* environment variables).

  run.py prep SCHEMA            build word_df for the schema (timed), install candidate functions, tsvector index
  run.py bench SCHEMA CAND QKIND LIMIT [REPS] [DEADLINE_S] [MAXQ]
                                time one candidate on one query set; appends a json line to results/bench.jsonl
"""
import json, os, statistics, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
WORK = os.environ.get("WORK138", "/tmp/claude-0/-home-user-knowledge-ops/70d0a72b-51db-5108-9036-3b03faf4057c/scratchpad/w138")
TENANT = "00000000-0000-4000-8000-00000000138a"
MAXSEQ = 300_000_000
KIND = {"t": "template", "v": "varied"}

BASE = ("PREPARE b(uuid, text[], bigint[], bigint[], text[], int) AS "
        "SELECT v.node_id, (SELECT count(*) FROM unnest(t.tokens) x WHERE x = ANY($2::text[])) AS ov "
        "FROM node_text t JOIN node_versions v ON v.tenant = t.tenant AND v.node_id = t.node_id AND v.seq = t.seq "
        "WHERE t.tenant = $1 AND v.tenant = $1 AND t.tokens && $2::text[] AND ($5::text[] IS NULL OR v.ty = ANY($5::text[])) "
        "AND v.line = ANY($3::bigint[]) AND v.seq <= ($4::bigint[])[array_position($3::bigint[], v.line)] "
        "AND v.seq = (SELECT w.seq FROM node_versions w WHERE w.tenant = v.tenant AND w.node_id = v.node_id "
        "AND w.line = ANY($3::bigint[]) AND w.seq <= ($4::bigint[])[array_position($3::bigint[], w.line)] ORDER BY w.seq DESC LIMIT 1) "
        "ORDER BY ov DESC, v.node_id LIMIT $6;")
TSV = ("PREPARE ts(uuid, text, bigint[], bigint[], text[], int) AS "
       "SELECT v.node_id, ts_rank(array_to_tsvector(t.tokens), qq, 0) AS r "
       "FROM node_text t JOIN node_versions v ON v.tenant = t.tenant AND v.node_id = t.node_id AND v.seq = t.seq, "
       "to_tsquery('simple', $2) qq "
       "WHERE t.tenant = $1 AND v.tenant = $1 AND array_to_tsvector(t.tokens) @@ qq AND ($5::text[] IS NULL OR v.ty = ANY($5::text[])) "
       "AND v.line = ANY($3::bigint[]) AND v.seq <= ($4::bigint[])[array_position($3::bigint[], v.line)] "
       "AND v.seq = (SELECT w.seq FROM node_versions w WHERE w.tenant = v.tenant AND w.node_id = v.node_id "
       "AND w.line = ANY($3::bigint[]) AND w.seq <= ($4::bigint[])[array_position($3::bigint[], w.line)] ORDER BY w.seq DESC LIMIT 1) "
       "ORDER BY r DESC, v.node_id LIMIT $6;")
COMMON = f"'{TENANT}', '{{{{{{q}}}}}}', '{{{{1}}}}', '{{{{{MAXSEQ}}}}}', '{{{{Claim}}}}', {{lim}}"


def stmt(cand, toks, lim):
    q = "{" + ",".join(toks) + "}"
    a = f"'{TENANT}', '{q}', '{{1}}', '{{{MAXSEQ}}}', '{{Claim}}', {lim}"
    if cand == "base":
        return f"EXECUTE b({a});"
    if cand == "exact_step":
        return f"SELECT node_id, ov, k_used, rounds FROM ko_search_exact({a}, false);"
    if cand == "exact_jump":
        return f"SELECT node_id, ov, k_used, rounds FROM ko_search_exact({a}, true);"
    if cand.startswith("cap") or cand.startswith("idf"):
        share = {"cap5": 0.05, "cap20": 0.20, "idf5": 0.05, "idf20": 0.20}[cand]
        mode = "idf" if cand.startswith("idf") else "count"
        return f"SELECT node_id, score, kept FROM ko_search_cap({a}, {share}, '{mode}');"
    if cand == "tsv":
        tq = " | ".join(toks)
        a2 = f"'{TENANT}', '{tq}', '{{1}}', '{{{MAXSEQ}}}', '{{Claim}}', {lim}"
        return f"EXECUTE ts({a2});"
    raise ValueError(cand)


PRELUDE = {"base": BASE, "tsv": TSV}
SNAP = ("SELECT pg_stat_force_next_flush(); "
        "SELECT '@@BUF', coalesce(sum(heap_blks_read + heap_blks_hit + coalesce(idx_blks_read,0) + coalesce(idx_blks_hit,0) "
        "+ coalesce(toast_blks_read,0) + coalesce(toast_blks_hit,0) + coalesce(tidx_blks_read,0) + coalesce(tidx_blks_hit,0)),0) "
        "FROM pg_statio_user_tables WHERE schemaname = :'sch';")


def psql_script(script, schema, timeout=None):
    cmd = ["psql", "-X", "-q", "-At", "-v", f"sch={schema}", "-d", "ko_w138"]
    try:
        r = subprocess.run(cmd, input=script, capture_output=True, text=True, timeout=timeout)
        return r.stdout, r.stderr, False
    except subprocess.TimeoutExpired as e:
        out = e.stdout.decode() if isinstance(e.stdout, bytes) else (e.stdout or "")
        return out, "", True


def one_pass(schema, cand, queries, lim, deadline):
    lines = [f"SET search_path = {schema};", "SET statement_timeout = '60s';", "\\timing on"]
    lines.append(PRELUDE.get(cand, ""))
    lines.append(SNAP)
    for i, toks in enumerate(queries):
        lines.append(f"\\echo @@Q {i}")
        lines.append(stmt(cand, toks, lim))
    lines.append(SNAP)
    out, err, killed = psql_script("\n".join(lines) + "\n", schema, deadline)
    times, results, bufs, cur = {}, {}, [], None
    for ln in out.splitlines():
        if ln.startswith("@@Q "):
            cur = int(ln[4:])
            results[cur] = []
        elif ln.startswith("@@BUF"):
            bufs.append(int(ln.split("|")[1]))
        elif ln.startswith("Time: ") and cur is not None:
            times[cur] = float(ln.split()[1])
        elif cur is not None and "|" in ln:
            results[cur].append(ln.split("|"))
    done = 0
    while done in times:
        done += 1
    return times, results, bufs, done, killed, err


def pct(xs, p):
    xs = sorted(xs)
    if not xs:
        return None
    i = min(len(xs) - 1, int(round(p / 100 * (len(xs) - 1))))
    return xs[i]


def bench(schema, cand, qkind, lim, reps=3, deadline=20, maxq=200):
    kind = KIND[schema[0]]
    n = int(schema[1:])
    qs = json.load(open(f"{WORK}/{kind}_{n}_queries.json"))[qkind][:maxq]
    t1, res, b1, done, killed, err = one_pass(schema, cand, qs, lim, deadline)
    qs = qs[:done]
    passes = [dict(p50=pct(list(t1.values()), 50), p95=pct(list(t1.values()), 95), n=len(t1))]
    buf_total = [b1[1] - b1[0] if len(b1) == 2 else None]
    for _ in range(reps - 1):
        t, _, b, d, k, _ = one_pass(schema, cand, qs, lim, max(deadline * 3, 60))
        passes.append(dict(p50=pct(list(t.values()), 50), p95=pct(list(t.values()), 95), n=len(t)))
        buf_total.append(b[1] - b[0] if len(b) == 2 else None)
    rec = dict(label=os.environ.get("LABEL138", ""), schema=schema, corpus=kind, size=n, cand=cand, qkind=qkind, limit=lim, n_queries=len(qs), cut_by_deadline=killed,
               passes=passes, buf_mean_per_query=[(x / max(1, len(qs)) if x is not None else None) for x in buf_total],
               mean_ms=statistics.mean(t1.values()) if t1 else None, max_ms=max(t1.values()) if t1 else None,
               err=err[:300] if err else "")
    # results of pass 1, for the comparison with the reference
    rec["results"] = {str(i): [r[0] for r in rows] for i, rows in res.items() if i < done}
    if cand.startswith("exact"):
        rec["k_mean"] = statistics.mean(int(rows[0][2]) for i, rows in res.items() if i < done and rows) if res else None
        rec["rounds_mean"] = statistics.mean(int(rows[0][3]) for i, rows in res.items() if i < done and rows) if res else None
    if cand.startswith("cap") or cand.startswith("idf"):
        rec["kept_mean"] = statistics.mean(int(rows[0][2]) for i, rows in res.items() if i < done and rows) if res else None
    with open(f"{HERE}/results/bench.jsonl", "a") as f:
        f.write(json.dumps(rec) + "\n")
    return rec


def prep(schema):
    sql = open(f"{HERE}/candidates.sql").read()
    t0 = time.time()
    out, err, _ = psql_script(f"SET search_path = {schema};\n{sql}\n", schema)
    if err:
        print(err)
    t = {}
    for label, q in (
        ("df_full", f"TRUNCATE word_df; INSERT INTO word_df SELECT tenant, w, count(*) FROM node_text, unnest(tokens) w GROUP BY tenant, w;"
                    f" INSERT INTO word_df SELECT tenant, '', count(*) FROM node_text GROUP BY tenant;"),
    ):
        s = time.time()
        o, e, _ = psql_script(f"SET search_path = {schema};\n{q}\nVACUUM ANALYZE word_df;\n", schema)
        t[label] = time.time() - s
        if e:
            print(e)
    s = time.time()
    o, e, _ = psql_script(f"SET search_path = {schema};\nCREATE INDEX IF NOT EXISTS node_text_p_tsv ON node_text_p USING gin (array_to_tsvector(tokens));\n", schema)
    t["tsv_index_build"] = time.time() - s
    if e:
        print(e)
    sizes, _, _ = psql_script(
        f"SET search_path = {schema};\n"
        "SELECT 'rows', count(*) FROM node_text; SELECT 'df_rows', count(*) FROM word_df;"
        "SELECT 'df_bytes', pg_total_relation_size('word_df'); SELECT 'heap_bytes', pg_relation_size('node_text_p');"
        "SELECT 'tokens_idx_bytes', pg_relation_size('node_text_p_tokens_idx'); SELECT 'tsv_idx_bytes', pg_relation_size('node_text_p_tsv');"
        "SELECT 'versions_bytes', pg_total_relation_size('node_versions');\n", schema)
    rec = dict(schema=schema, build_s=t, sizes={l.split("|")[0]: int(l.split("|")[1]) for l in sizes.splitlines() if "|" in l})
    with open(f"{HERE}/results/prep.jsonl", "a") as f:
        f.write(json.dumps(rec) + "\n")
    print(rec)


if __name__ == "__main__":
    a = sys.argv
    if a[1] == "prep":
        prep(a[2])
    elif a[1] == "bench":
        r = bench(a[2], a[3], a[4], int(a[5]), int(a[6]) if len(a) > 6 else 3, float(a[7]) if len(a) > 7 else 20, int(a[8]) if len(a) > 8 else 200)
        r.pop("results")
        print(json.dumps(r))
