#!/usr/bin/env python3
"""Writes the spec 0177 plans (the held backlog and the live rows after spec 0172; plans171.py with the names changed and two live rows added: `keepup` and `askdelay`). Reuses `plans133.py` (as plans154.py does); the plans of
0153, 0154 and 0151 are untouched.

    python3 -I plans192.py seed TO BUDGET_S            # plan_seed192.json: seeds the tenant with the server named by KO_LOAD_BIN (one lane)
    python3 -I plans192.py start                       # plan_start192.json: starts the server on a kept tenant, takes a snapshot, settles (the migration row)
    python3 -I plans192.py fixed ALREADY [PAIRS] [PRE] [LATENCY] [WRITERS]
                                                       # plan_fixed192.json: the 0153/0154 held backlog at one lane: the worker is held (KO_WORKER_PAUSE_FILE)
                                                       # while 8 writers save PRE (150) captures each, PAIRS (30) planted contradicting pairs, then it is let go;
                                                       # LATENCY is the stub's seconds a model call from the start of the level
    python3 -I plans192.py live ROW ALREADY            # plan_live192_ROW.json, ROW one of: reads, chat8, save8, save32 (the 0151 rows at 10,000), keepup (8 save-only writers
                                                       # throttled by KO_LOAD_SAVE_GAP seconds after each save, 60 s; KO_KEEPUP_PRE captures a writer, default 130), askdelay (an ask while the refresh is held)

Environment (ports 39900-39999): KO_LOAD_API_PORT=39931 KO_LOAD_API2_PORT=39932 KO_LOAD_STUB_PORT=39930 KO_LOAD_PG_DB=ko_w192 KO_LOAD_ROOT=/var/tmp/ko-load192
KO_LOAD_BIN=<binary under the root> KO_LOAD_PAUSE_FILE=/var/tmp/ko-load192/pause. Extra variables of the local patch (spikes/0192-load/) go in with
KO_PLAN_ENV='{"NAME":"value"}'."""
import json
import os
import sys

os.environ.setdefault("KO_LOAD_BIN", "/var/tmp/ko-load192/ko-server")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans133 as r  # noqa: E402

q, p = r.q, r.p
ROOT = "/var/tmp/ko-load192"
INDEX_DIR = ROOT + "/index"


def env_for(poll=True):
    e = {"KO_INDEX_DIR": INDEX_DIR, "RUST_LOG": os.environ.get("KO_LOAD_RUST_LOG", "warn,ko_worker::worker=debug,ko_worker::text_search=debug")}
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
    elif row == "keepup":  # spec 0177: a rate the worker keeps up with: pack freshness where ADR 0018's bound should hold
        lv += [ws(8, int(os.environ.get("KO_KEEPUP_PRE", "130")), 60, **({"profile": int(os.environ["KO_KEEPUP_PROFILE"])} if os.environ.get("KO_KEEPUP_PROFILE") else {})), q.SNAP]  # KO_KEEPUP_PROFILE=N: N gdb stack samples (prof.py) of the server from the start of the level
    elif row == "rate":  # spec 0177: 8 save-only writers, open-loop paced at KO_LOAD_SAVE_RATE saves a second in all (env of the harness), 120 s; captures made first: rate * 135 / 8 a writer
        rate = float(os.environ["KO_LOAD_SAVE_RATE"])
        secs = int(os.environ.get("KO_RATE_SECS", "120"))
        lv += [ws(8, int(rate * (secs + 15) / 8) + 4, secs), q.SNAP]
        if os.environ.get("KO_TAIL_S"):  # spec 0177: stay up until this many seconds after the writers stop (packs behind are counted then)
            lv += [{"workload": "settle", "secs": 10, "after_load_s": int(os.environ["KO_TAIL_S"])}]
    elif row == "mixed":  # spec 0177 step 5: 8 chat writers (save and Remember, paced by KO_LOAD_CHAT_RATE) beside 8 ask clients, 60 s
        lv += [{"workload": "chat_and_ask", "clients": 16, "secs": int(os.environ.get("KO_MIX_SECS", "120")), "warm": 2, "drain": 1800}, q.SNAP]
        if os.environ.get("KO_TAIL_S"):
            lv += [{"workload": "settle", "secs": 10, "after_load_s": int(os.environ["KO_TAIL_S"])}]
    elif row == "saveask":  # spec 0177 step 2: 8 save-only writers (KO_LOAD_SAVE_RATE in all, 120 s) beside KO_LOAD_ASK_N (2) ask clients
        rate = float(os.environ["KO_LOAD_SAVE_RATE"])
        secs = int(os.environ.get("KO_RATE_SECS", "120"))
        lv += [{"workload": "save_and_ask", "clients": 8 + int(os.environ.get("KO_LOAD_ASK_N", "2")), "secs": secs, "warm": 2, "drain": 1800, "pre": int(rate * (secs + 15) / 8) + 4}, q.SNAP]
        if os.environ.get("KO_TAIL_S"):
            lv += [{"workload": "settle", "secs": 10, "after_load_s": int(os.environ["KO_TAIL_S"])}]
    elif row == "migrate":  # spec 0177 step 5: 8 save-only writers (unpaced), a second server process starts KO_MIGRATE_AT (20) seconds into the window and runs `migrate` on the current schema
        lv += [ws(8, int(os.environ.get("KO_MIGRATE_PRE", "300")), 50, second_at=float(os.environ.get("KO_MIGRATE_AT", "20"))), q.SNAP]
    elif row == "migrate_idle":  # the control: the same start with nothing writing
        lv += [SS, {"workload": "second_server", "on": True}, SS, q.SNAP]
    elif row == "askdelay":  # spec 0177: an ask while the pack refresh is held
        lv += [SS, {"workload": "ask_delay", "cases": 3}, q.SNAP]
    else:
        sys.exit("row: reads, chat8, save8, save32, keepup, askdelay")
    if os.environ.get("KO_VERIFY") == "extra":  # not used: a write level already waits for the queue and reads every acknowledged save back (record `verify` inside the level)
        lv.append({"workload": "verify", "drain": 900})
    return q.seg("S1", lv, already, env=env_for(poll=False))


if __name__ == "__main__":
    k = sys.argv[1]
    if k == "seed":
        lv = [{"workload": "seed", "to": int(sys.argv[2]), "concurrency": 8, "mode": "chat", "every": 500, "budget_s": float(sys.argv[3])},
              q.SNAP, {"workload": "settle", "secs": 70}]
        p.write("plan_seed192.json", [q.seg("S1", lv, 0, env=env_for(), seed_drain=3600)])
    elif k == "start":
        p.write("plan_start192.json", [q.seg("S1", [q.SNAP, {"workload": "settle", "secs": 20}, q.SNAP, {"workload": "restart"}, q.SNAP, {"workload": "restart"}, q.SNAP], 10000, env=env_for())])
    elif k == "fixed":
        already = int(sys.argv[2])
        pairs = int(sys.argv[3]) if len(sys.argv) > 3 else 30
        pre = int(sys.argv[4]) if len(sys.argv) > 4 else 150
        lat = float(sys.argv[5]) if len(sys.argv) > 5 else 0.0
        writers = int(sys.argv[6]) if len(sys.argv) > 6 else 8  # spec 0177: more writers = more distinct people in the backlog (one person each)
        lv = [q.SNAP, {"workload": "settle", "secs": 15},
              {"workload": "write_save", "clients": writers, "secs": 14, "warm": 2, "drain": 3600, "pre": pre, "pairs": pairs, "pair_gap": 4.0, "pause": True, "latency": lat}, q.SNAP]
        e = env_for()
        e["KO_WORKER_PAUSE_FILE"] = ROOT + "/pause"
        p.write("plan_fixed192.json", [q.seg("S1", lv, already, env=e)])
    elif k == "live":
        p.write(f"plan_live192_{sys.argv[2]}.json", [live(sys.argv[2], int(sys.argv[3]))])
