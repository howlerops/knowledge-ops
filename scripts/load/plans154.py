#!/usr/bin/env python3
"""Writes the spec 0154 plans (where one worker job waits; a local prototype, see spikes/0154-job-time/).

    python3 -I plans154.py seed TO BUDGET_S          # plan_seed154.json: one session that seeds the tenant with the stock server (one lane)
    python3 -I plans154.py fixed ALREADY [PAIRS]     # plan_fixed154.json: the 0153 held backlog at one lane: the worker is held (KO_WORKER_PAUSE_FILE)
                                                     # while 8 writers save 150 captures each, PAIRS (30) planted contradicting pairs, then it is let go

Environment (ports 39900-39999): KO_LOAD_API_PORT=39911 KO_LOAD_API2_PORT=39912 KO_LOAD_STUB_PORT=39910 KO_LOAD_PG_DB=ko_w154
KO_LOAD_ROOT=/var/tmp/ko-load154 KO_LOAD_BIN=/var/tmp/ko-load154/ko-server KO_LOAD_PAUSE_FILE=/var/tmp/ko-load154/pause.
Extra variables of the prototype (spikes/0154-job-time/) go in with KO_PLAN_ENV='{"NAME":"value"}'."""
import json
import os
import sys

os.environ.setdefault("KO_LOAD_BIN", "/var/tmp/ko-load154/ko-server")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans133 as r  # noqa: E402

q, p = r.q, r.p
ROOT = "/var/tmp/ko-load154"
INDEX_DIR = ROOT + "/index"
_seg = q.seg


def env_for():
    e = {"KO_INDEX_DIR": INDEX_DIR, "RUST_LOG": os.environ.get("KO_LOAD_RUST_LOG", "warn,ko_worker::worker=debug"), "KO_JOB_POLL_SECS": "1"}
    e.update(json.loads(os.environ.get("KO_PLAN_ENV", "{}")))
    return e


if __name__ == "__main__":
    k = sys.argv[1]
    if k == "seed":
        lv = [{"workload": "seed", "to": int(sys.argv[2]), "concurrency": 8, "mode": "chat", "every": 500, "budget_s": float(sys.argv[3])},
              q.SNAP, {"workload": "settle", "secs": 70}]
        p.write("plan_seed154.json", [_seg("S1", lv, 0, env=env_for(), seed_drain=3600)])
    elif k == "fixed":
        already = int(sys.argv[2])
        pairs = int(sys.argv[3]) if len(sys.argv) > 3 else 30
        lv = [q.SNAP, {"workload": "settle", "secs": 15},
              {"workload": "write_save", "clients": 8, "secs": 14, "warm": 2, "drain": 1800, "pre": 150, "pairs": pairs, "pair_gap": 4.0, "pause": True}, q.SNAP]
        e = env_for()
        e["KO_WORKER_PAUSE_FILE"] = ROOT + "/pause"
        p.write("plan_fixed154.json", [_seg("S1", lv, already, env=e)])
