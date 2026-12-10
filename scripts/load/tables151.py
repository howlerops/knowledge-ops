#!/usr/bin/env python3
"""Spec 0151: prints the rows of `results/0151-measure-*.jsonl` (and `0151-seed-*.jsonl`) as markdown, nothing typed by hand (adds 16 and 32 writers, the chat ask and save halves of a row, save-only rows, server CPU).
    python3 -I tables151.py            # from the results directory next to this file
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
for p in sorted(glob.glob(os.path.join(here, "results/0151-seed-*.jsonl"))):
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

for p in sorted(glob.glob(os.path.join(here, "results/0151-measure-*.jsonl")), key=lambda s: int(re.search(r"-(\d+)\.jsonl", s).group(1))):
    rs = recs(p)
    n = sources(rs)
    print(f"\n### {os.path.basename(p)}: {n} Source nodes (saves) when the row began\n")
    print("| row | writers | acked per s (n) | save p50 / p95 s | chat ask (the first half of a row) per s, p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | server cpu avg % / threads over 10% | runnable-wait s of 20 | load before | read-back missing / leaks |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for r in rs:
        if r.get("workload") in ("write_chat", "write_save") and r.get("event") == "level":
            o = r["ops"]
            ack = o["capture_save"]["ok"]
            qa = r.get("jobs_after_load") or ""
            queued = sum(int(x) for x in re.findall(r"=(\d+)", qa))
            d = (r.get("queue_wait") or {}).get("queued0_s")
            a = r.get("ack_to_readable") or {}
            v = r.get("verify", {})
            ca = o.get("chat_ask") or {}
            sc = r.get("server_sched") or {}
            print(f"| {r['workload']} | {r['clients']} | {o['capture_save']['per_s']} ({ack}) | {o['capture_save']['p50']} / {o['capture_save']['p95']} | {ca.get('per_s', '-')}, {ca.get('p50', '-')} / {ca.get('p95', '-')} | {list((r.get('work_values') or {}).items())} | {f(d,0)} ({queued}) | {f(queued / d, 1) if d and queued else '-'} | {a.get('p50_s')} / {a.get('p95_s')} ({a.get('sampled')}, {a.get('over_60s')}) | {f(r['pg_xacts'] / ack, 0)} | {r.get('server_cpu_avg_pct')} / {r.get('threads_over_10pct')} | {sc.get('runnable_waiting_s')} | {r.get('loadavg_before')} | {v.get('missing')} / {v.get('leaks')} |")
    print("\n| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |")
    print("|---|---|---|---|---|---|---|")
    for r in rs:
        if r.get("workload") in ("search", "open", "ask") and r.get("event") == "level":
            o = r["ops"][r["workload"]]
            print(f"| {r['workload']} {r['clients']} | {o['per_s']} | {o['p50']} / {o['p95']} | {f(r['pg_xacts'] / (o['per_s'] * r['secs']), 0)} | {r.get('server_cpu_avg_pct')} | {r.get('server_rss_max_mb')} | {r.get('loadavg_before')} |")
    for r in rs:
        if r.get("event") == "branch_ops":
            print("\nbranch ops (diff s, merge s): " + ", ".join(f"{x.get('diff_s')} / {x.get('merge_s')}" for x in r.get("rounds", [])))

# ---- spec 0151: the by-property plans, memory and size, per segment
print("\n### By-property statement: buffers and execution time at each size (EXPLAIN (ANALYZE, BUFFERS) from psql; `old` = the 0133 hand-written statement used in 0147, `now` = the text the server runs after spec 0149, custom plan or forced generic plan)\n")
print("| segment (Source nodes) | which | subject | rows from the candidate scan (CTE `cand`) | shared buffers (top node) | planning ms | execution ms | top plan nodes |")
print("|---|---|---|---|---|---|---|---|")
for p in sorted(glob.glob(os.path.join(here, "results/0151-measure-*.jsonl")) + glob.glob(os.path.join(here, "results/0151-check-*.jsonl")), key=lambda s: int(re.search(r"-(\d+)\.jsonl", s).group(1))):
    rs = recs(p)
    n = sources(rs)
    for r in rs:
        if r.get("event") != "sql":
            continue
        for x in r["results"]:
            nm = x["name"]
            if not (nm.startswith("nodes_by_prop: EXPLAIN") or nm.startswith("nodes_by_prop: same") or nm.startswith("by_prop NOW")):
                continue
            out = x["out"]
            b = re.search(r"Buffers: shared hit=(\d+)(?: read=(\d+))?", out)
            ex = re.search(r"Execution Time: ([\d.]+)", out)
            pl = re.search(r"Planning Time: ([\d.]+)", out)
            cand = re.search(r"CTE cand\s+->\s+(?:Bitmap Heap Scan|Index Scan|Seq Scan)[^\n]*\(actual rows=(\d+)", out)
            nodes = []
            for m in re.finditer(r"->\s+([A-Z][A-Za-z ]+?)(?: using| on|  \()", out):
                nodes.append(m.group(1).strip())
            which = ("old, " if nm.startswith("nodes_by_prop") else "now, ") + ("generic" if "generic" in nm else "custom")
            subj = "most claimed" if ("most claimed" in nm) else "arbitrary"
            print(f"| {os.path.basename(p)[5:-6]} ({n}) | {which} | {subj} | {cand.group(1) if cand else '-'} | {b.group(1) if b else '-'}{'+' + b.group(2) + ' read' if b and b.group(2) else ''} | {pl.group(1) if pl else '-'} | {ex.group(1) if ex else '-'} | {', '.join(dict.fromkeys(nodes))[:110]} |")

print("\n### Snapshots (memory, size, queue)\n")
print("| segment | when | server RSS MB | database MB | free GB | queue |")
print("|---|---|---|---|---|---|")
for p in sorted(glob.glob(os.path.join(here, "results/0151-measure-*.jsonl")), key=lambda s: int(re.search(r"-(\d+)\.jsonl", s).group(1))):
    for r in recs(p):
        if r.get("event") == "snapshot":
            print(f"| {os.path.basename(p)[5:-6]} | {r['t']} | {r['rss_mb']} | {r.get('db_mb')} | {r['free_gb']} | {r.get('jobs')} |")
