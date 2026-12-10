#!/usr/bin/env python3
"""Spec 0122 report tables (same tables as tables112.py, plus branch_ops, sql, second_server events and database sizes) from results jsonl files: python3 -I tables122.py results.jsonl [...]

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
    print(f"| {r['session']} | {r.get('server_kind')} | {st.get('storage', '?')} | {json.dumps(st.get('env_set') or {}, separators=(',', ':'))} | {r['workload']}{' (split over 2 servers)' if r.get('split') else ''} | {r['clients']} | "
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
print("| session | target | mode | seeded | secs | rec/s | RSS MB | database MB | queue drain s | missing | leaks | loadavg |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("event") == "seed":
        v = r["verify"]
        print(f"| {r['session']} | {r['target']} | {r.get('mode', 'chat')} | {r['seeded']} | {r['secs']} | {r['per_s']} | {r['rss_mb']} | "
              f"{r.get('db_mb', '-')} | "
              f"{r['queue_drain_s']} | {v['missing']} | {v['leaks']} | {r.get('loadavg')} |")
print()
print("### Seed progress (every report)")
print("| session | records | secs | RSS MB | cpu s | database MB | queue | loadavg | free GB |")
print("|---|---|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("event") == "seed_progress":
        print(f"| {r['session']} | {r['records']} | {r['secs']} | {r['rss_mb']} | {r.get('cpu_s')} | {r.get('db_mb', '-')} | "
              f"{r.get('queue')} | {r.get('loadavg')} | {r.get('free_gb')} |")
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

print()
print("### Second server rows (cpu seconds used during the level by each process)")
for r in rows:
    if r.get("event") == "level" and r.get("split"):
        print(f"- {r['session']}: cpu_s_delta {r.get('cpu_s_delta')}, rss server 2 {r.get('rss2_mb')} MB, server 1 max {r.get('server_rss_max_mb')} MB")
    if r.get("event") == "second_server":
        print(f"- {r['session']}: second_server " + json.dumps({k: v for k, v in r.items() if k not in ("event", "session", "server_kind", "pg", "build")}))
print()
print("### Branch operations (ontology proposal, branch list, diff, merge; seconds)")
print("| session | records | round | propose | list branches | diff | merge | statuses (propose/list/diff/merge) |")
print("|---|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("event") == "branch_ops":
        for i, d in enumerate(r["rounds"]):
            print(f"| {r['session']} | {r['seed']} | {i + 1} | {d.get('propose_s')} | {d.get('list_branches_s')} | {d.get('diff_s')} | {d.get('merge_s')} | "
                  f"{d.get('propose_status')}/{d.get('list_branches_status')}/{d.get('diff_status')}/{d.get('merge_status')} |")
print()
print("### SQL probes (the store's own queries, EXPLAIN ANALYZE at the size reached)")
for r in rows:
    if r.get("event") == "sql":
        print(f"\n{r['session']} at {r['seed']} records:")
        for x in r["results"]:
            tail = [l for l in x["out"].splitlines() if "Execution Time" in l or "Planning Time" in l]
            print(f"- {x['name']}: {x['secs']} s wall; " + ("; ".join(t.strip() for t in tail) if tail else x["out"].replace(chr(10), " | ")[:300]))
print()
print("### Database size at snapshots (MB; relations are table + TOAST + indexes)")
for r in rows:
    if r.get("event") == "snapshot" and r.get("db_mb") is not None:
        print(f"- {r['session']} at {r['seed']}: database {r['db_mb']} MB, RSS {r['rss_mb']} MB, free {r['free_gb']} GB, rows {r.get('rows')}, relations {r.get('relations_mb')}")
print()
print("### Privacy read-back (every verify of every row: acknowledged writes read back as their author or admin, as a second person, broad searches by five people)")
nver = nacked = nleak = nmiss = 0
bad = []
for r in rows:
    v = r.get("verify")
    if isinstance(v, dict) and "leaks" in v:
        nver += 1
        nacked += v.get("acked_chat", 0) + v.get("acked_files", 0) + v.get("acked_interviews", 0)
        nleak += v["leaks"]
        nmiss += v.get("missing", 0)
        if v["leaks"]:
            bad.append(r["session"])
print(f"- read-backs: {nver}, acknowledged writes read back: {nacked}, leaks: {nleak}, missing: {nmiss}" + (f", sessions with a leak: {sorted(set(bad))}" if bad else ""))
