#!/usr/bin/env python3
"""Writes the spec 0200 plans (one tenant at 30,000 to 500,000 records). Reuses plans133 / plans124 (segments that attach to the kept database).

    python3 -I plans200.py seed ALREADY TO BUDGET_S [FILES]    # plan_seed200.json: chat saves (8 writers) up to TO records, then FILES uploads (8 writers)
    python3 -I plans200.py start ALREADY                       # plan_start200.json: start the server on the kept tenant, snapshot, settle, restart twice (time to ready)
    python3 -I plans200.py reads ALREADY                       # plan_reads200.json: the read rows (search, open, files list, files content search) at 1 and 8 clients
    python3 -I plans200.py rate ALREADY RATE [SECS]            # plan_rate200_RATE.json: 8 save-only writers paced at RATE saves a second, SECS (120) seconds, with 2 read clients beside them
    python3 -I plans200.py rateonly ALREADY RATE [SECS]        # the same without the read clients

Environment (ports 40100-40199): KO_LOAD_API_PORT=40131 KO_LOAD_API2_PORT=40132 KO_LOAD_STUB_PORT=40130 KO_LOAD_PG_DB=ko_w200 KO_LOAD_ROOT=/var/tmp/ko-load200
KO_LOAD_BIN=/var/tmp/ko-load200/ko-server (the defaults below are the same). The harness' own wrapper is run_matrix200.py."""
import json
import os
import sys

os.environ.setdefault("KO_LOAD_BIN", "/var/tmp/ko-load200/ko-server")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans133 as r  # noqa: E402

q, p = r.q, r.p
ROOT = "/var/tmp/ko-load200"
INDEX_DIR = ROOT + "/index"


def env_for(poll=True):
    e = {"KO_INDEX_DIR": INDEX_DIR, "RUST_LOG": os.environ.get("KO_LOAD_RUST_LOG", "warn,ko_worker::worker=debug,ko_worker::text_search=debug")}
    if poll:
        e["KO_JOB_POLL_SECS"] = "1"
    e.update(json.loads(os.environ.get("KO_PLAN_ENV", "{}")))
    return e


def ws(n, pre, secs, **kw):
    return {"workload": "write_save", "clients": n, "secs": secs, "warm": 2, "drain": int(os.environ.get("KO_DRAIN_S", "3600")), "pre": pre, **kw}


def seg(levels, already, **kw):
    return q.seg("S1", levels, already, env=env_for(poll=kw.pop("poll", False)), **kw)


if __name__ == "__main__":
    k = sys.argv[1]
    already = int(sys.argv[2])
    if k == "seed":
        to, budget = int(sys.argv[3]), float(sys.argv[4])
        files = int(sys.argv[5]) if len(sys.argv) > 5 else 0
        lv = [{"workload": "seed", "to": to, "concurrency": 8, "mode": "chat", "every": 250, "budget_s": budget}]
        if files:
            lv.append({"workload": "write_file", "clients": 8, "secs": files, "warm": 0, "drain": 3600})
        lv += [q.SNAP, {"workload": "settle", "secs": 40}]
        p.write("plan_seed200.json", [seg(lv, already, poll=True, seed_drain=3600)])
    elif k == "start":
        p.write("plan_start200.json", [seg([q.SNAP, {"workload": "settle", "secs": 20}, q.SNAP, {"workload": "restart"}, q.SNAP], already)])
    elif k == "reads":
        S = r.SETTLE_SHORT
        lv = [q.SNAP]
        for wk in ("search", "open", "list_files"):
            for c in (1, 8):
                lv.append({"workload": wk, "clients": c, "secs": 20, "warm": 4})
        # content search: KO_FS_N (5) searches one after the other by one client in a window of KO_FS_SECS (120) seconds (one takes seconds at size); requests still running at the end of the window are not counted
        lv += [{"workload": "files_search_few", "clients": 1, "secs": int(os.environ.get("KO_FS_SECS", "120")), "warm": 0}, S, S, q.SNAP]
        p.write("plan_reads200.json", [seg(lv, already)])
    elif k == "stage":  # one session for a whole stage: the read levels, then each rate (comma separated) as a save_and_ask level, then the content searches (last: a slow one runs on in the server after its window)
        rates = [float(x) for x in sys.argv[3].split(",") if x]
        secs = int(sys.argv[4]) if len(sys.argv) > 4 else 120
        S = r.SETTLE_SHORT
        lv = [q.SNAP]
        # the first search after a start rebuilds the text index (about 4 minutes at 100,000 records, when the first
        # two search levels recorded no completed request): a warm-up level lets it finish before the measured levels
        warm = int(os.environ.get("KO_WARM_S", "0" if int(already) < 150000 else "420"))
        if warm:
            lv.append({"workload": "search", "clients": 1, "secs": warm, "warm": 0})
        for wk in ("search", "open", "list_files"):
            for c in (1, 8):
                lv.append({"workload": wk, "clients": c, "secs": 20, "warm": 4})
        for rate in rates:
            pre = int(rate * (secs + 15) / 8) + 4
            lv += [S, q.SNAP, {"workload": "save_and_ask", "clients": 8 + int(os.environ.get("KO_LOAD_ASK_N", "2")), "secs": secs, "warm": 2,
                               "drain": int(os.environ.get("KO_DRAIN_S", "900")), "pre": pre}, q.SNAP]
        lv += [S, {"workload": "files_search_few", "clients": 1, "secs": int(os.environ.get("KO_FS_SECS", "120")), "warm": 0}, S, q.SNAP]
        if int(already) >= 400000 or os.environ.get("KO_STAGE_SCRUB"):  # the largest stage ends with the erase row, in the same session (a start costs minutes there)
            lv += [{"workload": "scrub_probe", "clients": 10, "secs": int(os.environ.get("KO_SCRUB_SECS", "600")), "warm": 2}, q.SNAP]
        p.write("plan_stage200.json", [seg(lv, already, max_rss_mb=12000 if int(already) >= 400000 else 8192)])
    elif k == "scrub":  # the erase row: a warm-up search (the text index rebuilds on the first one), then probes (commits, opens, searches) while one person is erased at KO_LOAD_ERASE_AT s
        secs = int(sys.argv[4]) if len(sys.argv) > 4 else int(os.environ.get("KO_SCRUB_SECS", "600"))
        lv = [q.SNAP, {"workload": "search", "clients": 1, "secs": int(os.environ.get("KO_WARM_S", "420")), "warm": 0},
              {"workload": "scrub_probe", "clients": 10, "secs": secs, "warm": 2}, q.SNAP]
        p.write("plan_scrub200.json", [seg(lv, already)])
    elif k in ("rate", "rateonly"):
        rate = float(sys.argv[3])
        secs = int(sys.argv[4]) if len(sys.argv) > 4 else 120
        pre = int(rate * (secs + 15) / 8) + 4
        if k == "rate":
            lv = [q.SNAP, {"workload": "save_and_ask", "clients": 8 + int(os.environ.get("KO_LOAD_ASK_N", "2")), "secs": secs, "warm": 2,
                           "drain": int(os.environ.get("KO_DRAIN_S", "3600")), "pre": pre}, q.SNAP]
        else:
            lv = [q.SNAP, ws(8, pre, secs), q.SNAP]
        lv += [{"workload": "settle", "secs": 10, "after_load_s": int(os.environ.get("KO_TAIL_S", "75"))}]
        p.write(f"plan_{k}200_{int(rate)}.json", [seg(lv, already)])
