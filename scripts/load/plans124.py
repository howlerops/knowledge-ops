#!/usr/bin/env python3
"""Writes the spec 0124 plans (the 0122 size rows again, after spec 0123) next to this file. Reuses `plans122.py`
(sessions, write levels, the `sql` level) with the binary of this run.

    python3 -I plans124.py seed LABEL ALREADY TO BUDGET_S      # plan_size124_LABEL.json: seed by chat saves only (8 writers)
    python3 -I plans124.py measure LABEL ALREADY [profile]     # plan_measure124_LABEL.json: the rows at the size reached (+ stack samples)
    python3 -I plans124.py profile LABEL ALREADY               # plan_profile124_LABEL.json: stack samples, 8 writers and the drain

Run with the 0124 environment (ports 39700-39799, database ko_w124, root /var/tmp/ko-load124):

    KO_LOAD_API_PORT=39711 KO_LOAD_API2_PORT=39712 KO_LOAD_STUB_PORT=39710 KO_LOAD_PG_DB=ko_w124 \\
    KO_LOAD_ROOT=/var/tmp/ko-load124 python3 -I run_matrix.py --plan plan_X.json --out results/0124-X.jsonl

The binary is a private copy: `KO_LOAD_BIN` or /var/tmp/ko-load124/ko-server. Every segment after the first attaches
to the kept database (`attach` without a server pid: a new server and stub on the same data)."""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plans122 as p  # noqa: E402

p.BIN = os.environ.get("KO_LOAD_BIN", "/var/tmp/ko-load124/ko-server")
SNAP = {"workload": "snapshot", "deep": True}


def seg(label, levels, already, **kw):  # `label` names the plan file only; the session is always S1 (its data directory is kept)
    s = p.sess("S1", levels, seed=already, people=128, seed_concurrency=8, seed_drain=kw.pop("seed_drain", 3600), keep_data=True, **kw)
    if already:
        s["attach"] = {"already": already}
    return s


def seed_plan(label, already, to, budget):
    """Seeding only: chat saves, 8 writers, a progress record every 500 records, then the drain and the read-back."""
    return seg(label, [{"workload": "seed", "to": to, "concurrency": 8, "mode": "chat", "every": 500, "budget_s": budget}, SNAP], already)


def measure_plan(label, already, profiled=False):
    """Spec item 2 at the size reached: reads first (8 and 64 clients), the store's own queries, branch operations, then the
    write rows (1, 8, 64 writers) with the queue drained before each read-back."""
    lv = [SNAP, p.SQL_LEVEL, {"workload": "branch_ops", "rounds": 2}]
    for wl in ("search", "open", "ask"):
        for c in (8, 64):
            lv.append({"workload": wl, "clients": c, "secs": 20, "warm": 5})
    settle = {"workload": "settle", "secs": 40}  # the asks of the 64-client level run on after it ends (they would count as the save's transactions)
    lv += [SNAP, settle, p.wlevel(1, 40), settle, p.wlevel(8, 20), settle, p.wlevel(64, 20), SNAP]
    if profiled:  # spec item 3 at the largest size: 8 writers again, 6 stack samples under load, 8 while the worker drains the queue
        lv += [settle, p.wlevel(8, 25, profile=6, profile_drain=8, drain=1800), SNAP]
    return seg(label, lv, already)


def profile_plan(label, already):
    """Spec item 3: 8 writers for 25 s with 6 stack samples during the load and 8 during the drain of the queue."""
    return seg(label, [p.wlevel(8, 25, profile=6, profile_drain=8, drain=1800), SNAP], already)


if __name__ == "__main__":
    k, label, already = sys.argv[1], sys.argv[2], int(sys.argv[3])
    if k == "seed":
        p.write(f"plan_size124_{label}.json", [seed_plan(label, already, int(sys.argv[4]), float(sys.argv[5]))])
    elif k == "measure":
        p.write(f"plan_measure124_{label}.json", [measure_plan(label, already, profiled=len(sys.argv) > 4 and sys.argv[4] == "profile")])
    elif k == "profile":
        p.write(f"plan_profile124_{label}.json", [profile_plan(label, already)])
