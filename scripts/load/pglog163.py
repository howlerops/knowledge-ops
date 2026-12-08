#!/usr/bin/env python3
"""Spike 0163 (pglog154.py with the by-property statement split by the type and the property it reads): the statements of the worker's jobs from the Postgres log (log_min_duration_statement = 0 on the harness database, which logs the
statement, its parameters and its time inside Postgres), cut into jobs by the time windows of the accounting file.

    python3 -I pglog163.py ACCT.jsonl PGLOG.gz [--json]

For each job kind: statements a job, time inside Postgres, how many are BEGIN or COMMIT, and the repeats: statements with the same text and the same
parameters that ran again in the same job (the first run is not a repeat). Top statements by repeats."""
import collections
import datetime
import gzip
import json
import re
import sys

TS = re.compile(r"^(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d+) UTC \[(\d+)\] (\w+):\s+(.*)$")
DUR = re.compile(r"^duration: ([\d.]+) ms\s+(?:(execute|statement|parse|bind)\s*(\S*?):\s*)?(.*)$", re.S)


def epoch_us(s):
    d = datetime.datetime.strptime(s[:26].ljust(26, "0"), "%Y-%m-%d %H:%M:%S.%f").replace(tzinfo=datetime.timezone.utc)
    return int(d.timestamp() * 1_000_000)


def records(path):
    cur = None
    for raw in gzip.open(path, "rt", errors="replace"):
        m = TS.match(raw.rstrip("\n"))
        if m and m.group(3) == "DETAIL" and cur is not None:
            cur["detail"] += m.group(4).strip()
        elif m:
            if cur:
                yield cur
            cur = {"t": epoch_us(m.group(1)), "pid": m.group(2), "level": m.group(3), "text": m.group(4), "detail": ""}
        elif cur is not None:
            line = raw.rstrip("\n").strip()
            if line.startswith("DETAIL:"):
                cur["detail"] += line[7:].strip()
            else:
                cur["text"] += " " + line
    if cur:
        yield cur


def norm(sql):
    return re.sub(r"\s+", " ", sql).strip()


def key_of(sql, det):
    if sql.startswith("WITH cand AS MATERIALIZED"):
        mt = re.search(r"\$2 = '([^']*)'", det)
        mk = re.search(r"\$5 = '\{\"(\w+)\"", det)
        shape = "wide" if "jsonb_build_object" in sql else "narrow"  # spec 0160: the statement chosen per (tenant, type, key)
        return "by_prop[%s] ty=%s key=%s" % (shape, mt.group(1) if mt else "?", mk.group(1) if mk else "?")
    return sql[:110]


def main(acct, pglog, as_json=False):
    jobs = [json.loads(l) for l in open(acct) if l.strip()]
    jobs = [j for j in jobs if j["kind"] != "idle"]
    wins = sorted(((j["t_end"] - j["wall"], j["t_end"], i) for i, j in enumerate(jobs)))
    starts = [w[0] for w in wins]
    import bisect
    per = [collections.defaultdict(lambda: [0, 0.0]) for _ in jobs]  # statement -> [runs, ms]
    seen = [collections.Counter() for _ in jobs]
    binds = {}  # pid -> parameters of the last bind (the log line of an execute carries none), and its time
    for r in records(pglog):
        m = DUR.match(r["text"]) if r["level"] == "LOG" else None
        if m and m.group(2) == "bind":
            binds[r["pid"]] = (r["detail"], float(m.group(1)))
            continue
        if not m or m.group(2) not in ("execute", "statement"):
            continue
        ms = float(m.group(1))
        if m.group(2) == "execute":
            det, bms = binds.pop(r["pid"], ("", 0.0))
            r["detail"] = det
            ms += bms
        end = r["t"]  # the line is written when the statement ends
        k = bisect.bisect_right(starts, end) - 1
        if k < 0 or end > wins[k][1]:
            continue
        i = wins[k][2]
        sql = norm(m.group(4))
        key = sql[:110]
        if sql.startswith("WITH cand AS MATERIALIZED"):
            det = r["detail"]
            mt = re.search(r"\$2 = '([^']*)'", det)
            mk = re.search(r"\$5 = '\{\"(\w+)\"", det)
            key = "by_prop ty=%s key=%s" % (mt.group(1) if mt else "?", mk.group(1) if mk else "?")
        per[i][key][0] += 1
        per[i][key][1] += ms
        seen[i][(sql, r["detail"])] += 1
    by = collections.defaultdict(list)
    for i, j in enumerate(jobs):
        by[j["kind"]].append(i)
    out = {}
    for kind, idx in by.items():
        n = len(idx)
        runs = sum(v[0] for i in idx for v in per[i].values())
        ms = sum(v[1] for i in idx for v in per[i].values())
        tx = sum(v[0] for i in idx for k, v in per[i].items() if k.upper().startswith(("BEGIN", "COMMIT")))
        rep = collections.Counter()
        reps_total = 0
        for i in idx:
            for (sql, det), c in seen[i].items():
                if c > 1:
                    rep[key_of(sql, det)] += c - 1
                    reps_total += c - 1
        agg = collections.defaultdict(lambda: [0, 0.0])
        for i in idx:
            for k, v in per[i].items():
                agg[k][0] += v[0]
                agg[k][1] += v[1]
        out[kind] = {"jobs": n, "statements_a_job": runs / n, "pg_ms_a_job": ms / n, "begin_commit_a_job": tx / n, "repeats_a_job": reps_total / n,
                     "top_repeats": [[k, c / n] for k, c in rep.most_common(12)],
                     "top_statements": [[k, v[0] / n, v[1] / max(v[0], 1)] for k, v in sorted(agg.items(), key=lambda kv: -kv[1][0])[:14]]}
    return out


if __name__ == "__main__":
    res = main(sys.argv[1], sys.argv[2])
    if "--json" in sys.argv:
        print(json.dumps(res, indent=1))
    else:
        for kind, r in sorted(res.items(), key=lambda kv: -kv[1]["jobs"]):
            print(f"\n## {kind}: {r['jobs']} jobs; {r['statements_a_job']:.1f} statements a job ({r['begin_commit_a_job']:.1f} BEGIN or COMMIT), {r['pg_ms_a_job']:.1f} ms inside Postgres a job, {r['repeats_a_job']:.1f} repeats a job")
            for k, c in r["top_repeats"]:
                print(f"  repeats {c:6.2f} a job  {k}")
            for k, n, ms in r["top_statements"]:
                print(f"  runs {n:6.2f} a job, {ms:6.3f} ms each  {k}")
