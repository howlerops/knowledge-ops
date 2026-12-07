#!/usr/bin/env python3
"""Writes the spec 0135 plans (the 0133 rows again, with `nodes_by_prop` forwarded by the server's store wrapper and no job-queue read per save).
Reuses `plans133.py` (segments, settle, write rows, SQL probes). Differences: ports 39900-39999, database ko_w135, scratch /var/tmp/ko-load135.

    python3 -I plans135.py seed LABEL ALREADY TO BUDGET_S      # plan_size135_LABEL.json
    python3 -I plans135.py measure LABEL ALREADY [profile]     # plan_measure135_LABEL.json
    python3 -I plans135.py check LABEL ALREADY TO BUDGET_S     # plan_check135_LABEL.json: seed, then the property-index counters and the SQL probes (step 1 of the spec)

Environment: KO_LOAD_API_PORT=39911 KO_LOAD_API2_PORT=39912 KO_LOAD_STUB_PORT=39910 KO_LOAD_PG_DB=ko_w135 KO_LOAD_ROOT=/var/tmp/ko-load135
KO_LOAD_BIN=/var/tmp/ko-load135/ko-server."""
import os
import sys

os.environ.setdefault("KO_LOAD_BIN", "/var/tmp/ko-load135/ko-server")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans133 as r  # noqa: E402

q, p = r.q, r.p

if __name__ == "__main__":
    k, label, already = sys.argv[1], sys.argv[2], int(sys.argv[3])
    if k == "seed":
        p.write(f"plan_size135_{label}.json", [q.seed_plan(label, already, int(sys.argv[4]), float(sys.argv[5]))])
    elif k == "measure":
        p.write(f"plan_measure135_{label}.json", [r.measure_plan(label, already, profiled=len(sys.argv) > 4 and sys.argv[4] == "profile")])
    elif k == "reduced":  # the largest size when the budget does not allow the full set: reads, 1 writer, 8 writers with stack samples (no 64 writers, no unsampled 8-writer row)
        S = r.SETTLE
        lv = [q.SNAP, r.sql_level(), r.IDX_SNAP, {"workload": "branch_ops", "rounds": 1}]
        for wl in ("search", "open", "ask"):
            for c in (8, 64):
                lv.append({"workload": wl, "clients": c, "secs": 20, "warm": 5, **({"profile": 6} if (wl, c) == ("ask", 8) else {})})
                if wl == "ask":
                    lv.append(r.SETTLE_SHORT)
        lv += [q.SNAP, S, p.wlevel(1, 40), S, p.wlevel(8, 25, profile=6, profile_drain=8, drain=1800), q.SNAP, r.IDX_SNAP]
        p.write(f"plan_reduced135_{label}.json", [q.seg(label, lv, already)])
    elif k == "check":
        lv = [{"workload": "seed", "to": int(sys.argv[4]), "concurrency": 8, "mode": "chat", "every": 100, "budget_s": float(sys.argv[5])},
              r.IDX_SNAP, r.sql_level(), r.IDX_SNAP, q.SNAP]
        p.write(f"plan_check135_{label}.json", [q.seg(label, lv, already)])
