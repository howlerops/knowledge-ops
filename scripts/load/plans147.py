#!/usr/bin/env python3
"""Writes the spec 0147 plans (the 0145 rows again after spec 0146, with the text index of ADR 0017 on disk: `KO_INDEX_DIR`).
Reuses `plans133.py`; every session gets `RUST_LOG=warn,ko_worker::text_search=debug` (the "text index catch-up" lines) and `KO_INDEX_DIR=/var/tmp/ko-load147/index` in its environment.

    python3 -I plans147.py seed LABEL ALREADY TO BUDGET_S      # plan_size147_LABEL.json
    python3 -I plans147.py measure LABEL ALREADY [profile]     # plan_measure147_LABEL.json
    python3 -I plans147.py check LABEL ALREADY TO BUDGET_S     # plan_check147_LABEL.json: seed, wait for the analyse, 8 writers, property-index counters, SQL probes
    python3 -I plans147.py restart LABEL ALREADY               # plan_restart147_LABEL.json: stop the server cleanly, start it again, time the first search and ask

Environment: KO_LOAD_API_PORT=39711 KO_LOAD_API2_PORT=39712 KO_LOAD_STUB_PORT=39710 KO_LOAD_PG_DB=ko_w147 KO_LOAD_ROOT=/var/tmp/ko-load147
KO_LOAD_BIN=/var/tmp/ko-load147/ko-server."""
import os
import sys

os.environ.setdefault("KO_LOAD_BIN", "/var/tmp/ko-load147/ko-server")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans133 as r  # noqa: E402

q, p = r.q, r.p
INDEX_DIR = "/var/tmp/ko-load147/index"
_seg = q.seg


def seg(label, levels, already, **kw):
    kw.setdefault("env", {"KO_INDEX_DIR": INDEX_DIR, "RUST_LOG": "warn,ko_worker::text_search=debug"})
    return _seg(label, levels, already, **kw)


q.seg = seg

if __name__ == "__main__":
    k, label, already = sys.argv[1], sys.argv[2], int(sys.argv[3])
    if k == "seed":
        p.write(f"plan_size147_{label}.json", [q.seed_plan(label, already, int(sys.argv[4]), float(sys.argv[5]))])
    elif k == "measure":
        p.write(f"plan_measure147_{label}.json", [r.measure_plan(label, already, profiled=len(sys.argv) > 4 and sys.argv[4] == "profile")])
    elif k == "check":
        lv = [{"workload": "seed", "to": int(sys.argv[4]), "concurrency": 8, "mode": "chat", "every": 100, "budget_s": float(sys.argv[5])},
              r.IDX_SNAP,
              {"workload": "sql", "label": "analyse state", "statements": [{"name": "last_autoanalyze of the tenant's tables",
               "sql": "SELECT relname || ' ' || coalesce(last_autoanalyze::text,'never') FROM pg_stat_user_tables WHERE relname IN ('node_versions') OR relname LIKE 'node_text_%' ORDER BY 1 LIMIT 6"}]},
              {"workload": "settle", "secs": 70},
              {"workload": "sql", "label": "analyse state after the wait", "statements": [{"name": "last_autoanalyze of the tenant's tables",
               "sql": "SELECT relname || ' ' || coalesce(last_autoanalyze::text,'never') FROM pg_stat_user_tables WHERE relname IN ('node_versions') OR relname LIKE 'node_text_%' ORDER BY 1 LIMIT 6"}]},
              r.IDX_SNAP, p.wlevel(8, 20), r.IDX_SNAP, r.sql_level(), q.SNAP]
        p.write(f"plan_check147_{label}.json", [q.seg(label, lv, already)])
    elif k == "restart":
        p.write(f"plan_restart147_{label}.json", [q.seg(label, [q.SNAP, {"workload": "restart"}, q.SNAP, {"workload": "restart"}, q.SNAP], already)])
    elif k == "diag":  # 8 writers, with stack samples; `memory` = the same without KO_INDEX_DIR (the index in memory), `disk` = with it
        mode = sys.argv[4]
        lv = [q.SNAP, p.wlevel(8, 20, profile=6, profile_drain=4, drain=900), q.SNAP]
        s = _seg(label, lv, already, **({"env": {"KO_INDEX_DIR": INDEX_DIR, "RUST_LOG": "warn,ko_worker::text_search=debug"}} if mode == "disk" else {}))
        p.write(f"plan_diag147_{label}_{mode}.json", [s])
    elif k == "reduced":  # a larger size when the budget does not allow the full set: reads (8 and 64 clients, asks sampled), 1 writer, 8 writers sampled, one restart
        S = r.SETTLE
        lv = [q.SNAP, r.sql_level(), r.IDX_SNAP]
        for wl in ("search", "open", "ask"):
            for c in (8, 64):
                lv.append({"workload": wl, "clients": c, "secs": 20, "warm": 5, **({"profile": 6} if (wl, c) == ("ask", 8) else {})})
                if wl == "ask":
                    lv.append(r.SETTLE_SHORT)
        lv += [q.SNAP, S, p.wlevel(1, 40), S, p.wlevel(8, 25, profile=6, profile_drain=8, drain=1800), q.SNAP, r.IDX_SNAP, {"workload": "restart"}, q.SNAP]
        p.write(f"plan_reduced147_{label}.json", [q.seg(label, lv, already)])
