#!/usr/bin/env python3
"""Spec 0095 report tables from results-*.jsonl: python3 -I tables95.py results.jsonl [...]"""
import json
import sys

rows = [json.loads(l) for f in sys.argv[1:] for l in open(f)]


def main_op(r):
    o = r["ops"]
    key = {"search": "search", "open": "open", "list_files": "list_files", "ask": "ask", "write_chat": "write_chat",
           "write_file": "write_file", "write_feedback": "write_feedback", "write_interview": "write_interview",
           "write_interview_long": "write_interview_long", "write_bulk": "write_bulk"}.get(r["workload"])
    return o.get(key, {"ok": 0, "per_s": 0, "p50": "-", "p95": "-", "p99": "-", "errors": {}}) if key else None


print("### Levels")
print("| session | workload | clients | records | ok/s | p50 s | p99 s | errors | srv CPU % | threads >10% | RSS MB | loadavg before |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("event") != "level":
        continue
    m = main_op(r)
    if m is None:
        ok = sum(v["ok"] for v in r["ops"].values())
        per_s, p50, p99 = round(ok / r["secs"], 1), "-", "-"
    else:
        per_s, p50, p99 = m["per_s"], m["p50"], m["p99"]
    errs = {f"{k}:{e}": n for k, v in r["ops"].items() for e, n in v["errors"].items()}
    print(f"| {r['session']} | {r['workload']} | {r['clients']} | {r.get('seed')} | {per_s} | {p50} | {p99} | "
          f"{json.dumps(errs) if errs else '-'} | {r.get('server_cpu_avg_pct')} | {r.get('threads_over_10pct')}/{r.get('threads_total')} | "
          f"{r.get('server_rss_max_mb')} | {r['loadavg_before']} |")
print()
print("### Seeding")
print("| session | target | mode | seeded | secs | rec/s | RSS MB after | queue drain s | missing | leaks |")
print("|---|---|---|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("event") == "seed":
        v = r["verify"]
        print(f"| {r['session']} | {r['target']} | {r.get('mode', 'chat')} | {r['seeded']} | {r['secs']} | {r['per_s']} | "
              f"{r['rss_mb']} | {r['queue_drain_s']} | {v['missing']} | {v['leaks']} |")
