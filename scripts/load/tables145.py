#!/usr/bin/env python3
"""Spec 0145: prints the rows of `results/0145-measure-*.jsonl` (and `0145-seed-*.jsonl`) as markdown, nothing typed by hand.
    python3 -I tables141.py            # from the results directory next to this file
"""
import glob
import json
import os
import re

here = os.path.dirname(os.path.abspath(__file__))


def recs(path):
    out = []
    for l in open(path):
        try:
            out.append(json.loads(l, strict=False))
        except ValueError:
            pass
    return out


def sources(rs):
    for r in rs:
        if r.get("event") == "sql":
            for x in r["results"]:
                if x["name"] == "types":
                    m = re.search(r"Source\|(\d+)", x["out"])
                    if m:
                        return int(m.group(1))
    return None


def f(x, n=2):
    return "-" if x is None else (f"{x:.{n}f}" if isinstance(x, float) else str(x))


print("### Seeding by chat saves (8 writers)\n")
print("| segment | saves | writing s | saves per s | queued when writing stopped | drain s | jobs per s while draining | missing | leaks | database MB |")
print("|---|---|---|---|---|---|---|---|---|---|")
for p in sorted(glob.glob(os.path.join(here, "results/0145-seed-*.jsonl"))):
    rs = recs(p)
    prog = [r for r in rs if r.get("event") == "seed_progress"]
    for r in rs:
        if r.get("event") == "seed":
            q = prog[-1]["queue"] if prog else ""
            m = re.findall(r"=(\d+)", q or "")
            queued = sum(int(x) for x in m)
            d = r.get("queue_drain_s")
            v = r.get("verify", {})
            print(f"| {os.path.basename(p)[10:-6]} | {r['seeded']} | {r['secs']} | {r['per_s']} | {queued} | {f(d,0)} | {f(queued / d, 1) if d else '-'} | {v.get('missing')} | {v.get('leaks')} | {r.get('db_mb')} |")

for p in sorted(glob.glob(os.path.join(here, "results/0145-measure-*.jsonl")), key=lambda s: int(re.search(r"-(\d+)\.jsonl", s).group(1))):
    rs = recs(p)
    n = sources(rs)
    print(f"\n### {os.path.basename(p)}: {n} Source nodes (saves) when the row began\n")
    print("| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |")
    print("|---|---|---|---|---|---|---|---|---|---|---|")
    for r in rs:
        if r.get("workload") == "write_chat" and r.get("event") == "level":
            o = r["ops"]
            ack = o["capture_save"]["ok"]
            qa = r.get("jobs_after_load") or ""
            queued = sum(int(x) for x in re.findall(r"=(\d+)", qa))
            d = (r.get("queue_wait") or {}).get("queued0_s")
            a = r.get("ack_to_readable") or {}
            v = r.get("verify", {})
            print(f"| {r['clients']} | {o['capture_save']['per_s']} ({ack}) | {o['capture_save']['p50']} | {o['write_chat']['p50']} / {o['write_chat']['p95']} | {list((r.get('work_values') or {}).keys())} | {f(d,0)} ({queued}) | {f(queued / d, 1) if d and queued else '-'} | {a.get('p50_s')} / {a.get('p95_s')} ({a.get('sampled')}, {a.get('over_60s')}) | {f(r['pg_xacts'] / ack, 0)} | {r.get('loadavg_before')} | {v.get('missing')} / {v.get('leaks')} |")
    print("\n| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |")
    print("|---|---|---|---|---|---|---|")
    for r in rs:
        if r.get("workload") in ("search", "open", "ask") and r.get("event") == "level":
            o = r["ops"][r["workload"]]
            print(f"| {r['workload']} {r['clients']} | {o['per_s']} | {o['p50']} / {o['p95']} | {f(r['pg_xacts'] / (o['per_s'] * r['secs']), 0)} | {r.get('server_cpu_avg_pct')} | {r.get('server_rss_max_mb')} | {r.get('loadavg_before')} |")
    for r in rs:
        if r.get("event") == "branch_ops":
            print("\nbranch ops (diff s, merge s): " + ", ".join(f"{x.get('diff_s')} / {x.get('merge_s')}" for x in r.get("rounds", [])))
