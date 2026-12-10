#!/usr/bin/env python3
"""Spec 0112 report tables from results jsonl files: python3 -I tables112.py results.jsonl [...]

Prints: write levels (acknowledged, lost, errors by kind, jobs waiting, drain, ack-to-readable,
work values, model calls), seed stages (records, rate, RSS, bucket), read levels (p50/p95/p99),
restart rows, and the guards that fired."""
import json
import sys

rows = [json.loads(l) for f in sys.argv[1:] for l in open(f) if l.strip()]
WRITE = {"write_chat": "write_chat", "write_file": "write_file", "write_interview": "write_interview",
         "write_feedback": "write_feedback", "write_interview_long": "write_interview_long"}
READ = {"search", "open", "list_files", "ask"}


def errs(r):
    e = {f"{k}:{x}": n for k, v in r["ops"].items() for x, n in v["errors"].items()}
    return json.dumps(e, separators=(",", ":")) if e else "-"


def calls(r):
    c = (r.get("stub") or {}).get("calls") or {}
    return ",".join(f"{k}={v}" for k, v in sorted(c.items())) or "-"


starts = {r["session"]: r for r in rows if r.get("event") == "start"}

print("### Write levels")
print("| session | server | store | env | workload | clients | acked | per s | p50 s | p95 s | errors | work | queued after load | queued0 s | idle s | ack to readable p50/p95/max s (n, >60 s) | missing | leaks | dead | load |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("event") != "level" or r["workload"] not in WRITE:
        continue
    st = starts.get(r["session"], {})
    o = r["ops"].get(WRITE[r["workload"]], {})
    q = r.get("queue_wait") or {}
    a = r.get("ack_to_readable") or {}
    v = r.get("verify") or {}
    lg = {**(r.get("log") or {}), **(r.get("log_after") or {})}
    dead = lg.get("job_dead_lettered_logged", 0) + lg.get("job_dead_lettered", 0)
    print(f"| {r['session']} | {r.get('server_kind')} | {st.get('storage', '?')} | {json.dumps(st.get('env_set') or {}, separators=(',', ':'))} | {r['workload']} | {r['clients']} | "
          f"{o.get('ok', 0)} | {o.get('per_s', 0)} | {o.get('p50', '-')} | {o.get('p95', '-')} | {errs(r)} | {json.dumps(r.get('work_values') or {}, separators=(',', ':'))} | "
          f"{r.get('jobs_after_load')} | {q.get('queued0_s', '-')} | {q.get('idle_s', '-')} | "
          f"{a.get('p50_s', '-')}/{a.get('p95_s', '-')}/{a.get('max_s', '-')} ({a.get('sampled', '-')}, {a.get('over_60s', '-')}) | "
          f"{v.get('missing', '-')} | {v.get('leaks', '-')} | {dead} | {r['loadavg_before']} |")
print()
print("Model calls by purpose during the level window:")
for r in rows:
    if r.get("event") == "level" and r["workload"] in WRITE:
        print(f"- {r['session']} {r['workload']} x{r['clients']}: {calls(r)}")
print()
print("### Seeding")
print("| session | target | mode | seeded | secs | rec/s | RSS MB | bucket objects | bucket MB | garage dir MB | queue drain s | missing | leaks | loadavg |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("event") == "seed":
        v = r["verify"]
        print(f"| {r['session']} | {r['target']} | {r.get('mode', 'chat')} | {r['seeded']} | {r['secs']} | {r['per_s']} | {r['rss_mb']} | "
              f"{r.get('bucket_objects', '-')} | {round(r['bucket_bytes'] / 1e6) if r.get('bucket_bytes') else '-'} | {r.get('garage_dir_mb', '-')} | "
              f"{r['queue_drain_s']} | {v['missing']} | {v['leaks']} | {r.get('loadavg')} |")
print()
print("### Seed progress (every report)")
print("| session | records | secs | RSS MB | cpu s | bucket objects | bucket MB | queue | loadavg | free GB |")
print("|---|---|---|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("event") == "seed_progress":
        print(f"| {r['session']} | {r['records']} | {r['secs']} | {r['rss_mb']} | {r.get('cpu_s')} | {r.get('bucket_objects', '-')} | "
              f"{round(r['bucket_bytes'] / 1e6) if r.get('bucket_bytes') else '-'} | {r.get('queue')} | {r.get('loadavg')} | {r.get('free_gb')} |")
print()
print("### Read and mixed levels")
print("| session | records | workload | clients | ok/s | p50 s | p95 s | p99 s | errors | srv CPU % | threads >10% | RSS MB | load |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("event") != "level" or r["workload"] in WRITE:
        continue
    o = r["ops"].get(r["workload"]) if r["workload"] in READ else None
    if o:
        cells = f"{o['per_s']} | {o['p50']} | {o['p95']} | {o['p99']}"
    else:
        ok = sum(v["ok"] for v in r["ops"].values())
        cells = f"{round(ok / r['secs'], 1)} (all ops) | - | - | -"
    print(f"| {r['session']} | {r.get('seed')} | {r['workload']} | {r['clients']} | {cells} | {errs(r)} | {r.get('server_cpu_avg_pct')} | "
          f"{r.get('threads_over_10pct')}/{r.get('threads_total')} | {r.get('server_rss_max_mb')} | {r['loadavg_before']} |")
mix = [r for r in rows if r.get("event") == "level" and r["workload"] == "mix"]
for r in mix:
    print(f"\nMixed {r['session']} ({r.get('seed')} records, {r['clients']} clients, {r['secs']} s):")
    print("| operation | ok/s | p50 s | p95 s | p99 s | errors |")
    print("|---|---|---|---|---|---|")
    for k, v in r["ops"].items():
        print(f"| {k} | {v['per_s']} | {v['p50']} | {v['p95']} | {v['p99']} | {json.dumps(v['errors']) if v['errors'] else '-'} |")
    print(f"missing {r.get('verify', {}).get('missing')}, leaks {r.get('verify', {}).get('leaks')}, queued after load {r.get('jobs_after_load')}, queue_wait {r.get('queue_wait')}, ack_to_readable {r.get('ack_to_readable')}, work {r.get('work_values')}")
print()
print("### Restarts")
for r in rows:
    if r.get("event") == "restart":
        print(f"- {r['session']}: " + json.dumps({k: v for k, v in r.items() if k not in ("event", "session", "server_kind", "pg", "build", "t")}))
print()
print("### Guards and other events")
for r in rows:
    if r.get("event") in ("rss_limit_exceeded", "disk_limit_exceeded", "stopped_low_disk", "server_did_not_start", "snapshot", "garage", "end"):
        print(f"- {r['session']}: " + json.dumps({k: v for k, v in r.items() if k not in ("session", "server_kind", "pg", "build")}))
