#!/usr/bin/env python3
"""Writes the spec 0153 plans (more than one worker lane per tenant, a local prototype; see spikes/0153-worker-lanes/).

    python3 -I plans153.py seed TO BUDGET_S          # plan_seed153.json: one session that seeds the tenant with the server's one lane
    python3 -I plans153.py row LANES ALREADY [PAIRS] # plan_row153_L<LANES>.json: a server with LANES lanes (and as many drain tasks per tick) on the kept data:
                                                     # 8 writers for 20 s (a burst), with PAIRS pairs of contradicting statements among them, then the drain

Environment (ports 39900-39999): KO_LOAD_API_PORT=39911 KO_LOAD_API2_PORT=39912 KO_LOAD_STUB_PORT=39910 KO_LOAD_PG_DB=ko_w153 KO_LOAD_ROOT=/var/tmp/ko-load153
KO_LOAD_BIN=/var/tmp/ko-load153/ko-server. `KO_WORKER_LANES` and `KO_DRAIN_TASKS` exist only in the prototype patch (spikes/0153-worker-lanes/lanes.patch)."""
import os
import sys

os.environ.setdefault("KO_LOAD_BIN", "/var/tmp/ko-load153/ko-server")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans133 as r  # noqa: E402

q, p = r.q, r.p
INDEX_DIR = "/var/tmp/ko-load153/index"
_seg = q.seg


def env_for(lanes):
    return {"KO_INDEX_DIR": INDEX_DIR, "RUST_LOG": os.environ.get("KO_LOAD_RUST_LOG", "warn,ko_worker::worker=debug"), "KO_JOB_POLL_SECS": "1",
            "KO_WORKER_LANES": str(lanes), "KO_DRAIN_TASKS": str(lanes)}


def seg(label, levels, already, lanes=1, **kw):
    kw.setdefault("env", env_for(lanes))
    return _seg(label, levels, already, **kw)


if __name__ == "__main__":
    k = sys.argv[1]
    if k == "seed":
        lv = [{"workload": "seed", "to": int(sys.argv[2]), "concurrency": 8, "mode": "chat", "every": 500, "budget_s": float(sys.argv[3])},
              q.SNAP, {"workload": "settle", "secs": 70}]
        p.write("plan_seed153.json", [seg("S1", lv, 0, lanes=1, seed_drain=3600)])
    elif k == "run":  # LANES ALREADY [PAIRS]: the 20 s chat burst (the spec's row), then a save-only burst for a deep backlog (a drain rate that the burst alone cannot show)
        lanes, already = int(sys.argv[2]), int(sys.argv[3])
        pairs = int(sys.argv[4]) if len(sys.argv) > 4 else 30
        S = {"workload": "settle", "secs": 10}
        lv = [q.SNAP, {"workload": "settle", "secs": 15},
              {**p.wlevel(8, 20, drain=1800), "pairs": pairs, "pair_gap": 6.0}, S,
              {"workload": "write_save", "clients": 8, "secs": 12, "warm": 2, "drain": 1800, "pre": 250, "pairs": pairs, "pair_gap": 4.0},
              q.SNAP]
        p.write(f"plan_run153_L{lanes}.json", [seg("S1", lv, already, lanes=lanes)])
    elif k == "fixed":  # LANES ALREADY [PAIRS]: the same backlog for every lane count: the worker is held (KO_WORKER_PAUSE_FILE) while 8 writers save 150 captures each
        lanes, already = int(sys.argv[2]), int(sys.argv[3])
        pairs = int(sys.argv[4]) if len(sys.argv) > 4 else 30
        prof = {"profile_drain": int(sys.argv[5])} if len(sys.argv) > 5 else {}  # stack samples of the server while it drains (gdb)
        lv = [q.SNAP, {"workload": "settle", "secs": 15},
              {"workload": "write_save", "clients": 8, "secs": 14, "warm": 2, "drain": 1800, "pre": 150, "pairs": pairs, "pair_gap": 4.0, "pause": True, **prof}, q.SNAP]
        e = env_for(lanes)
        e["KO_WORKER_PAUSE_FILE"] = "/var/tmp/ko-load153/pause"
        p.write(f"plan_fixed153_L{lanes}.json", [seg("S1", lv, already, lanes=lanes, env=e)])
    elif k == "row":
        lanes, already = int(sys.argv[2]), int(sys.argv[3])
        pairs = int(sys.argv[4]) if len(sys.argv) > 4 else 40
        lv = [q.SNAP, {"workload": "settle", "secs": 15}, {**p.wlevel(8, 20, drain=1800), "pairs": pairs, "pair_gap": 6.0}, q.SNAP]
        p.write(f"plan_row153_L{lanes}.json", [seg("S1", lv, already, lanes=lanes)])
