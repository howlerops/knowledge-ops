#!/usr/bin/env python3
"""Spike 0159: the by-property statement of spec 0157 (typed index, four probes) against the statement before it (`BYPROP_NOW` of plans151.py, the props index),
on the same database, the same parameters, run as EXPLAIN (ANALYZE, BUFFERS) EXECUTE of a prepared statement, five runs each; prints the execution time and shared buffers.

    python3 -I byprop159.py DB PGLOG.gz       DB: a database of the tenant (ko_w159...); PGLOG.gz: a Postgres log with the server's statements and parameters
                                              (one row of run_row.sh with PGLOG=1), from which the new statement's text and the lineage parameters are taken

Only reads. The probed values are taken from the database (the most claimed subject; a person with Memory nodes; a claim named by conflicts)."""
import gzip
import os
import re
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans151  # noqa: E402

DB, LOG = sys.argv[1], sys.argv[2]
PSQL = ["psql", "-h", "127.0.0.1", "-p", "55432", "-U", "ko", "-d", DB, "-Atq", "-v", "ON_ERROR_STOP=1"]


def q(sql):
    return subprocess.run(PSQL + ["-c", sql], capture_output=True, text=True, check=True).stdout.strip()


# the new statement and the lineage parameters, from the log
sql_new = params = None
cur = None
for raw in gzip.open(LOG, "rt", errors="replace"):
    if "execute" in raw and "WITH cand AS MATERIALIZED" in raw:
        cur = raw
        sql_new = re.sub(r"^.*?execute [^:]*:\s*", "", raw).strip()
        continue
    if cur is not None:
        if raw.startswith("\t") or raw.startswith(" "):
            sql_new += " " + raw.strip()
            continue
        if "DETAIL:  parameters:" in raw:
            params = raw.split("parameters:", 1)[1].strip()
            break
        cur = None
sql_new = re.sub(r"\s+", " ", sql_new)
pm = dict((m.group(1), m.group(2)) for m in re.finditer(r"\$(\d+) = '((?:[^']|'')*)'", params))
tenant, lines, maxs = pm["1"], pm["3"], pm["4"]
part = q("select relname from pg_class where relname like 'node_text_0%' and relkind='r' limit 1")
top_subject = q("select props->>'subject' from " + part + " where ty = 'Claim' group by 1 order by count(*) desc limit 1")
top_claim = q("select claims from (select jsonb_array_elements_text(props->'claims') claims from " + part + " where ty = 'Conflict') t group by 1 order by count(*) desc limit 1")
person = q("select props->>'person' from " + part + " where ty = 'Memory' and props ? 'person' group by 1 order by count(*) desc limit 1")
mid_subject = q("select s from (select props->>'subject' s, count(*) c from " + part + " where ty = 'Claim' group by 1) t order by c, s limit 1 offset (select count(distinct props->>'subject') / 2 from " + part + " where ty = 'Claim')")
top_object = q("select props->>'object' from " + part + " where ty = 'Claim' and jsonb_typeof(props->'object') = 'string' group by 1 order by count(*) desc limit 1")
cases = [("Claim by subject (the most claimed subject)", "Claim", "subject", top_subject),
         ("Claim by subject (a subject of median claim count)", "Claim", "subject", mid_subject),
         ("Claim by object (the most frequent string object)", "Claim", "object", top_object),
         ("Conflict by claims (a claim named by a conflict)", "Conflict", "claims", top_claim),
         ("Memory by person (the person with most memories)", "Memory", "person", person)]
sql_old = plans151.BYPROP_NOW.replace("{tenant_simple}", part.replace("node_text_", ""))
out = []
for label, ty, key, val in cases:
    if not val:
        out.append(f"{label}: no value in this tenant")
        continue
    p5, p6 = '{"%s": "%s"}' % (key, val), '{"%s": ["%s"]}' % (key, val)
    for name, sql in (("before 0157", sql_old), ("after 0157", sql_new)):
        script = [f"PREPARE s(uuid, text, bigint[], bigint[], jsonb, jsonb) AS {sql};"]
        for _ in range(5):
            script.append(f"EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF) EXECUTE s('{tenant}'::uuid, '{ty}', '{lines}'::bigint[], '{maxs}'::bigint[], '{p5}'::jsonb, '{p6}'::jsonb);")
        r = subprocess.run(PSQL + ["-c", "\n".join(script)], capture_output=True, text=True)
        txt = r.stdout + r.stderr
        ex = [float(x) for x in re.findall(r"Execution Time: ([\d.]+)", txt)]
        buf = re.findall(r"Buffers: shared hit=(\d+)(?: read=(\d+))?", txt)
        rows = re.findall(r"actual rows=(\d+)", txt)
        out.append(f"{label} | {name} | execution ms {sorted(ex)} | median {sorted(ex)[len(ex)//2] if ex else '-'} | first plan buffers {buf[0] if buf else '-'} | result rows {rows[0] if rows else '-'}")
print("\n".join(out))
