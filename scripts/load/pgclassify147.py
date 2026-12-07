#!/usr/bin/env python3
"""Spec 0147: sorts a `pg_stat_activity` sample (`time|age|statement` lines, scripts/load/sampler147.sh) into statement kinds, optionally for a window.
    python3 -I pgclassify147.py FILE [FROM TO]       # FROM, TO as HH:MM:SS (the sample's own clock)
Kinds are those of pgclassify147.py plus the two full-snapshot loads of `PgStore::diff` (`sql::ALL_NODES`, `sql::ALL_EDGES`)."""
import collections
import sys

f = sys.argv[1]
lo = sys.argv[2] if len(sys.argv) > 3 else "00:00:00"
hi = sys.argv[3] if len(sys.argv) > 3 else "99:99:99"
c = collections.Counter()
ages = collections.defaultdict(list)
n = 0
for l in open(f):
    p = l.rstrip("\n").split("|", 2)
    if len(p) < 3:
        continue
    t, age, q = p
    if not (lo <= t[:8] <= hi):
        continue
    n += 1
    qq = q.lower()
    if "unnest(t.tokens)" in qq or "tokens &&" in qq:
        k = "text search (store search_text)"
    elif qq.startswith("select edge_id, deleted, ty, from_id, to_id, props from edge_versions v where v.tenant = $1 and not v.deleted"):
        k = "full snapshot load: all edges (ALL_EDGES, PgStore::diff)"
    elif "t.props @>" in qq or ("from node_text t join" in qq and "select v.node_id, v.deleted" in qq):
        k = "by-property read"
    elif "left join node_text" in qq and "v.node_id = $2" in qq:
        k = "node by id"
    elif "left join node_text" in qq and "v.ty = $2" in qq:
        k = "whole-type listing"
    elif "left join node_text" in qq and "where v.tenant = $1 and not v.deleted and v.line" in qq:
        k = "full snapshot load: all nodes (ALL_NODES, PgStore::diff)"
    elif "left join node_text" in qq:
        k = "node listing, other"
    elif qq.startswith(("insert", "update", "delete", "with src")):
        k = "commit / write"
    elif "from edge_versions" in qq:
        k = "edges read"
    elif "from branches" in qq or "head_id" in qq or "from commits" in qq:
        k = "branch head / lineage"
    elif qq.startswith(("begin", "rollback", "set local", "commit")):
        k = "tx control"
    elif "autovacuum" in qq:
        k = "autovacuum"
    elif "jobs" in qq:
        k = "jobs queue"
    else:
        k = "other: " + q[:70]
    c[k] += 1
    try:
        ages[k].append(float(age))
    except ValueError:
        pass
print("active statements:", n)
for k, v in c.most_common():
    a = ages[k]
    print(f"{v:5d} {100 * v / n:5.1f}%  mean age {sum(a) / max(1, len(a)):.3f}s  max {max(a) if a else 0:.3f}  {k}")
