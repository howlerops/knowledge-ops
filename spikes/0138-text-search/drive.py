#!/usr/bin/env python3
"""Runs the benchmark matrix in priority order; stops when the time budget or the disk guard says so."""
import shutil, sys, time
import run

BUDGET_S = float(sys.argv[2]) if len(sys.argv) > 2 else 2400
phase = sys.argv[1]
t0 = time.time()
D = {10000: 6, 100000: 8, 500000: 10}
jobs = []
if phase == "p1":
    for n in (10000, 100000, 500000):
        for c in "vt":
            for qk in ("whole", "short"):
                for cand in ("base", "exact_step", "cap20", "idf20", "cap5"):
                    jobs.append((f"{c}{n}", cand, qk, 8, n))
elif phase == "p2":
    for n in (10000, 100000, 500000):
        for c in "vt":
            for qk in ("whole", "short"):
                for cand in ("exact_step", "cap20", "tsv"):
                    jobs.append((f"{c}{n}", cand, qk, 32 if cand != "tsv" else 8, n))
for sch, cand, qk, lim, n in jobs:
    if time.time() - t0 > BUDGET_S or shutil.disk_usage("/").free < 9e9:
        print("STOP", sch, cand, qk, lim, flush=True)
        break
    s = time.time()
    r = run.bench(sch, cand, qk, lim, 3, D[n], 200)
    print(sch, cand, qk, lim, "n=%d" % r["n_queries"], "p50/p95 first=%s/%s" % (r["passes"][0]["p50"], r["passes"][0]["p95"]),
          "%.0fs" % (time.time() - s), flush=True)
