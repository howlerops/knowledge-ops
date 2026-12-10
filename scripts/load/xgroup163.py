#!/usr/bin/env python3
"""Spike 0163: do the by-property reads of one group repeat the reads of an earlier group (what spec 0161's kept set could answer)?

    python3 -I xgroup163.py ACCT.jsonl PGLOG.gz

From the same logged row pglog163.py reads. Cuts the Postgres log into jobs by the accounting file's time windows; for every by-property statement of an ingest
group (type, key, value) says whether the same (type, key, value) was read by an earlier ingest group of the row, and counts, by type and key, the reads, the
distinct values and the share a kept set from the previous groups could have answered. Also the by-property statements of a group by shape (narrow or wide)."""
import bisect
import collections
import json
import re
import sys
import os

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import pglog163 as P  # noqa: E402


def main(acct, pglog):
    jobs = [json.loads(l) for l in open(acct) if l.strip()]
    jobs = [j for j in jobs if j["kind"] != "idle"]
    wins = sorted(((j["t_end"] - j["wall"], j["t_end"], i) for i, j in enumerate(jobs)))
    starts = [w[0] for w in wins]
    binds = {}
    binds_ms = {}
    times = collections.defaultdict(list)  # job index -> ms inside Postgres of each by-property statement
    reads = collections.defaultdict(list)  # job index -> [(shape, ty, key, value)]
    for r in P.records(pglog):
        m = P.DUR.match(r["text"]) if r["level"] == "LOG" else None
        if m and m.group(2) == "bind":
            binds[r["pid"]] = r["detail"]
            binds_ms[r["pid"]] = float(m.group(1))
            continue
        if not m or m.group(2) not in ("execute", "statement"):
            continue
        det = r["detail"]
        if m.group(2) == "execute":
            det = binds.pop(r["pid"], "")
        sql = P.norm(m.group(4))
        if not sql.startswith("WITH cand AS MATERIALIZED"):
            continue
        k = bisect.bisect_right(starts, r["t"]) - 1
        if k < 0 or r["t"] > wins[k][1]:
            continue
        mt = re.search(r"\$2 = '([^']*)'", det)
        mk = re.search(r"\$5 = '(\{.*?\})'", det)
        shape = "wide" if "jsonb_build_object" in sql else "narrow"
        key = re.search(r'\{"(\w+)"', mk.group(1)).group(1) if mk else "?"
        ms = float(m.group(1)) + (binds_ms.pop(r["pid"], 0.0) if m.group(2) == "execute" else 0.0)
        times[wins[k][2]].append(ms)
        reads[wins[k][2]].append((shape, mt.group(1) if mt else "?", key, mk.group(1) if mk else ""))
    seen = set()
    st = collections.defaultdict(lambda: [0, 0, set()])  # (ty,key) -> reads, answerable from earlier groups, distinct
    shapes = collections.Counter()
    groups = 0
    per_group = []
    for i in sorted(reads, key=lambda i: jobs[i]["t_end"]):
        if jobs[i]["kind"] != "ingest":
            continue
        groups += 1
        n = a = 0
        batch = []
        for shape, ty, key, val in reads[i]:
            e = st[(ty, key)]
            e[0] += 1
            n += 1
            shapes[(shape, ty, key)] += 1
            if (ty, key, val) in seen:
                e[1] += 1
                a += 1
            e[2].add(val)
            batch.append((ty, key, val))
        seen.update(batch)
        per_group.append((n, a))
    order = [i for i in sorted(reads, key=lambda i: jobs[i]["t_end"]) if jobs[i]["kind"] == "ingest"]
    print("by-property statement, ms inside Postgres each (mean), by group in order (sources:ms): " + " ".join(f"{jobs[i]['sources']}:{sum(times[i]) / len(times[i]):.2f}" for i in order[:16]))
    print(f"ingest groups with by-property reads: {groups}")
    for (ty, key), (n, a, d) in sorted(st.items(), key=lambda kv: -kv[1][0]):
        print(f"  {ty} by {key}: {n / groups:.1f} reads a group, {len(d)} distinct values in the row, {a / groups:.1f} a group asked for a value an earlier group had read ({100 * a / n:.0f} percent)")
    print("  by shape: " + ", ".join(f"{s} {ty}/{k} {c / groups:.1f}" for (s, ty, k), c in shapes.most_common(8)) + " (a group)")
    print("  per group (reads, repeats of an earlier group), first 6: " + ", ".join(f"{n}/{a}" for n, a in per_group[:6]) + "; last 3: " + ", ".join(f"{n}/{a}" for n, a in per_group[-3:]))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
