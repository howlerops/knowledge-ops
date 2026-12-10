#!/usr/bin/env python3
"""Writes the spec 0151 plans (the 0147 rows again after specs 0148 to 0150, with the text index of ADR 0017 on disk: `KO_INDEX_DIR`).
Reuses `plans133.py`; every session gets `RUST_LOG=warn,ko_worker::text_search=debug` (the "text index catch-up" lines) and `KO_INDEX_DIR=/var/tmp/ko-load151/index` in its environment.

    python3 -I plans151.py seed LABEL ALREADY TO BUDGET_S      # plan_size151_LABEL.json
    python3 -I plans151.py measure LABEL ALREADY [profile]     # plan_measure151_LABEL.json
    python3 -I plans151.py check LABEL ALREADY TO BUDGET_S     # plan_check151_LABEL.json: seed, wait for the analyse, 8 writers, property-index counters, SQL probes
    python3 -I plans151.py restart LABEL ALREADY               # plan_restart151_LABEL.json: stop the server cleanly, start it again, time the first search and ask

Environment: KO_LOAD_API_PORT=39811 KO_LOAD_API2_PORT=39812 KO_LOAD_STUB_PORT=39810 KO_LOAD_PG_DB=ko_w151 KO_LOAD_ROOT=/var/tmp/ko-load151
KO_LOAD_BIN=/var/tmp/ko-load151/ko-server."""
import os
import sys

os.environ.setdefault("KO_LOAD_BIN", "/var/tmp/ko-load151/ko-server")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans133 as r  # noqa: E402

q, p = r.q, r.p
INDEX_DIR = "/var/tmp/ko-load151/index"
_seg = q.seg


def seg(label, levels, already, **kw):
    kw.setdefault("env", {"KO_INDEX_DIR": INDEX_DIR, "RUST_LOG": "warn,ko_worker::text_search=debug"})
    return _seg(label, levels, already, **kw)


q.seg = seg

# ---- spec 0151 additions ------------------------------------------------------------------------------------------------------------------
# The by-property statement as the server runs it now (`ko_store_pg::sql::by_prop`, spec 0149), copied from the crate and checked against the text
# seen in pg_activity (`pgclassify151.py --bytext`). `$1` tenant, `$2` type, `$3` and `$4` the lineage of `main`, `$5` and `$6` the two probes.
VIS = "{a}.line = ANY($3::bigint[]) AND {a}.seq <= ($4::bigint[])[array_position($3::bigint[], {a}.line)]"
BYPROP_NOW = ("WITH cand AS MATERIALIZED (SELECT t.node_id, t.seq, t.props FROM node_text_{tenant_simple} t "
              "WHERE t.tenant IS NOT DISTINCT FROM $1 AND (t.props @> $5::jsonb OR t.props @> $6::jsonb)) "
              "SELECT r.node_id, r.deleted, r.ty, t.props, r.labels, r.scopes FROM cand t "
              "CROSS JOIN LATERAL (SELECT v.node_id, v.deleted, v.ty, v.labels, v.scopes FROM node_versions v "
              "WHERE v.tenant = $1 AND v.node_id = t.node_id AND v.seq = t.seq AND v.ty = $2 AND NOT v.deleted AND " + VIS.format(a="v") + " AND "
              "v.seq = (SELECT w.seq FROM node_versions w WHERE w.tenant = v.tenant AND w.node_id = v.node_id AND " + VIS.format(a="w") + " ORDER BY w.seq DESC LIMIT 1) LIMIT 1) r "
              "ORDER BY r.node_id")


def byprop_now(v, generic=False):
    """EXPLAIN (ANALYZE, BUFFERS) of the statement above, prepared with the server's parameter types and run as EXECUTE (the first five runs of a prepared
    statement use a custom plan; `generic` forces the generic plan the server may switch to after that)."""
    ex = ("EXECUTE bp('{tenant}'::uuid, 'Claim', '{lines}'::bigint[], '{maxs}'::bigint[], '{\"subject\": \"" + v + "\"}'::jsonb, '{\"subject\": [\"" + v + "\"]}'::jsonb)")
    return ("PREPARE bp(uuid, text, bigint[], bigint[], jsonb, jsonb) AS " + BYPROP_NOW + "; "
            + ("SET plan_cache_mode = force_generic_plan; " if generic else "")
            + "EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF) " + ex)


CONNS = {"name": "connections of the database by state and wait event (one snapshot)",
         "sql": "SELECT coalesce(string_agg(state || ':' || coalesce(wait_event_type,'-') || '/' || coalesce(wait_event,'-') || '=' || n, ', '), 'none') || ' (max_connections ' || current_setting('max_connections') || ')' FROM (SELECT state, wait_event_type, wait_event, count(*) n FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid() GROUP BY 1,2,3 ORDER BY 1,2,3) t"}


def sql_level151():
    lv = r.sql_level()
    # 0133's hand-written statement stays (the 0147 rows used it); the server's own statement follows, custom plan and generic plan
    lv["statements"] = list(lv["statements"]) + [
        {"name": "by_prop NOW (server text, custom plan): a subject", "sql": byprop_now("{subject}")},
        {"name": "by_prop NOW (server text, custom plan): the most claimed subject", "sql": byprop_now("{subject_top}")},
        {"name": "by_prop NOW (server text, generic plan): the most claimed subject", "sql": byprop_now("{subject_top}", generic=True)},
        CONNS,
    ]
    lv["keep"] = 7000
    return lv


def wl(n, secs=20, **kw):
    return p.wlevel(n, secs, **kw)


def ws(n, pre, secs=15, **kw):
    """Save only: `pre` captures per writer are made first (not timed), then the writers save them as fast as the server accepts."""
    return {"workload": "write_save", "clients": n, "secs": secs, "warm": 2, "drain": 1800, "pre": pre, **kw}


def measure151(label, already, extra="none"):
    """The 0147 rows (reads at 8 and 64 clients, 1, 8 and 64 writers) plus 16 and 32 writers; `extra` = `saves` adds the save-only rows (8 and 32 writers),
    `profile` adds stack samples of 32 writers (chat + save, and save only)."""
    S, SS = r.SETTLE, r.SETTLE_SHORT
    lv = [q.SNAP, sql_level151(), r.IDX_SNAP, {"workload": "branch_ops", "rounds": 2}]
    for wk in ("search", "open", "ask"):
        for c in (8, 64):
            lv.append({"workload": wk, "clients": c, "secs": 20, "warm": 5})
            if wk == "ask":
                lv.append(SS)
    lv += [q.SNAP, S, wl(1, 40), S, wl(8), S, wl(16), S, wl(32), S, wl(64), S, q.SNAP, r.IDX_SNAP]
    if extra in ("saves", "profile"):
        lv += [ws(8, 200, 12), S, ws(32, 60, 12), S]
    if extra == "profile":
        lv += [wl(32, 25, profile=6, profile_drain=6), S, ws(32, 60, 12, profile=5, profile_drain=4), S, wl(8, 25, profile=6), S]
    lv += [q.SNAP, r.IDX_SNAP, {"workload": "sql", "label": "connections after", "statements": [CONNS]}]
    return q.seg(label, lv, already)


if __name__ == "__main__":
    k, label, already = sys.argv[1], sys.argv[2], int(sys.argv[3])
    if k == "seed":
        p.write(f"plan_size151_{label}.json", [q.seed_plan(label, already, int(sys.argv[4]), float(sys.argv[5]))])
    elif k == "measure":
        p.write(f"plan_measure151_{label}.json", [measure151(label, already, sys.argv[4] if len(sys.argv) > 4 else "none")])
    elif k == "check":
        lv = [{"workload": "seed", "to": int(sys.argv[4]), "concurrency": 8, "mode": "chat", "every": 100, "budget_s": float(sys.argv[5])},
              r.IDX_SNAP,
              {"workload": "sql", "label": "analyse state", "statements": [{"name": "last_autoanalyze of the tenant's tables",
               "sql": "SELECT relname || ' ' || coalesce(last_autoanalyze::text,'never') FROM pg_stat_user_tables WHERE relname IN ('node_versions') OR relname LIKE 'node_text_%' ORDER BY 1 LIMIT 6"}]},
              {"workload": "settle", "secs": 70},
              {"workload": "sql", "label": "analyse state after the wait", "statements": [{"name": "last_autoanalyze of the tenant's tables",
               "sql": "SELECT relname || ' ' || coalesce(last_autoanalyze::text,'never') FROM pg_stat_user_tables WHERE relname IN ('node_versions') OR relname LIKE 'node_text_%' ORDER BY 1 LIMIT 6"}]},
              r.IDX_SNAP, p.wlevel(8, 20), r.IDX_SNAP, sql_level151(), q.SNAP]
        p.write(f"plan_check151_{label}.json", [q.seg(label, lv, already)])
    elif k == "restart":
        p.write(f"plan_restart151_{label}.json", [q.seg(label, [q.SNAP, {"workload": "restart"}, q.SNAP, {"workload": "restart"}, q.SNAP], already)])
    elif k == "extra":  # spec 0151: stack samples of searches and asks at the size reached, then two restarts (the index files are listed by hand before and after)
        S = r.SETTLE_SHORT
        lv = [q.SNAP, {"workload": "search", "clients": 8, "secs": 25, "warm": 3, "profile": 6}, S, {"workload": "ask", "clients": 8, "secs": 25, "warm": 3, "profile": 6}, S,
              {"workload": "restart"}, q.SNAP, {"workload": "restart"}, q.SNAP]
        p.write(f"plan_extra151_{label}.json", [q.seg(label, lv, already)])
    elif k == "diag":  # 8 writers, with stack samples; `memory` = the same without KO_INDEX_DIR (the index in memory), `disk` = with it
        mode = sys.argv[4]
        lv = [q.SNAP, p.wlevel(8, 20, profile=6, profile_drain=4, drain=900), q.SNAP]
        s = _seg(label, lv, already, **({"env": {"KO_INDEX_DIR": INDEX_DIR, "RUST_LOG": "warn,ko_worker::text_search=debug"}} if mode == "disk" else {}))
        p.write(f"plan_diag151_{label}_{mode}.json", [s])
    elif k == "reduced":  # a larger size when the budget does not allow the full set: reads (8 and 64 clients, asks sampled), 1 writer, 8 writers sampled, one restart
        S = r.SETTLE
        lv = [q.SNAP, r.sql_level(), r.IDX_SNAP]
        for wl in ("search", "open", "ask"):
            for c in (8, 64):
                lv.append({"workload": wl, "clients": c, "secs": 20, "warm": 5, **({"profile": 6} if (wl, c) == ("ask", 8) else {})})
                if wl == "ask":
                    lv.append(r.SETTLE_SHORT)
        lv += [q.SNAP, S, p.wlevel(1, 40), S, p.wlevel(8, 25, profile=6, profile_drain=8, drain=1800), q.SNAP, r.IDX_SNAP, {"workload": "restart"}, q.SNAP]
        p.write(f"plan_reduced151_{label}.json", [q.seg(label, lv, already)])
