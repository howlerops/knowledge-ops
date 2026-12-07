#!/usr/bin/env python3
"""Writes the spec 0133 plans (the 0124 size rows again, after specs 0125 to 0132). Reuses `plans124.py` (segments, settle, write
rows) and `plans122.py` (SQL probes). Differences from 0124: ports 39800-39899, database ko_w133, scratch /var/tmp/ko-load133,
settled asks, stack samples of asks, and the `nodes_by_prop` probes (index scans of `node_text_props`, the store's statement with
`enable_seqscan` off, as `by_prop_tx` does).

    python3 -I plans133.py seed LABEL ALREADY TO BUDGET_S      # plan_size133_LABEL.json
    python3 -I plans133.py measure LABEL ALREADY [profile]     # plan_measure133_LABEL.json (profile: the largest size, stack samples of asks, 8 writers, the drain)

Environment: KO_LOAD_API_PORT=39811 KO_LOAD_API2_PORT=39812 KO_LOAD_STUB_PORT=39810 KO_LOAD_PG_DB=ko_w133 KO_LOAD_ROOT=/var/tmp/ko-load133
KO_LOAD_BIN=/var/tmp/ko-load133/ko-server (the defaults below are the same)."""
import os
import sys

os.environ.setdefault("KO_LOAD_BIN", "/var/tmp/ko-load133/ko-server")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans124 as q  # noqa: E402

p = q.p
SNAP = q.SNAP
SETTLE = {"workload": "settle", "secs": 40}
SETTLE_SHORT = {"workload": "settle", "secs": 25}

# `{subject}` / `{subject_top}`: a Claim's `subject` value (run_matrix.py `sql_level` fills them in), as ingest, detection and belief look claims up.
def byprop(v):
    return ("SET enable_seqscan = off; EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF) " + p.B +
            "SELECT v.node_id, v.deleted, v.ty, t.props, v.labels, v.scopes FROM b, node_text t JOIN node_versions v ON v.tenant = t.tenant AND v.node_id = t.node_id AND v.seq = t.seq "
            "WHERE t.tenant = '{tenant}'::uuid AND v.tenant = '{tenant}'::uuid AND (t.props @> '{\"subject\": \"" + v + "\"}'::jsonb OR t.props @> '{\"subject\": [\"" + v + "\"]}'::jsonb) "
            "AND v.ty = 'Claim' AND NOT v.deleted AND " + p.vis("v") + " AND " + p.LATEST + " ORDER BY v.node_id")


IDXSTAT = ("SELECT 'props_idx scans=' || coalesce(sum(idx_scan) FILTER (WHERE indexrelname LIKE 'node_text%\\_props\\_idx'),0) || ' tuples_read=' || coalesce(sum(idx_tup_read) FILTER (WHERE indexrelname LIKE 'node_text%\\_props\\_idx'),0)"
           " || '; node_versions_ty scans=' || coalesce(sum(idx_scan) FILTER (WHERE indexrelname = 'node_versions_ty'),0) || ' tuples_read=' || coalesce(sum(idx_tup_read) FILTER (WHERE indexrelname = 'node_versions_ty'),0) FROM pg_stat_user_indexes")
IDXDEF = ("SELECT count(*) || ' partition indexes, definition: ' || min(indexdef) FROM pg_indexes WHERE indexname LIKE '%node_text_props%'")
IDXVALID = ("SELECT count(*) FILTER (WHERE i.indisvalid) || ' valid of ' || count(*) FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid WHERE c.relname LIKE '%node_text_props%'")


def sql_level():
    lv = dict(p.SQL_LEVEL)
    lv["statements"] = list(lv["statements"]) + [
        {"name": "nodes_by_prop: indexes exist and are valid (definition)", "sql": IDXDEF},
        {"name": "nodes_by_prop: indexes valid", "sql": IDXVALID},
        {"name": "nodes_by_prop: EXPLAIN ANALYZE of the store's statement, a subject, enable_seqscan off", "sql": byprop("{subject}")},
        {"name": "nodes_by_prop: same, the most claimed subject", "sql": byprop("{subject_top}")},
    ]
    lv["keep"] = 6000
    return lv


IDX_SNAP = {"workload": "sql", "label": "node_text_props scans so far", "statements": [{"name": "pg_stat_user_indexes (this database, since stats reset)", "sql": IDXSTAT}]}


def measure_plan(label, already, profiled=False):
    lv = [SNAP, sql_level(), IDX_SNAP, {"workload": "branch_ops", "rounds": 2}]
    for wl in ("search", "open", "ask"):
        for c in (8, 64):
            lv.append({"workload": wl, "clients": c, "secs": 20, "warm": 5})
            if wl == "ask":
                lv.append(SETTLE_SHORT)  # asks dropped by the client run on in the server
    lv += [SNAP, SETTLE, p.wlevel(1, 40), SETTLE, p.wlevel(8, 20), SETTLE, p.wlevel(64, 20), SNAP, IDX_SNAP]
    if profiled:
        lv += [SETTLE_SHORT, {"workload": "ask", "clients": 8, "secs": 25, "warm": 3, "profile": 6}, SETTLE_SHORT,
               p.wlevel(8, 25, profile=6, profile_drain=8, drain=1800), SNAP, IDX_SNAP, sql_level()]
    return q.seg(label, lv, already)


if __name__ == "__main__":
    k, label, already = sys.argv[1], sys.argv[2], int(sys.argv[3])
    if k == "seed":
        p.write(f"plan_size133_{label}.json", [q.seed_plan(label, already, int(sys.argv[4]), float(sys.argv[5]))])
    elif k == "measure":
        p.write(f"plan_measure133_{label}.json", [measure_plan(label, already, profiled=len(sys.argv) > 4 and sys.argv[4] == "profile")])
