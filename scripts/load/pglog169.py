#!/usr/bin/env python3
"""Spike 0169: the statements the Postgres log holds for a time window, by shape, with runs and time inside Postgres.

    python3 -I pglog169.py PGLOG.gz FROM_EPOCH TO_EPOCH [TOP]

From a row logged with log_min_duration_statement = 0 on the harness database (the cluster log is shared; the row keeps only its own tail). A statement's shape is its text with
the numbers, uuids and quoted values taken out. Prints the window's totals, then the TOP shapes by time inside Postgres and by runs."""
import collections
import gzip
import re
import sys

sys.path.insert(0, __file__.rsplit("/", 1)[0])
import pglog166 as p  # noqa: E402


def shape(sql):
    s = p.norm(sql)
    s = re.sub(r"'[^']*'", "'?'", s)
    s = re.sub(r"\$\d+", "$n", s)
    s = re.sub(r"\b\d+\b", "N", s)
    return s[:140]


if __name__ == "__main__":
    path, a, b = sys.argv[1], float(sys.argv[2]) * 1e6, float(sys.argv[3]) * 1e6
    top = int(sys.argv[4]) if len(sys.argv) > 4 else 12
    agg = collections.defaultdict(lambda: [0, 0.0])
    n = tot = 0
    for r in p.records(path):
        if r["level"] != "LOG" or not (a <= r["t"] <= b):
            continue
        m = p.DUR.match(r["text"])
        if not m or m.group(2) not in ("execute", "statement"):
            continue
        ms = float(m.group(1))
        k = shape(m.group(4))
        agg[k][0] += 1
        agg[k][1] += ms
        n += 1
        tot += ms
    print(f"window {(b - a) / 1e6:.1f} s: {n} statements, {tot / 1000:.1f} s inside Postgres")
    print("-- by time inside Postgres")
    for k, v in sorted(agg.items(), key=lambda kv: -kv[1][1])[:top]:
        print(f"{v[1] / 1000:7.2f} s {v[0]:7d} runs {v[1] / v[0]:7.2f} ms  {k}")
    print("-- by runs")
    for k, v in sorted(agg.items(), key=lambda kv: -kv[1][0])[:top]:
        print(f"{v[0]:7d} runs {v[1] / 1000:7.2f} s {v[1] / v[0]:7.2f} ms  {k}")
