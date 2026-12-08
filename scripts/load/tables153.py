#!/usr/bin/env python3
"""Prints the lane rows of spike 0153: python3 -I tables153.py results/0153-row-L*.jsonl  (server logs: results/0153-logs/row-L<n>*.server.log.gz)."""
import gzip
import json
import os
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")


def log_tally(path, lo="00:00:00", hi="99:99:99"):
    c = {"head_moved_retries": 0, "job_failed": 0, "dead_lettered": 0, "head_moved_gave_up": 0, "combined_failed": 0, "pool_timeouts": 0, "other_warn": 0, "ingest_finished": 0}
    if not os.path.exists(path):
        return c
    for line in gzip.open(path, "rt", errors="replace"):
        line = ANSI.sub("", line)
        m = re.match(r"\d{4}-\d\d-\d\dT(\d\d:\d\d:\d\d)", line)
        if m and not (lo < m.group(1) <= hi):
            continue
        if "ingest finished" in line:
            c["ingest_finished"] += 1
        elif "head moved: running the job again" in line:
            c["head_moved_retries"] += 1
        elif "job dead-lettered" in line:
            c["dead_lettered"] += 1
        elif "job failed" in line:
            c["job_failed"] += 1
        elif "head moved again and again" in line:
            c["head_moved_gave_up"] += 1
        elif "combined ingest failed" in line:
            c["combined_failed"] += 1
        elif "pool timed out" in line or "time to acquire" in line:
            c["pool_timeouts"] += 1
    return c


def row(path):
    lanes = re.search(r"-L(\d+)", path).group(1)
    tag = os.path.basename(path)[len("0153-"):-len(".jsonl")]
    lvs, snap = [], None
    for l in open(path):
        d = json.loads(l)
        if d.get("event") == "level":
            lvs.append(d)
        if d.get("event") == "snapshot":
            snap = d
    if not lvs:
        print(tag, "no level record")
        return
    prev = "00:00:00"
    for i, lv in enumerate(lvs):
        one(tag + ("/" + lv["workload"] if len(lvs) > 1 else ""), lv, snap, path, prev)
        prev = lv["t"]


def one(tag, lv, snap, path, prev):
    qw, dc = lv["queue_wait"], lv["drain_cpu"]
    tr = qw["trace"]
    left0 = tr[0][1] + tr[0][2]
    drain_rows_s = left0 / max(qw.get("idle_s", 0) or 0, 0.5)
    lg = log_tally(path.replace("results/0153-", "results/0153-logs/").replace(".jsonl", ".server.log.gz"), prev, lv["t"])
    ro = lv["pair_readout"]
    v = lv["verify"]
    atr = lv.get("ack_to_readable", {})
    print(f"{tag:8} saves/s {lv['ops']['capture_save']['per_s']:5.1f}  chat saves acked {lv['work_values'].get('chat:accepted', 0)}+{lv['new_acked'] - lv['work_values'].get('chat:accepted', 0)}  "
          f"queue at load end {lv['jobs_after_load']}  empty after {qw.get('idle_s')} s  drain {drain_rows_s:4.1f} jobs/s  "
          f"server {dc['server_s'] / max(dc['wall_s'], 0.1):.2f} cores pg {dc['pg_s'] / max(dc['wall_s'], 0.1):.2f} cores (drain {dc['wall_s']} s)  load: pg {lv.get('pg_cpu_pct')}% ")
    print(f"         log: {lg}  verify missing {v['missing']} leaks {v['leaks']} of {v['acked_chat']}  readable p50/p95/max {atr.get('p50_s')}/{atr.get('p95_s')}/{atr.get('max_s')}  jobs at end {snap and snap.get('jobs')}")
    print(f"         pairs {ro['pairs_exactly_one_conflict_of_two']}/{ro['pairs']} exactly one conflict of two claims; wrong {ro['pairs_wrong_n']} {ro['pairs_wrong'][:3]}; conflicts {ro['conflict_nodes_total']} {ro['conflict_status']} other {ro['conflicts_naming_no_pair']}; {ro['duplicates']}")


for p in sorted(sys.argv[1:]):
    row(p)
