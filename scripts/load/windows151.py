#!/usr/bin/env python3
"""Spec 0151: cuts the `sampler151.sh` file by the harness's own wall-clock marks and prints, per row, the statement mix as markdown.
    python3 -I windows151.py SAMPLES RESULTS.jsonl [...]
Windows: a read level = its last `secs` seconds before its record's `t`; a write level = the load (`t_load_end` minus `secs`) and the drain
(`queue_wait.t_from` to `queue_wait.t_idle`); a seed stage = its drain (`queue_idle.t_from` to `queue_idle.t_idle`)."""
import collections
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import pgclassify151 as pc  # noqa: E402

SHORT = {"by-property read": "by-prop", "many nodes by id in one statement (get_nodes)": "many nodes", "node by id (get_node)": "node by id",
         "whole-type listing (nodes_by_type)": "type listing", "commit / write (insert, update, delete)": "commit/write", "edges read": "edges",
         "branch head / lineage": "head/lineage", "text search (store search_text)": "store text search", "full snapshot load: all nodes (ALL_NODES)": "ALL_NODES",
         "full snapshot load: all edges (ALL_EDGES)": "ALL_EDGES", "jobs queue": "jobs", "tx control": "tx ctl"}


def secs_of(t):
    h, m, s = t.split(":")
    return int(h) * 3600 + int(m) * 60 + float(s)


def hms(x):
    x %= 86400
    return f"{int(x // 3600):02d}:{int(x % 3600 // 60):02d}:{x % 60:04.1f}"


def mix(samples, lo, hi):
    c, w, ca, ct = collections.Counter(), collections.Counter(), collections.defaultdict(collections.Counter), collections.Counter()
    n = 0
    for tag, t, a, b, q in samples:
        if not (lo <= secs_of(t) <= hi):
            continue
        if tag == "A":
            n += 1
            c[SHORT.get(pc.kind(q), "other")] += 1
            w[b] += 1
        elif tag == "C":
            try:
                ca[t][b] += int(a)
            except ValueError:
                pass
    busy = [d["active"] + d["idle in transaction"] for d in ca.values()]
    tot = [sum(d.values()) for d in ca.values()]
    return n, c, w, busy, tot


def main():
    samples = []
    for l in open(sys.argv[1], errors="replace"):
        p = l.rstrip("\n").split("|", 4)
        if len(p) == 5 and p[0] in "AC" and p[1][:2].isdigit():
            samples.append(p)
    print("| row | window | active statements | by-prop % | many nodes % | node by id % | type listing % | edges % | commit/write % | head/lineage % | other % | top waits of active | busy connections mean / max (total max) |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for path in sys.argv[2:]:
        for l in open(path):
            try:
                r = json.loads(l, strict=False)
            except ValueError:
                continue
            wins = []
            nm = None
            if r.get("event") == "level" and r.get("workload"):
                nm = f"{r['workload']} {r['clients']} ({os.path.basename(path)[5:-6]}, {r['t']})"
                if r["workload"] in ("write_chat", "write_save"):
                    e = secs_of(r["t_load_end"]) if r.get("t_load_end") else None
                    if e:
                        wins.append(("load", e - r["secs"], e))
                    qw = r.get("queue_wait") or {}
                    if qw.get("t_from") and qw.get("t_idle"):
                        wins.append(("drain", secs_of(qw["t_from"]), secs_of(qw["t_idle"])))
                else:
                    e = secs_of(r["t"])
                    wins.append(("load", e - r["secs"] - 1, e))
            elif r.get("event") == "seed" and (r.get("queue_idle") or {}).get("t_from") and r["queue_idle"].get("t_idle"):
                nm = f"seed to {r['target']} ({os.path.basename(path)[5:-6]})"
                wins.append(("drain", secs_of(r["queue_idle"]["t_from"]), secs_of(r["queue_idle"]["t_idle"])))
            for kind, lo, hi in wins:
                n, c, w, busy, tot = mix(samples, lo, hi)
                if not n:
                    continue
                pct = lambda k: f"{100 * c[k] / n:.0f}"  # noqa: E731
                other = n - sum(c[k] for k in ("by-prop", "many nodes", "node by id", "type listing", "edges", "commit/write", "head/lineage"))
                waits = ", ".join(f"{k} {100 * v / n:.0f}" for k, v in w.most_common(3))
                bm = f"{sum(busy) / len(busy):.1f} / {max(busy)} ({max(tot)})" if busy else "-"
                print(f"| {nm} | {kind} {hms(lo)}-{hms(hi)} ({hi - lo:.0f} s) | {n} | {pct('by-prop')} | {pct('many nodes')} | {pct('node by id')} | {pct('type listing')} | {pct('edges')} | {pct('commit/write')} | {pct('head/lineage')} | {100 * other / n:.0f} | {waits} | {bm} |")


if __name__ == "__main__":
    main()
