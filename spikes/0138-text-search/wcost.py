#!/usr/bin/env python3
"""Spike 0138: what keeping word_df up to date costs on write. usage: wcost.py SCHEMA
Commits of B nodes (node_versions + node_text rows) with and without the word_df upsert, alternating blocks,
timed by psql \\timing (client side, whole transaction incl. COMMIT with synchronous_commit on). Rows are removed after."""
import json, os, random, statistics, sys, time
import gen, run

schema = sys.argv[1]
kind = gen.Corpus("varied" if schema[0] == "v" else "template")
kind.rng = random.Random(555)
T = gen.TENANT
ctr = [0]


def commit_sql(B, with_df):
    rows_v, rows_t, toks = [], [], []
    for _ in range(B):
        ctr[0] += 1
        node = gen.nid(3, ctr[0])
        seq = 400_000_000 + ctr[0]
        props = gen.claim_props(kind.statement())
        ta = gen.tok_array(props)
        toks.extend(ta[1:-1].split(","))
        rows_v.append(f"('{T}','{node}',{seq},1,false,'Claim','[]','[]')")
        rows_t.append(f"('{T}','{node}',{seq},'{json.dumps(props)}','{ta}')")
    s = ("BEGIN \; INSERT INTO node_versions (tenant,node_id,seq,line,deleted,ty,labels,scopes) VALUES " + ",".join(rows_v) +
         " \; INSERT INTO node_text (tenant,node_id,seq,props,tokens) VALUES " + ",".join(rows_t))
    if with_df:
        s += (f" \; INSERT INTO word_df SELECT '{T}', w, count(*) FROM unnest('{{{','.join(toks)}}}'::text[]) w GROUP BY w "
              "ON CONFLICT (tenant, word) DO UPDATE SET df = word_df.df + EXCLUDED.df"
              f" \; INSERT INTO word_df VALUES ('{T}', '', {B}) ON CONFLICT (tenant, word) DO UPDATE SET df = word_df.df + EXCLUDED.df")
    return s + " \; COMMIT;"


out = {"schema": schema, "B": {}}
for B, per_block, blocks in ((1, 50, 6), (20, 25, 6)):
    res = {"plain": [], "with_df": []}
    for blk in range(blocks):
        for name in ("plain", "with_df"):
            script = f"SET search_path = {schema};\n\\timing on\n" + "\n".join(commit_sql(B, name == "with_df") for _ in range(per_block)) + "\n"
            o, e, _ = run.psql_script(script, schema)
            if e:
                print(e[:300])
            res[name].extend(float(l.split()[1]) for l in o.splitlines() if l.startswith("Time: "))
    out["B"][B] = {n: dict(commits=len(v), p50=statistics.median(v), p95=run.pct(v, 95), mean=statistics.mean(v), min=min(v), max=max(v))
                   for n, v in res.items()}
    print(B, out["B"][B], flush=True)
# rebuild costs and sizes, then remove the rows this script added
tm = {}
for label, q in (("full", "SELECT 1"),):
    pass
s = time.time()
run.psql_script(f"SET search_path = {schema};\nCREATE TEMP TABLE d1 AS SELECT tenant, w, count(*)*100 AS df FROM node_text TABLESAMPLE SYSTEM (1) REPEATABLE (1), unnest(tokens) w GROUP BY tenant, w;\n", schema)
tm["rebuild_from_1pct_sample_s"] = time.time() - s
s = time.time()
run.psql_script(f"SET search_path = {schema};\nCREATE TEMP TABLE d2 AS SELECT tenant, w, count(*) AS df FROM node_text, unnest(tokens) w GROUP BY tenant, w;\n", schema)
tm["rebuild_full_scan_s"] = time.time() - s
out["rebuild"] = tm
run.psql_script(f"SET search_path = {schema};\nDELETE FROM node_text WHERE node_id >= '00000003-0000-4000-8000-000000000001' AND node_id < '00000004-0000-4000-8000-000000000001';\n"
                "DELETE FROM node_versions WHERE node_id >= '00000003-0000-4000-8000-000000000001' AND node_id < '00000004-0000-4000-8000-000000000001';\n"
                "TRUNCATE word_df; INSERT INTO word_df SELECT tenant, w, count(*) FROM node_text, unnest(tokens) w GROUP BY tenant, w;\n"
                "INSERT INTO word_df SELECT tenant, '', count(*) FROM node_text GROUP BY tenant;\n", schema)
run.psql_script(f"SET search_path = {schema};\nVACUUM ANALYZE node_text_p; VACUUM ANALYZE node_versions; VACUUM ANALYZE word_df;\n", schema)
json.dump(out, open(f"{run.HERE}/results/wcost_{schema}.json", "w"), indent=1)
print(out["rebuild"])
