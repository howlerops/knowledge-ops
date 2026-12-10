#!/usr/bin/env python3
"""Turns results.jsonl (from run_matrix.py) into the markdown tables of the report."""
import json
import sys

rows = [json.loads(l) for l in open(sys.argv[1])]
print("| session | build | server | workload | clients | model s | ok/s (main op) | p50 s | p95 s | p99 s | errors | srv CPU % avg (max) | srv RSS MB | gen CPU % | loop lag p99 ms | queue max | dead-lettered | lost / acked |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
MAIN = {"search": "search", "open": "open", "list_files": "list_files", "ask": "ask", "write_chat": "write_chat",
        "write_file": "write_file", "write_feedback": "write_feedback", "write_interview": "write_interview"}
for r in rows:
    if r.get("event") != "level":
        continue
    ops = r["ops"]
    key = MAIN.get(r["workload"])
    if key is None:  # mix: total of all main ops
        ok = sum(v["ok"] for k, v in ops.items() if k in MAIN.values())
        per_s = round(ok / r["secs"], 1)
        p50 = p95 = p99 = "-"
        errs = {}
        for k, v in ops.items():
            for e, n in v["errors"].items():
                errs[f"{k}:{e}"] = n
    else:
        o = ops.get(key, {"per_s": 0, "p50": "-", "p95": "-", "p99": "-", "errors": {}})
        per_s, p50, p95, p99 = o["per_s"], o["p50"], o["p95"], o["p99"]
        errs = {}
        for k, v in ops.items():
            for e, n in v["errors"].items():
                errs[f"{k}:{e}"] = n
    v = r.get("verify")
    vf = r.get("verify_final")
    lost = "-"
    if v:
        acked = v['acked_chat'] + v['acked_files'] + v['acked_interviews'] + v['feedback_turns']
        lost = f"{v['missing']} / {acked}"
    dead = r["log"].get("job_dead_lettered", 0) + (r.get("log_after") or {}).get("job_dead_lettered", 0)
    print(f"| {r['session']} | {r['build']} | {r['server_kind']}{'+pg' if r['pg'] else ''} | {r['workload']} | {r['clients']} | {r['model_latency_s']} | "
          f"{per_s} | {p50} | {p95} | {p99} | {json.dumps(errs) if errs else '-'} | {r.get('server_cpu_avg_pct')} ({r.get('server_cpu_max_pct')}) | "
          f"{r.get('server_rss_max_mb')} | {r['gen_cpu_pct']} | {r['loop_lag_p99_ms']} | {r.get('queue_depth_max')} | {dead} | {lost} |")
