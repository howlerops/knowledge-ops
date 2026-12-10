#!/usr/bin/env python3
"""Spec 0192: lane holds of the new binary from its server log (`ko_worker::lane` "lane released" lines: what held it, held_ms), summed by what over the window of a row
(from the first acknowledged save, `window_s` seconds), as ms a save. The old binary writes no such lines (its lane time is lanekinds192.py's lease-to-done union).

    python3 -I lane192b.py DIR NAME FIRST_SAVE_EPOCH WINDOW_S SAVES"""
import collections
import datetime
import gzip
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")
d, name, t0, win, saves = sys.argv[1], sys.argv[2], float(sys.argv[3]), float(sys.argv[4]), int(sys.argv[5])
by, n = collections.Counter(), collections.Counter()
grp = collections.Counter()
for line in gzip.open(f"{d}/{name}.server.log.gz", "rt", errors="replace"):
    line = ANSI.sub("", line)
    m = re.match(r"(\S+Z)\s+INFO\s+ko_worker::lane: lane released .*what=\"([^\"]+)\" held_ms=([0-9.]+)", line)
    if m:
        t = datetime.datetime.fromisoformat(m.group(1).replace("Z", "+00:00")).timestamp()
        if t0 <= t <= t0 + win:
            by[m.group(2)] += float(m.group(3)); n[m.group(2)] += 1
        continue
    m = re.match(r"(\S+Z)\s+INFO\s+ko_worker::lane: ingest group second stage .*off_lane_ms=([0-9.]+) settle_lane_ms=([0-9.]+).*wall_ms=([0-9.]+)", line)
    if m:
        t = datetime.datetime.fromisoformat(m.group(1).replace("Z", "+00:00")).timestamp()
        if t0 <= t <= t0 + win:
            grp["groups"] += 1; grp["off_lane_ms"] += float(m.group(2)); grp["settle_ms"] += float(m.group(3)); grp["wall_ms"] += float(m.group(4))
out = {"name": name, "saves": saves, "window_s": win, "holds": {k: {"n": n[k], "s": round(by[k] / 1000, 1), "ms_a_save": round(by[k] / saves, 1)} for k in by},
       "total_lane_ms_a_save": round(sum(by.values()) / saves, 1), "groups": dict(grp)}
if grp["groups"]:
    out["off_lane_ms_a_save"] = round(grp["off_lane_ms"] / saves, 1)
    out["avg_group_size"] = round(saves / grp["groups"], 1)
import json
print(json.dumps(out))
