#!/usr/bin/env python3
"""Spike 0166: the kept sets (spec 0165) on a real store: by-subject reads and conflict status reads of each ingest group, from the logged row (pglog166.py's cutting into jobs).

    python3 -I kept166.py ACCT.jsonl PGLOG.gz

For each ingest group in order: sources, `Claim` by `subject` reads, `Conflict` by `claims` reads (the conflict status reads), `Pack` by `target` reads, `Claim` by `object` reads and all statements.
Then the first group, the later groups (mean, min, max), and the same for the first six groups. Statements are the database's, process-wide while the job runs (the harness probe was off)."""
import bisect
import collections
import json
import os
import re
import statistics
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import pglog166 as P  # noqa: E402


def main(acct, pglog):
    jobs = [json.loads(l) for l in open(acct) if l.strip()]
    jobs = [j for j in jobs if j["kind"] != "idle"]
    wins = sorted(((j["t_end"] - j["wall"], j["t_end"], i) for i, j in enumerate(jobs)))
    starts = [w[0] for w in wins]
    per = [collections.Counter() for _ in jobs]
    binds = {}
    for r in P.records(pglog):
        m = P.DUR.match(r["text"]) if r["level"] == "LOG" else None
        if m and m.group(2) == "bind":
            binds[r["pid"]] = r["detail"]
            continue
        if not m or m.group(2) not in ("execute", "statement"):
            continue
        det = r["detail"]
        if m.group(2) == "execute":
            det = binds.pop(r["pid"], "")
        k = bisect.bisect_right(starts, r["t"]) - 1
        if k < 0 or r["t"] > wins[k][1]:
            continue
        i = wins[k][2]
        sql = P.norm(m.group(4))
        key = P.key_of(sql, det)
        c = per[i]
        c["all"] += 1
        if key.startswith("by_prop") and "ty=Claim key=subject" in key:
            c["claim_by_subject"] += 1
        elif key.startswith("by_prop") and "ty=Claim key=object" in key:
            c["claim_by_object"] += 1
        elif key.startswith("by_prop") and "ty=Conflict key=claims" in key:
            c["conflict_by_claims"] += 1
        elif key.startswith("by_prop") and "ty=Conflict key=status" in key:
            c["conflict_by_status"] += 1
        elif key.startswith("by_prop") and "ty=Pack key=target" in key:
            c["pack_by_target"] += 1
        elif key.startswith("by_prop"):
            c["by_prop_other:" + key] += 1
    order = sorted((i for i, j in enumerate(jobs)), key=lambda i: jobs[i]["t_end"])
    for kind in sorted({j["kind"] for j in jobs}):
        idx = [i for i in order if jobs[i]["kind"] == kind]
        print(f"## {kind}: {len(idx)} jobs")
        cols = ["claim_by_subject", "conflict_by_claims", "conflict_by_status", "pack_by_target", "claim_by_object", "all"]
        if kind == "ingest":
            print("group sources " + " ".join(f"{c:>20}" for c in cols))
            for n, i in enumerate(idx[:8], 1):
                print(f"{n:5d} {jobs[i]['sources']:7d} " + " ".join(f"{per[i][c]:20d}" for c in cols))
        def agg(sel, label):
            if not sel:
                return
            print(f"  {label}: " + ", ".join(f"{c} {statistics.mean(per[i][c] for i in sel):.1f} (min {min(per[i][c] for i in sel)}, max {max(per[i][c] for i in sel)})" for c in cols) + f"; sources a group {statistics.mean(jobs[i]['sources'] for i in sel):.1f}")
        agg(idx[:1], "first group")
        agg(idx[1:], "later groups (2..n)")
        agg(idx[:6], "first six groups")
        agg(idx[6:], "groups 7..n")
    other = collections.Counter()
    for c in per:
        for k, v in c.items():
            if k.startswith("by_prop_other:"):
                other[k] += v
    print("other by-property statements (total):", dict(other.most_common(6)))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
