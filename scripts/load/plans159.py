#!/usr/bin/env python3
"""Writes the spec 0159 plans (the held backlog and the live rows after specs 0155 to 0158). Reuses `plans133.py` (as plans154.py does); the plans of
0153, 0154 and 0151 are untouched.

    python3 -I plans159.py seed TO BUDGET_S            # plan_seed159.json: seeds the tenant with the server named by KO_LOAD_BIN (one lane)
    python3 -I plans159.py start                       # plan_start159.json: starts the server on a kept tenant, takes a snapshot, settles (the migration row)
    python3 -I plans159.py fixed ALREADY [PAIRS] [PRE] [LATENCY]
                                                       # plan_fixed159.json: the 0153/0154 held backlog at one lane: the worker is held (KO_WORKER_PAUSE_FILE)
                                                       # while 8 writers save PRE (150) captures each, PAIRS (30) planted contradicting pairs, then it is let go;
                                                       # LATENCY is the stub's seconds a model call from the start of the level
    python3 -I plans159.py live ROW ALREADY            # plan_live159_ROW.json, ROW one of: reads, chat8, save8, save32 (the 0151 rows at 10,000)

Environment (ports 39900-39999): KO_LOAD_API_PORT=39911 KO_LOAD_API2_PORT=39912 KO_LOAD_STUB_PORT=39910 KO_LOAD_PG_DB=ko_w159 KO_LOAD_ROOT=/var/tmp/ko-load159
KO_LOAD_BIN=<binary under the root> KO_LOAD_PAUSE_FILE=/var/tmp/ko-load159/pause. Extra variables of the local patch (spikes/0159-load/) go in with
KO_PLAN_ENV='{"NAME":"value"}'."""
import json
import os
import sys

os.environ.setdefault("KO_LOAD_BIN", "/var/tmp/ko-load159/ko-server")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans133 as r  # noqa: E402

q, p = r.q, r.p
ROOT = "/var/tmp/ko-load159"
INDEX_DIR = ROOT + "/index"


def env_for(poll=True):
    e = {"KO_INDEX_DIR": INDEX_DIR, "RUST_LOG": os.environ.get("KO_LOAD_RUST_LOG", "warn,ko_worker::worker=debug")}
    if poll:
        e["KO_JOB_POLL_SECS"] = "1"  # the 0153 and 0154 held-backlog rows; the live rows of 0151 used the default
    e.update(json.loads(os.environ.get("KO_PLAN_ENV", "{}")))
    return e


def ws(n, pre, secs=12, **kw):
    """Save only (the 0151 workload): `pre` captures per writer are made first (not timed), then the writers save them as fast as the server accepts."""
    return {"workload": "write_save", "clients": n, "secs": secs, "warm": 2, "drain": 1800, "pre": pre, **kw}


def live(row, already):
    S, SS = r.SETTLE, r.SETTLE_SHORT
    lv = [q.SNAP]
    if row == "reads":  # the 64-client latency rows of 0151, and 8 clients beside them
        for wk in ("search", "ask"):
            for c in (8, 64):
                lv.append({"workload": wk, "clients": c, "secs": 20, "warm": 5})
                if wk == "ask":
                    lv.append(SS)
    elif row == "chat8":
        lv += [p.wlevel(8, 20), q.SNAP]
    elif row == "save8":
        lv += [ws(8, 200, 12), q.SNAP]
    elif row == "save32":
        lv += [ws(32, 60, 12), q.SNAP]
    else:
        sys.exit("row: reads, chat8, save8, save32")
    return q.seg("S1", lv, already, env=env_for(poll=False))


if __name__ == "__main__":
    k = sys.argv[1]
    if k == "seed":
        lv = [{"workload": "seed", "to": int(sys.argv[2]), "concurrency": 8, "mode": "chat", "every": 500, "budget_s": float(sys.argv[3])},
              q.SNAP, {"workload": "settle", "secs": 70}]
        p.write("plan_seed159.json", [q.seg("S1", lv, 0, env=env_for(), seed_drain=3600)])
    elif k == "start":
        p.write("plan_start159.json", [q.seg("S1", [q.SNAP, {"workload": "settle", "secs": 20}, q.SNAP, {"workload": "restart"}, q.SNAP, {"workload": "restart"}, q.SNAP], 10000, env=env_for())])
    elif k == "fixed":
        already = int(sys.argv[2])
        pairs = int(sys.argv[3]) if len(sys.argv) > 3 else 30
        pre = int(sys.argv[4]) if len(sys.argv) > 4 else 150
        lat = float(sys.argv[5]) if len(sys.argv) > 5 else 0.0
        lv = [q.SNAP, {"workload": "settle", "secs": 15},
              {"workload": "write_save", "clients": 8, "secs": 14, "warm": 2, "drain": 3600, "pre": pre, "pairs": pairs, "pair_gap": 4.0, "pause": True, "latency": lat}, q.SNAP]
        e = env_for()
        e["KO_WORKER_PAUSE_FILE"] = ROOT + "/pause"
        p.write("plan_fixed159.json", [q.seg("S1", lv, already, env=e)])
    elif k == "live":
        p.write(f"plan_live159_{sys.argv[2]}.json", [live(sys.argv[2], int(sys.argv[3]))])
