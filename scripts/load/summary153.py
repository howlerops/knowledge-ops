#!/usr/bin/env python3
"""Spike 0153: the tables of the report from results/0153-*.jsonl and results/0153-logs/. python3 -I summary153.py > results/tables-0153.md"""
import glob
import gzip
import json
import os
import re

ANSI = re.compile(r"\x1b\[[0-9;]*m")


def logc(path, lo="00:00:00", hi="99:99:99"):
    c = {"retries": 0, "finished": 0, "failed": 0, "dead": 0, "gave_up": 0, "combined_failed": 0, "sweep_failed": 0}
    if not os.path.exists(path):
        return c
    for line in gzip.open(path, "rt", errors="replace"):
        line = ANSI.sub("", line)
        m = re.match(r"\d{4}-\d\d-\d\dT(\d\d:\d\d:\d\d)", line)
        if m and not (lo < m.group(1) <= hi):
            continue
        if "head moved: running the job again" in line:
            c["retries"] += 1
        elif "ingest finished" in line:
            c["finished"] += 1
        elif "job dead-lettered" in line:
            c["dead"] += 1
        elif "job failed" in line:
            c["failed"] += 1
        elif "head moved again and again" in line:
            c["gave_up"] += 1
        elif "combined ingest failed" in line:
            c["combined_failed"] += 1
        elif "sweep failed" in line:
            c["sweep_failed"] += 1
    return c


def levels(path):
    out, prev = [], "00:00:00"
    for l in open(path):
        d = json.loads(l)
        if d.get("event") == "level":
            d["_prev"] = prev
            prev = d["t"]
            out.append(d)
    return out


def rows(kind):
    res = []
    for f in sorted(glob.glob(f"results/0153-{kind}-L*.jsonl")):
        m = re.search(r"-L(\d+)([a-z]?)\.jsonl", f)
        lanes, rep = int(m.group(1)), m.group(2)
        lg = f.replace("results/0153-", "results/0153-logs/").replace(".jsonl", ".server.log.gz")
        for lv in levels(f):
            qw, dc, ro, v = lv["queue_wait"], lv["drain_cpu"], lv["pair_readout"], lv["verify"]
            tr = qw["trace"]
            left0 = tr[0][1] + tr[0][2]
            idle = qw.get("idle_s") or 0
            c = logc(lg, lv["_prev"], lv["t"])
            ops = lv["ops"]
            sv = ops.get("capture_save", {})
            res.append(dict(lanes=lanes, rep=rep, wl=lv["workload"], saves_s=sv.get("per_s"), save_p50=sv.get("p50"), save_p95=sv.get("p95"), acked=lv["new_acked"],
                            backlog=left0, empty_s=idle, jobs_s=(left0 / idle if idle >= 1 else None), srv=(dc["server_s"] / dc["wall_s"] if dc["wall_s"] >= 1 else None),
                            pg=(dc["pg_s"] / dc["wall_s"] if dc["wall_s"] >= 1 else None), missing=v["missing"], leaks=v["leaks"], checked=v["acked_chat"],
                            pairs_ok=ro["pairs_exactly_one_conflict_of_two"], pairs=ro["pairs"], conflicts=ro["conflict_nodes_total"], dup=ro["duplicates"], **c))
    return res


def fmt(x, nd=1):
    return "-" if x is None else (f"{x:.{nd}f}" if isinstance(x, float) else str(x))


for kind, title in (("fixed", "Same backlog (worker held while 8 writers save; then released)"), ("run", "Bursts without a hold: 20 s chat writers, then save-only writers")):
    print(f"\n### {title}\n")
    print("| lanes | run | load | saves/s | save p50/p95 s | backlog (jobs) | empty after s | jobs/s | server cores | pg cores | head-moved reruns | ingest groups done | reruns per group | gave up | failed | dead | missing / checked | leaks | pairs with one conflict | conflict nodes | claims (marker / distinct) |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for r in sorted(rows(kind), key=lambda r: (r["wl"], r["lanes"], r["rep"])):
        m = re.search(r"claims_marker=(\d+) distinct_statements=(\d+)", r["dup"])
        print(f"| {r['lanes']} | {r['rep']} | {r['wl']} | {fmt(r['saves_s'])} | {fmt(r['save_p50'], 3)} / {fmt(r['save_p95'], 3)} | {r['backlog']} | {fmt(r['empty_s'])} | {fmt(r['jobs_s'])} | {fmt(r['srv'], 2)} | {fmt(r['pg'], 2)} | "
              f"{r['retries']} | {r['finished']} | {fmt(r['retries'] / r['finished'] if r['finished'] else None)} | {r['gave_up']} | {r['failed']} | {r['dead']} | {r['missing']} / {r['checked']} | {r['leaks']} | {r['pairs_ok']} / {r['pairs']} | {r['conflicts']} | {m.group(1) if m else '-'} / {m.group(2) if m else '-'} |")
