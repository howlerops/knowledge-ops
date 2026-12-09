#!/usr/bin/env python3
"""Spike 0174: re-pins, worker reruns and their cause, and lost-attempt time for one row, from `acct-NAME.jsonl.repin` (the local accounting patch) and `acct-NAME.jsonl` (lane time of
every run_once).

    python3 -I repin174.py DIR NAME [--json]

Lines of `.repin`:  repin  {k: extract|detect|beliefs, ok, check_us, why}   one per head loss at a job's own commit (ok: harmless, written again on the new head; not ok: `why`
                                                                         = reason|message of the commit that was not harmless[|type])
                    write  {k, n, us, stmts, moved}                       every attempt to write a window / detection / belief commit (n = how many re-pins before it)
                    rerun  {kind, lost, attempt_us, gave_up, why}         the worker ran the job again (lost attempt = from the start of the attempt to the HeadMoved)
Lane busy time is the sum of `wall` of the non-idle run_once records at or after the first acknowledged save (acct-NAME.jsonl). Lost attempts are the reruns' attempt_us."""
import collections
import json
import os
import sys


def jl(path):
    out = []
    if not os.path.exists(path):
        return out
    for line in open(path, errors="replace"):
        try:
            out.append(json.loads(line, strict=False))
        except ValueError:
            pass
    return out


def analyze(d, name):
    base = os.path.join(d, f"acct-{name}.jsonl")
    ev = jl(base + ".repin")
    acct = jl(base)
    acks = jl(os.path.join(d, name + ".jsonl.acks.jsonl"))
    t_first = min((a["t"] for a in acks if a.get("kind") == "save" and a.get("t")), default=None) if acks else None
    if t_first is None and acks:
        t_first = min((a["t"] for a in acks if a.get("t")), default=None)
    out = {"name": name}
    rp = collections.defaultdict(lambda: collections.Counter())
    for e in ev:
        if e["ev"] == "repin":
            rp[e["k"]]["ok" if e["ok"] else "stopped"] += 1
    out["repins"] = {k: dict(v) for k, v in rp.items()}
    why = collections.Counter()
    for e in ev:
        if e["ev"] == "repin" and not e["ok"]:
            why[(e["k"], e.get("why", ""))] += 1
    out["stopped_by"] = [[k, w, n] for (k, w), n in why.most_common(30)]
    rr = collections.defaultdict(list)
    for e in ev:
        if e["ev"] == "rerun":
            rr[e["kind"]].append(e)
    out["reruns"] = {}
    for kind, es in rr.items():
        c = collections.Counter(e["why"] or "(none: no re-pin check ran, the loss was at another commit)" for e in es)
        out["reruns"][kind] = {"n": len(es), "gave_up": sum(1 for e in es if e["gave_up"]), "lost_attempt_s": round(sum(e["attempt_us"] for e in es) / 1e6, 1),
                               "attempt_p50_s": round(sorted(e["attempt_us"] for e in es)[len(es) // 2] / 1e6, 3), "why": [[w, n] for w, n in c.most_common(15)]}
    # cost of writing again: attempts with n > 0 (the window's reads again, the statements, the commit) and the checks
    cost = collections.defaultdict(lambda: {"attempts": 0, "us": 0, "stmts": 0, "first_n": 0, "first_us": 0, "first_stmts": 0, "check_n": 0, "check_us": 0, "moved": 0})
    for e in ev:
        if e["ev"] == "write":
            c = cost[e["k"]]
            if e["n"] > 0:
                c["attempts"] += 1
                c["us"] += e["us"]
                c["stmts"] += e["stmts"]
            else:
                c["first_n"] += 1
                c["first_us"] += e["us"]
                c["first_stmts"] += e["stmts"]
            if e["moved"]:
                c["moved"] += 1
        elif e["ev"] == "repin":
            c = cost[e["k"]]
            c["check_n"] += 1
            c["check_us"] += e.get("check_us", 0)
    out["repin_cost"] = {k: {"rewrites": v["attempts"], "rewrite_s": round(v["us"] / 1e6, 2), "rewrite_stmts": v["stmts"],
                             "rewrite_ms_each": round(v["us"] / 1e3 / v["attempts"], 1) if v["attempts"] else None,
                             "rewrite_stmts_each": round(v["stmts"] / v["attempts"], 1) if v["attempts"] else None,
                             "checks": v["check_n"], "check_s": round(v["check_us"] / 1e6, 2), "check_ms_each": round(v["check_us"] / 1e3 / v["check_n"], 1) if v["check_n"] else None,
                             "first_writes": v["first_n"], "first_write_ms_each": round(v["first_us"] / 1e3 / v["first_n"], 1) if v["first_n"] else None,
                             "first_write_stmts_each": round(v["first_stmts"] / v["first_n"], 1) if v["first_n"] else None, "lost_writes": v["moved"]} for k, v in cost.items()}
    # lane busy
    busy = collections.Counter()
    nj = collections.Counter()
    for a in acct:
        if a.get("kind") == "idle":
            continue
        if t_first is not None and a["t_end"] / 1e6 < t_first:
            continue
        busy[a["kind"]] += a["wall"]
        nj[a["kind"]] += 1
    tot = sum(busy.values())
    out["lane_busy_s"] = {k: round(v / 1e6, 1) for k, v in busy.items()}
    out["lane_busy_total_s"] = round(tot / 1e6, 1)
    out["run_once_by_kind"] = dict(nj)
    lost = sum(e["attempt_us"] for e in ev if e["ev"] == "rerun")
    out["lost_attempt_s"] = round(lost / 1e6, 1)
    out["lost_attempt_share"] = round(100.0 * lost / tot, 1) if tot else None
    lost_ing = sum(e["attempt_us"] for e in ev if e["ev"] == "rerun" and e["kind"] == "ingest")
    out["lost_attempt_ingest_s"] = round(lost_ing / 1e6, 1)
    mx = collections.defaultdict(int)
    for e in ev:
        if e["ev"] == "write":
            mx[e["k"]] = max(mx[e["k"]], e["n"])
    out["max_repins_one_commit"] = dict(mx)
    out["reruns_total"] = sum(1 for e in ev if e["ev"] == "rerun")
    return out


if __name__ == "__main__":
    r = analyze(sys.argv[1], sys.argv[2])
    if "--json" in sys.argv:
        print(json.dumps(r))
    else:
        print(json.dumps(r, indent=1))
