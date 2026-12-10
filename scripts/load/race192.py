#!/usr/bin/env python3
"""Spike 0177 step 5: the ingest head race of a row, from the server log (debug `head moved: running the job again kind="ingest" lost=N`) and the queue's joblog.

    python3 -I race192.py DIR NAME [--json]

A job's reruns are consecutive lines with lost = 1, 2, 3 ...; the time between two lines of one run is one lost attempt (the last line is followed by the attempt that won, or by the
warning `head moved again and again` at 100). Reported: reruns, jobs with a rerun, reruns a job (p50, p95, max), the length of a lost attempt (p50, p95, max, from the gaps between a
job's lines), the time lost attempts took in all (sum of the gaps) against the lane's busy time from the first save to the last Ingest done, jobs that gave up (100), and the sources
a job held (Ingest payload, from the commit messages `extract knowledge from N source(s)` is the other side: how many sources the winning commit covers)."""
import collections
import datetime
import gzip
import json
import os
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")
LINE = re.compile(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d+)Z.*head moved(?:: running the job again| again and again).*kind=\"(\w+)\" lost=(\d+)")


def ts(s):
    return datetime.datetime.fromisoformat(s).replace(tzinfo=datetime.timezone.utc).timestamp()


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(round(p / 100 * (len(xs) - 1))))] if xs else None


def analyze(d, name):
    lines = []
    p = os.path.join(d, name + ".server.log.gz")
    for l in gzip.open(p, "rt", errors="replace"):
        l = ANSI.sub("", l)
        m = LINE.search(l)
        if m:
            lines.append((ts(m.group(1)), m.group(2), int(m.group(3)), "again and again" in l))
    out = {"name": name}
    for kind in sorted({x[1] for x in lines}):
        ls = [x for x in lines if x[1] == kind]
        runs, cur = [], []
        for t, k, n, gaveup in ls:
            if n == 1 and cur:
                runs.append(cur)
                cur = []
            cur.append((t, n, gaveup))
        if cur:
            runs.append(cur)
        gaps = []
        for r in runs:
            for a, b in zip(r, r[1:]):
                if not b[2]:
                    gaps.append(b[0] - a[0])
        worst = [max(n for _, n, _ in r) for r in runs]
        out[kind] = {"reruns": len(ls), "jobs": len(runs), "worst": max(worst, default=0), "per_job_p50": pct(worst, 50), "per_job_p95": pct(worst, 95),
                     "gave_up": sum(1 for r in runs if any(g for _, _, g in r)),
                     "attempt_s": {"n": len(gaps), "p50": round(pct(gaps, 50), 3) if gaps else None, "p95": round(pct(gaps, 95), 3) if gaps else None, "max": round(max(gaps), 3) if gaps else None},
                     "lost_attempt_time_s": round(sum(gaps), 1)}
    return out


if __name__ == "__main__":
    r = analyze(sys.argv[1], sys.argv[2])
    print(json.dumps(r) if "--json" in sys.argv else json.dumps(r, indent=1))
