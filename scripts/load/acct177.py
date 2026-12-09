#!/usr/bin/env python3
"""Spike 0177 step 6: the time account of one job at model latency 0.2 s, from `acct-NAME.jsonl` (the 0154 accounting, one line a run_once; jobs that overlap an idle poll are lost, so it is
a sample, its size is printed) and `acct-NAME.jsonl.repin` (re-pin checks and rewrites).

    python3 -I acct177.py DIR NAME [...]

For each job kind (ingest, remember, pack_refresh): jobs in the sample, mean wall, and the parts of the wall (the part with the lowest number covering an instant takes it: commit,
sql, queue, limiter, model, index, vault, write, other), mean statements, mean sources; the steps of an ingest job (extract, detect, ...); the cost of a re-pin (rewrite of the window,
detection or belief commit, and the log check) a job, from the repin lines; and the wait from enqueue to lease of the Ingest jobs (joblog)."""
import collections
import csv
import gzip
import json
import os
import sys

PARTS = ["model", "sql", "commit", "queue", "limiter", "index", "vault", "write"]


def jl(path):
    out = []
    if not os.path.exists(path):
        return out
    for line in open(path, errors="replace"):
        try:
            out.append(json.loads(line, strict=False))
        except ValueError:
            pass
    return out


def analyze(d, name):
    rows = jl(os.path.join(d, f"acct-{name}.jsonl"))
    out = {"name": name, "kinds": {}}
    for kind in ("ingest", "remember", "pack_refresh"):
        rs = [r for r in rows if r["kind"] == kind]
        if not rs:
            continue
        n = len(rs)
        wall = sum(r["wall"] for r in rs) / n
        parts = {p: round(sum(r["parts"][p] for r in rs) / n / 1e3, 1) for p in PARTS}
        parts["other"] = round(sum(r["other"] for r in rs) / n / 1e3, 1)
        calls = round(sum(r["n"]["model"] for r in rs) / n, 2)
        stm = round(sum(sum(v[0] for v in r["stmts"].values()) for r in rs) / n, 1)
        steps = collections.defaultdict(float)
        for r in rs:
            for s in r["steps"]:
                steps[s["name"]] += s["wall"]
        out["kinds"][kind] = {"jobs": n, "wall_ms": round(wall / 1e3, 1), "parts_ms": parts, "model_calls": calls, "statements": stm,
                              "sources": round(sum(r["sources"] for r in rs) / n, 2), "steps_ms": {k: round(v / n / 1e3, 1) for k, v in steps.items()}}
    ev = jl(os.path.join(d, f"acct-{name}.jsonl.repin"))
    ing = out["kinds"].get("ingest")
    # re-pin cost over the whole row (every ingest job), per ingest job run
    nj = len({1 for _ in ()}) or None
    cost = collections.defaultdict(lambda: [0, 0, 0, 0.0, 0.0])  # k -> [rewrites, check n, first writes, rewrite_us, check_us]
    for e in ev:
        if e["ev"] == "write":
            c = cost[e["k"]]
            if e["n"] > 0:
                c[0] += 1
                c[3] += e["us"]
            else:
                c[2] += 1
        elif e["ev"] == "repin":
            c = cost[e["k"]]
            c[1] += 1
            c[4] += e.get("check_us", 0)
    out["repin"] = {k: {"first_writes": v[2], "rewrites": v[0], "rewrite_ms_each": round(v[3] / 1e3 / v[0], 1) if v[0] else None, "check_ms_each": round(v[4] / 1e3 / v[1], 1) if v[1] else None,
                        "rewrite_s_total": round(v[3] / 1e6, 2), "check_s_total": round(v[4] / 1e6, 2)} for k, v in cost.items()}
    # wait from enqueue to lease, Ingest jobs
    jp = os.path.join(d, f"{name}.joblog.csv.gz")
    if os.path.exists(jp):
        jobs = {}
        for r in csv.reader(gzip.open(jp, "rt")):
            ev_, at, jid, pos, enq, kind = r[0], float(r[1]), r[2], r[3], r[4], r[5]
            j = jobs.setdefault(jid, {"kind": kind})
            if ev_ == "lease" and "lease" not in j:
                j["lease"] = at
                j["enq"] = float(enq) if enq else None
        w = sorted(j["lease"] - j["enq"] for j in jobs.values() if j["kind"] == "Ingest" and j.get("enq") and "lease" in j)
        if w:
            out["ingest_wait_s"] = {"n": len(w), "p50": round(w[len(w) // 2], 2), "p95": round(w[int(0.95 * (len(w) - 1))], 2), "max": round(w[-1], 2)}
    return out


if __name__ == "__main__":
    for n in sys.argv[2:]:
        print(json.dumps(analyze(sys.argv[1], n), indent=1))
