#!/usr/bin/env python3
"""Spike 0177 step 6: what the lane did, from the queue's lease log (`NAME.joblog.csv.gz`): for each job kind the union of its lease-to-done intervals (a group of coalesced jobs is leased and done
together, so the union is the group's time), from the first acknowledged save to the last non-refresh job done, as seconds and as a share of that window; saves acknowledged; lane milliseconds a save.

    python3 -I lanekinds177.py DIR NAME [...]"""
import csv
import gzip
import json
import os
import sys


def union(iv):
    tot, end = 0.0, None
    for a, b in sorted(iv):
        if end is None or a > end:
            tot += b - a
            end = b
        elif b > end:
            tot += b - end
            end = b
    return tot


def analyze(d, name):
    acks = [json.loads(l)["t"] for l in open(os.path.join(d, f"{name}.jsonl.acks.jsonl")) if l.strip()]
    t0 = min(acks)
    ev = sorted((float(r[1]), r[0], r[2], r[5]) for r in csv.reader(gzip.open(os.path.join(d, f"{name}.joblog.csv.gz"), "rt")))
    op, by, last = {}, {}, t0
    for at, e, jid, kind in ev:
        if e == "lease":
            op[jid] = at
        elif jid in op:
            a = op.pop(jid)
            by.setdefault(kind or "?", []).append((a, at))
            if not kind.startswith("pack_refresh") and kind != "Tick":
                last = max(last, at)
    win = last - t0
    out = {"name": name, "window_s": round(win, 1), "saves": len(acks), "kinds": {}}
    for k, iv in by.items():
        u = union([(max(a, t0), min(b, last)) for a, b in iv if b > t0 and a < last])
        out["kinds"][k] = {"s": round(u, 1), "pct": round(100 * u / win, 1) if win else None, "ms_a_save": round(1000 * u / len(acks), 1)}
    return out


if __name__ == "__main__":
    for n in sys.argv[2:]:
        print(json.dumps(analyze(sys.argv[1], n)))
