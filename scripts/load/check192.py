#!/usr/bin/env python3
"""Spec 0192 step 4: the end-of-row correctness read of one row, from the harness database as the row left it (run before the next restore) and the row's level record.

    python3 -I check192.py DBNAME ROW.jsonl

Prints one JSON object: jobs by state (and by kind for dead / failed ones), jobs still queued or leased other than pack refreshes, the pack refreshes still in the table (state, attempts,
seconds from now to not_before, last_error text up to 80 chars), refreshes that were put back (`requeue` events of the lease log) and whether the same job was leased again or deleted
afterwards (a requeue with neither is a back-off without a successor), the harness's own read-back (missing, leaks, acknowledged) and the probe's readable lag. No text of any record and no
connection string is read or printed."""
import json
import subprocess
import sys

PG = ["psql", "-h", "127.0.0.1", "-p", "55432", "-U", "ko", "-Atq", "-F", "|"]


def q(db, sql):
    r = subprocess.run(PG + ["-d", db, "-c", sql], capture_output=True, text=True)
    if r.returncode:
        return [["ERR", r.stderr[:200]]]
    return [l.split("|") for l in r.stdout.splitlines() if l]


def main(db, rowfile):
    out = {}
    out["jobs_by_state"] = {r[0]: int(r[1]) for r in q(db, "select state, count(*) from jobs group by 1")}
    out["dead_or_failed"] = [{"kind": r[0], "state": r[1], "attempts": int(r[2]), "err": r[3][:80]} for r in q(
        db, "select coalesce(kind,'?'), state, attempts, coalesce(last_error,'') from jobs where state='dead' or last_error is not null limit 20")]
    out["non_refresh_unfinished"] = int(q(db, "select count(*) from jobs where coalesce(kind,'') not like 'pack_refresh%' and state in ('queued','leased')")[0][0])
    out["refresh_in_table"] = [{"kind": r[0], "state": r[1], "attempts": int(r[2]), "to_not_before_s": float(r[3]) if r[3] else None, "err": r[4][:80]} for r in q(
        db, "select coalesce(kind,'?'), state, attempts, round(extract(epoch from not_before - now())::numeric,1), coalesce(last_error,'') from jobs where kind like 'pack_refresh%'")]
    ev = q(db, "select ev, extract(epoch from at), id, coalesce(kind,'?'), attempts from spike_joblog where kind like 'pack_refresh%' order by n")
    by = {}
    for e, t, i, k, a in ev:
        by.setdefault(i, []).append((e, float(t), int(a)))
    requeues = 0
    no_successor = 0
    for i, es in by.items():
        for n, (e, t, a) in enumerate(es):
            if e == "requeue":
                requeues += 1
                if not any(x[0] in ("lease", "done") for x in es[n + 1:]) and not any(r["state"] == "queued" for r in out["refresh_in_table"]):
                    no_successor += 1
    out["refresh_jobs_seen"] = len(by)
    out["refresh_requeues"] = requeues
    out["refresh_requeue_without_successor"] = no_successor
    out["refresh_requeued_jobs_that_ended_done"] = sum(1 for es in by.values() if any(e[0] == "requeue" for e in es) and es[-1][0] == "done")
    lv = None
    ver = None
    for l in open(rowfile):
        d = json.loads(l)
        if d.get("event") == "level":
            lv = d
        if d.get("event") == "verify":
            ver = d
    if ver:
        v = ver["verify"]
        out["verify"] = {k: v.get(k) for k in ("acked_chat", "missing", "leaks", "confidential_acked", "secs")}
        out["verify_queue_wait"] = ver.get("queue_wait")
    if lv and lv.get("verify") and not ver:
        v = lv["verify"]
        out["verify"] = {k: v.get(k) for k in ("acked_chat", "missing", "leaks", "confidential_acked", "secs")}
        out["verify_queue_wait"] = lv.get("queue_wait")
    if lv:
        out["ack_to_readable"] = lv.get("ack_to_readable")
        out["jobs_after_wait"] = lv.get("jobs_after_wait")
        out["new_acked"] = lv.get("new_acked")
        if lv.get("erase"):
            e = lv["erase"]
            out["erase_call"] = {k: e.get(k) for k in ("status", "secs", "n_tokens_before", "resp")}
    print(json.dumps(out))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
