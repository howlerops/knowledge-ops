#!/usr/bin/env python3
"""Spike 0154: one line per held-backlog row (the 0153 row at one lane), from what spikes/0154-job-time/run_row.sh keeps for a row.

    python3 -I rows154.py DIR NAME [NAME ...]        DIR holds NAME.jsonl, NAME.server.log.gz, NAME.commits.txt, NAME.xacts.txt, stub-NAME.txt, acct-NAME.jsonl

Prints time to empty, jobs and saves a second, CPU of server and Postgres over the drain, head-moved reruns, the read-back (missing, leaks), the planted
pairs, the commits by message made by the worker (those with a system or ingest cause), and, when the accounting file exists, statements a save."""
import collections
import gzip
import json
import os
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")
WORKER_MSG = ("extract knowledge", "build pack", "build packs", "recompute claim beliefs", "mark sources ingested", "summarise chat thread", "record conflict",
              "delete empty pack", "detect", "conflict", "sweep")


def level(path):
    for l in open(path):
        d = json.loads(l)
        if d.get("event") == "level" and d.get("workload") == "write_save":
            return d
    return None


def row(dirname, name):
    f = os.path.join(dirname, name + ".jsonl")
    lv = level(f)
    if lv is None:
        return {"name": name, "error": "no level record"}
    qw, dc, ro, v = lv["queue_wait"], lv["drain_cpu"], lv["pair_readout"], lv["verify"]
    tr = qw["trace"]
    backlog = tr[0][1] + tr[0][2]
    empty = qw.get("idle_s") or 0
    saves = lv["new_acked"]
    r = {"name": name, "backlog_jobs": backlog, "saves": saves, "empty_s": empty, "jobs_s": backlog / empty if empty else None, "saves_s": saves / empty if empty else None,
         "server_cores": dc["server_s"] / dc["wall_s"], "pg_cores": dc["pg_s"] / dc["wall_s"], "server_cpu_s": dc["server_s"], "pg_cpu_s": dc["pg_s"], "drain_wall_s": dc["wall_s"],
         "missing": v["missing"], "checked": v["acked_chat"], "leaks": v["leaks"], "pairs_exactly_one": ro["pairs_exactly_one_conflict_of_two"], "pairs": ro["pairs"],
         "conflict_nodes": ro["conflict_nodes_total"], "dup": ro["duplicates"], "backlog_by_kind": lv.get("backlog_by_kind")}
    lg = os.path.join(dirname, name + ".server.log.gz")
    c = collections.Counter()
    if os.path.exists(lg):
        for line in gzip.open(lg, "rt", errors="replace"):
            line = ANSI.sub("", line)
            if "head moved: running the job again" in line:
                c["head_moved_reruns"] += 1
            elif "ingest finished" in line:
                c["groups"] += 1
            elif "job dead-lettered" in line:
                c["dead"] += 1
            elif "job failed" in line:
                c["failed"] += 1
            elif "combined ingest failed" in line:
                c["combined_failed"] += 1
    r.update(c)
    cm = os.path.join(dirname, name + ".commits.txt")
    if os.path.exists(cm):
        msgs = {}
        for line in open(cm):
            p = [x.strip() for x in line.rsplit(" | ", 2)]
            if len(p) == 3:
                msgs[(p[0], p[1])] = int(p[2])
        r["commits_by_message"] = {k[0]: n for k, n in msgs.items()}
        r["worker_commits"] = sum(n for (m, cause), n in msgs.items() if m.startswith(WORKER_MSG))
        r["worker_commits_per_save"] = r["worker_commits"] / saves
    xs = os.path.join(dirname, name + ".xacts.txt")
    if os.path.exists(xs):
        r["xacts"] = open(xs).read().strip()
    st = os.path.join(dirname, "stub-" + name + ".txt")
    if os.path.exists(st):
        samples = []
        for line in open(st):
            try:
                t, js = line.split(" ", 1)
                samples.append((float(t), json.loads(js)))
            except Exception:
                pass
        if samples:
            r["stub_last"] = {"calls": samples[-1][1].get("calls"), "busy_s": samples[-1][1].get("busy_s")}
    return r


if __name__ == "__main__":
    out = [row(sys.argv[1], n) for n in sys.argv[2:]]
    print(json.dumps(out, indent=1))
