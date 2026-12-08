#!/usr/bin/env python3
"""Spike 0163: the live rows (the 0151 rows at 10,000 records) from what spikes/0163-load/run_row.sh keeps for a row.

    python3 -I table163.py DIR NAME [NAME ...]      DIR holds NAME.jsonl, NAME.server.log.gz, NAME.commits.txt, NAME.xacts.txt

For each level record: accepted saves a second, save p50 / p95, the chat ask half of a row, read operations p50 / p95, SQL transactions per request, server cores,
the time for the queue to empty after the load (`queued0_s`), the read-back, and the counts in the server log (head-moved reruns, "head moved again and again",
"summary failed", failed and dead jobs, slow pool acquires)."""
import collections
import gzip
import json
import os
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")


def recs(path):
    out = []
    for line in open(path):
        try:
            out.append(json.loads(line, strict=False))
        except ValueError:
            pass
    return out


def log_counts(path):
    c = collections.Counter()
    if not os.path.exists(path):
        return c
    for line in gzip.open(path, "rt", errors="replace"):
        line = ANSI.sub("", line)
        if "head moved: running the job again" in line:
            c["head_moved_reruns"] += 1
        elif "head moved again and again" in line:
            c["head_moved_again_and_again"] += 1
        elif "summary failed" in line:
            c["summary_failed"] += 1
            m = re.search(r"error_kind=(\w+)", line)
            if m:
                c["summary_failed:" + m.group(1)] += 1
        elif "job dead-lettered" in line:
            c["dead"] += 1
        elif "job failed" in line:
            c["job_failed"] += 1
        elif "time to acquire" in line:
            c["slow_acquire"] += 1
        elif "ingest finished" in line:
            c["ingest_groups"] += 1
    return c


def f(x, n=2):
    return "-" if x is None else (f"{x:.{n}f}" if isinstance(x, float) else str(x))


if __name__ == "__main__":
    d = sys.argv[1]
    print("| row | clients | ok a second (n) | p50 / p95 s | chat ask half: a second, p50 / p95 s | SQL xacts a request | server CPU % | claims stored after load s / packs fresh s (jobs queued at the end of the load) | missing / leaks | worker jobs a second |")
    print("|---|---|---|---|---|---|---|---|---|---|")
    logs = {}
    for n in sys.argv[2:]:
        rs = recs(os.path.join(d, n + ".jsonl"))
        logs[n] = log_counts(os.path.join(d, n + ".server.log.gz"))
        for r in rs:
            if r.get("event") != "level" or r.get("workload") not in ("search", "open", "ask", "write_chat", "write_save"):
                continue
            o = r["ops"]
            key = "capture_save" if r["workload"].startswith("write") else r["workload"]
            if key not in o:
                continue
            m = o[key]
            ca = o.get("chat_ask") or {}
            qa = r.get("jobs_after_load") or ""
            queued = sum(int(x) for x in re.findall(r"=(\d+)", qa))
            qw = r.get("queue_wait") or {}
            e = qw.get("claims_s") if qw.get("claims_s") is not None else qw.get("queued0_s")  # spec 0166: claims_s = every ingest and Remember job done; idle_s = the last pack refresh done
            pk = qw.get("idle_s")
            v = r.get("verify") or {}
            tr = qw.get("trace") or []
            jobs = (tr[0][1] + tr[0][2]) if tr and len(tr[0]) >= 3 else None
            per = r["pg_xacts"] / (m["per_s"] * r["secs"]) if m.get("per_s") else None
            print(f"| {n}: {r['workload']} | {r['clients']} | {m['per_s']} ({m['ok']}) | {m['p50']} / {m['p95']} | "
                  f"{ca.get('per_s', '-')}, {ca.get('p50', '-')} / {ca.get('p95', '-')} | {f(per, 0)} | {r.get('server_cpu_avg_pct')} | "
                  f"{f(e, 1)} / {f(pk, 1)} ({queued or jobs or '-'}) | {v.get('missing', '-')} / {v.get('leaks', '-')} | {f((queued / e) if (e and queued) else None, 1)} |")
    print("\nserver log counts:")
    for n, c in logs.items():
        print(f"- {n}: " + ", ".join(f"{k} {v}" for k, v in sorted(c.items())))
