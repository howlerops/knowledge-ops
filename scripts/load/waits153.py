#!/usr/bin/env python3
"""Spike 0153: what the database was doing while a lane row drained its queue.
    python3 -I waits153.py results/0153-logs/pgact-L4a.txt.gz results/0153-fixed-L4a.jsonl
Cuts the 0151 sampler file (`sampler151.sh`: one psql call every 0.3 s) to the drain window of the row (queue_wait.t_from .. t_idle) and prints the
share of active statements by wait event and by statement kind, and the connections by state (C lines)."""
import collections
import gzip
import json
import re
import sys

KINDS = [("branch row lock (lock_branch)", r"^SELECT head_id AS id"), ("branch head read", r"FROM branches"), ("by-property read (node_text)", r"node_text"),
         ("node version reads", r"FROM node_versions"), ("commit/rows insert", r"^(INSERT|UPDATE|DELETE)"), ("queue (jobs)", r"\bjobs\b"), ("commits/edges reads", r"commits|edge_versions"),
         ("begin/commit/other", r".*")]
samples, path, res = sys.argv[1], sys.argv[1], sys.argv[2]
lv = [json.loads(l) for l in open(res)]
lv = [d for d in lv if d.get("event") == "level"][-1]
qw = lv["queue_wait"]
lo, hi = qw["t_from"], qw.get("t_idle") or "99:99:99"
waits, kinds, n_ticks, conns = collections.Counter(), collections.Counter(), set(), collections.defaultdict(int)
ticks_c = set()
for line in gzip.open(samples, "rt", errors="replace"):
    p = line.rstrip("\n").split("|", 4)
    if len(p) < 5 or not (lo <= p[1][:8] <= hi):
        continue
    if p[0] == "A":
        waits[p[3]] += 1
        for name, rx in KINDS:
            if re.search(rx, p[4]):
                kinds[name] += 1
                break
        n_ticks.add(p[1])
    elif p[0] == "C":
        conns[(p[3], p[4])] += int(p[2])
        ticks_c.add(p[1])
tot = sum(waits.values()) or 1
print(f"window {lo}-{hi}: {tot} active-statement samples in {len(ticks_c)} sampler ticks ({tot / max(len(ticks_c), 1):.1f} active per tick)")
print("by wait event:", ", ".join(f"{k} {100 * v / tot:.0f}%" for k, v in waits.most_common(6)))
print("by statement:", ", ".join(f"{k} {100 * v / tot:.0f}%" for k, v in kinds.most_common(7)))
tt = max(len(ticks_c), 1)
print("connections per tick:", ", ".join(f"{k[0]}:{k[1]}={v / tt:.1f}" for k, v in sorted(conns.items(), key=lambda x: -x[1])[:6]))
