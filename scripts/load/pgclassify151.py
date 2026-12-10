#!/usr/bin/env python3
"""Spec 0151: sorts a `sampler151.sh` file (tagged lines `A|time|age|wait|statement`, `T|...`, `C|...`) into statement kinds, optionally for a window.
    python3 -I pgclassify151.py FILE [FROM TO]      # FROM, TO as HH:MM:SS (the sample's own clock)
Prints, for the window: the share of each statement kind among the active statements (A rows); the wait events of the active statements; the connections
(C rows: per sample, the total, the busy ones (`active` + `idle in transaction`), and the largest of each); what the idle-in-transaction connections ran last (T rows).
Kinds as pgclassify147.py plus the spec 0149 by-property text (`WITH cand AS MATERIALIZED`) and the spec 0148 many-nodes read (`unnest($2::uuid[])`)."""
import collections
import sys


def kind(q):
    qq = q.lower()
    if "unnest(t.tokens)" in qq or "tokens &&" in qq:
        return "text search (store search_text)"
    if qq.startswith("select edge_id, deleted, ty, from_id, to_id, props from edge_versions v where v.tenant = $1 and not v.deleted") and "v.edge_id = $2" not in qq and "from_id = $2" not in qq and "to_id = $2" not in qq:
        return "full snapshot load: all edges (ALL_EDGES)"
    if qq.startswith("with cand as materialized") or "t.props @>" in qq:
        return "by-property read"
    if "unnest($2::uuid[])" in qq:
        return "many nodes by id in one statement (get_nodes)"
    if "left join node_text" in qq and "v.node_id = $2" in qq:
        return "node by id (get_node)"
    if "left join node_text" in qq and "v.ty = $2" in qq:
        return "whole-type listing (nodes_by_type)"
    if "left join node_text" in qq and "where v.tenant = $1 and not v.deleted and v.line" in qq:
        return "full snapshot load: all nodes (ALL_NODES)"
    if "left join node_text" in qq:
        return "node listing, other"
    if qq.startswith(("insert", "update", "delete", "with src")):
        return "commit / write (insert, update, delete)"
    if "from edge_versions" in qq:
        return "edges read"
    if "from branches" in qq or "head_id" in qq or "from commits" in qq:
        return "branch head / lineage"
    if qq.startswith(("begin", "rollback", "set local", "commit")):
        return "tx control"
    if "autovacuum" in qq:
        return "autovacuum"
    if "jobs" in qq:
        return "jobs queue"
    return "other: " + q[:70]


def window(lines, lo, hi):
    for l in lines:
        p = l.rstrip("\n").split("|", 4)
        if len(p) < 5:
            continue
        tag, t = p[0], p[1]
        if tag in "ATC" and lo <= t[:8] <= hi:
            yield p


def main():
    f = sys.argv[1]
    lo = sys.argv[2] if len(sys.argv) > 3 else "00:00:00"
    hi = sys.argv[3] if len(sys.argv) > 3 else "99:99:99"
    kinds, waits, tl = collections.Counter(), collections.Counter(), collections.Counter()
    per_sample = collections.defaultdict(lambda: collections.Counter())
    n = 0
    for tag, t, a, b, q in window(open(f, errors="replace"), lo, hi):
        if tag == "A":
            n += 1
            k = kind(q)
            kinds[k] += 1
            waits[b] += 1
        elif tag == "T":
            tl[kind(q)] += 1
        elif tag == "C":
            try:
                cnt = int(a)
            except ValueError:
                continue
            c = per_sample[t]  # one psql call is one sample: its rows share one statement timestamp
            c["total"] += cnt
            if b in ("active", "idle in transaction"):
                c["busy"] += cnt
            c[b] += cnt
    print(f"window {lo} to {hi}: active statements {n}")
    for k, v in kinds.most_common():
        print(f"{v:5d} {100 * v / max(1, n):5.1f}%  {k}")
    print("-- wait events of the active statements")
    for k, v in waits.most_common(8):
        print(f"{v:5d} {100 * v / max(1, n):5.1f}%  {k}")
    if per_sample:
        S = len(per_sample)
        tot = sorted(c["total"] for c in per_sample.values())
        busy = sorted(c["busy"] for c in per_sample.values())
        act = [c["active"] for c in per_sample.values()]
        itx = [c["idle in transaction"] for c in per_sample.values()]
        print(f"-- connections over {S} samples: total mean {sum(tot) / S:.1f} max {tot[-1]}; busy (active + idle in transaction) mean {sum(busy) / S:.1f} p95 {busy[int(0.95 * (S - 1))]} max {busy[-1]}; "
              f"active mean {sum(act) / S:.1f} max {max(act)}; idle in transaction mean {sum(itx) / S:.1f} max {max(itx)}")
    if tl:
        m = sum(tl.values())
        print("-- last statement of the idle-in-transaction connections")
        for k, v in tl.most_common(6):
            print(f"{v:5d} {100 * v / m:5.1f}%  {k}")


if __name__ == "__main__":
    main()
