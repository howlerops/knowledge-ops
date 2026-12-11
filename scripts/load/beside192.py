#!/usr/bin/env python3
"""Spec 0192: what the pack refreshes of one row did beside the lane, and what the lane and the model limiter did, from what run_row.sh keeps.

    python3 -I beside192.py DIR NAME [--json]

DIR holds NAME.joblog.csv.gz (the queue's lease / requeue / done events, jobtrig.sql), NAME.jsonl.acks.jsonl (every acknowledged save), acct-NAME.jsonl (one line per job: lane job
records, and for the 0192 binary the refresh jobs' own records, kind `pack_refresh`), acct-NAME.jsonl.refresh (one line per `PackBuilder::refresh_keys` call: keys = packs built, calls =
summary calls, repins, passes, replanned), acct-NAME.jsonl.repin (clock, repin, write and rerun lines).

Per refresh job (times in seconds from the first acknowledged save): enqueued, due (`not_before`), first lease, end (deleted), leases (a job put back is leased again), the seconds from lease
to end, and `beside`: how many of those seconds a lane job (any kind but a refresh, from the lease log: lease to done) was leased. Totals: refresh jobs, leases, done, packs built, summary
calls, re-plans, re-pins, refresh seconds, refresh seconds beside a lane job.
Lane (jobs of kinds other than a refresh): job seconds as the union of lease-to-done intervals, groups, ms a save, and for ingest groups from acct-NAME.jsonl: mean wall, mean limiter wait,
mean model time, mean sources. Refresh job records from acct-NAME.jsonl (0192 binary): count and mean wall, mean limiter wait and model time."""
import csv
import gzip
import json
import os
import sys


def union(iv):
    iv = sorted(iv)
    tot, end, cur = 0.0, None, []
    for a, b in iv:
        if end is None or a > end:
            cur.append([a, b])
            end = b
        else:
            cur[-1][1] = max(cur[-1][1], b)
            end = cur[-1][1]
    return cur


def overlap(a, b, ivs):
    tot = 0.0
    for x, y in ivs:
        s, e = max(a, x), min(b, y)
        if e > s:
            tot += e - s
    return tot


def analyze(d, name):
    acks = [json.loads(l)["t"] for l in open(os.path.join(d, name + ".jsonl.acks.jsonl"))] if os.path.exists(os.path.join(d, name + ".jsonl.acks.jsonl")) else []
    t0 = min(acks) if acks else 0.0
    ev = []
    with gzip.open(os.path.join(d, name + ".joblog.csv.gz"), "rt") as f:
        for r in csv.reader(f):
            # ev, at, id, pos, enq, kind, attempts, older, payload_len, ref, nb
            ev.append({"ev": r[0], "at": float(r[1]), "id": int(r[2]), "enq": float(r[4]) if r[4] else None, "kind": r[5], "nb": float(r[10]) if r[10] else None})
    jobs = {}
    for e in ev:
        j = jobs.setdefault(e["id"], {"kind": e["kind"], "enq": e["enq"], "nb": e["nb"], "iv": [], "open": None, "done": None})
        if e["ev"] == "lease":
            j["open"] = e["at"]
        elif e["ev"] in ("done", "requeue") and j["open"] is not None:
            j["iv"].append((j["open"], e["at"]))
            j["open"] = None
            if e["ev"] == "done":
                j["done"] = e["at"]
        elif e["ev"] == "done":
            j["done"] = e["at"]
    lane_iv = []
    for j in jobs.values():
        if not (j["kind"] or "").startswith("pack_refresh"):
            lane_iv += j["iv"]
    lane_u = union(lane_iv)
    rj = []
    for i, j in sorted(jobs.items(), key=lambda x: (x[1]["iv"][0][0] if x[1]["iv"] else 1e18)):
        if not (j["kind"] or "").startswith("pack_refresh") or not j["iv"]:
            continue
        run_s = sum(b - a for a, b in j["iv"])
        beside = sum(overlap(a, b, lane_u) for a, b in j["iv"])
        rj.append({"kind": j["kind"], "enq": round(j["enq"] - t0, 1) if j["enq"] else None, "due": round(j["nb"] - t0, 1) if j["nb"] else None, "lease": round(j["iv"][0][0] - t0, 1),
                   "end": round(j["done"] - t0, 1) if j["done"] else None, "leases": len(j["iv"]), "run_s": round(run_s, 2), "beside_s": round(beside, 2)})
    out = {"name": name, "t0": t0, "refresh_jobs": rj}
    ref = []
    p = os.path.join(d, f"acct-{name}.jsonl.refresh")
    if os.path.exists(p):
        ref = [json.loads(l) for l in open(p) if l.strip()]
    out["refresh_calls"] = len(ref)
    out["packs_built"] = sum(r.get("keys", 0) for r in ref)
    out["summary_calls"] = sum(r.get("calls", 0) for r in ref)
    out["replans"] = sum(r.get("replanned", 0) for r in ref)
    out["repins"] = sum(r.get("repins", 0) for r in ref)
    out["refresh_failed_calls"] = sum(1 for r in ref if not r.get("ok", True))
    out["refresh_s"] = round(sum(x["run_s"] for x in rj), 2)
    out["refresh_beside_lane_s"] = round(sum(x["beside_s"] for x in rj), 2)
    out["refresh_beside_jobs"] = sum(1 for x in rj if x["beside_s"] > 0.05)
    out["refresh_jobs_n"] = len(rj)
    out["refresh_leases"] = sum(x["leases"] for x in rj)
    out["refresh_done"] = sum(1 for x in rj if x["end"] is not None)
    # lane
    kinds = {}
    for j in jobs.values():
        k = j["kind"] or "?"
        if k.startswith("pack_refresh"):
            continue
        kinds.setdefault(k, []).extend(j["iv"])
    lane_s = {k: round(sum(b - a for a, b in union(v)), 2) for k, v in kinds.items()}
    out["lane_job_s_by_kind"] = lane_s
    out["lane_job_s"] = round(sum(b - a for a, b in lane_u), 2)
    out["saves"] = len(acks)
    out["lane_ms_a_save"] = round(out["lane_job_s"] * 1000 / len(acks), 1) if acks else None
    out["lane_ms_a_save_by_kind"] = {k: round(v * 1000 / len(acks), 1) for k, v in lane_s.items()} if acks else {}
    # pack commits (message `build packs`) that landed while an Ingest job was running: an upper bound of the ingest re-pins a pack commit can have caused
    cp = os.path.join(d, name + ".commitlog.csv.gz")
    if os.path.exists(cp):
        ing = union([iv for j in jobs.values() if (j["kind"] or "") == "Ingest" for iv in j["iv"]])
        pc = []
        with gzip.open(cp, "rt") as f:
            for r in csv.reader(f):
                if r[2] == "build packs":
                    pc.append(float(r[1]))
        out["pack_commits"] = len(pc)
        out["pack_commits_inside_ingest"] = sum(1 for t in pc if any(a <= t <= b for a, b in ing))
    # accounting file
    ap = os.path.join(d, f"acct-{name}.jsonl")
    kinds_acct = {}
    if os.path.exists(ap):
        for l in open(ap):
            try:
                r = json.loads(l)
            except ValueError:
                continue
            if r.get("kind") in (None, "", "idle") or r.get("t_end", 0) / 1e6 < t0:
                continue
            k = r["kind"]
            a = kinds_acct.setdefault(k, {"n": 0, "wall": 0, "limiter": 0, "model": 0, "sources": 0, "stmts": 0})
            a["n"] += 1
            a["wall"] += r["wall"]
            a["limiter"] += r["sum"].get("limiter", 0)
            a["model"] += r["sum"].get("model", 0)
            a["sources"] += r.get("sources", 0)
            a["stmts"] += sum(v[0] for v in r.get("stmts", {}).values())
    out["acct_by_kind"] = {k: {"n": a["n"], "wall_ms": round(a["wall"] / a["n"] / 1000, 1), "limiter_wait_ms": round(a["limiter"] / a["n"] / 1000, 1), "model_ms": round(a["model"] / a["n"] / 1000, 1),
                                "sources": round(a["sources"] / a["n"], 2), "stmts": round(a["stmts"] / a["n"], 1)} for k, a in kinds_acct.items()}
    return out


if __name__ == "__main__":
    r = analyze(sys.argv[1], sys.argv[2])
    print(json.dumps(r) if "--json" in sys.argv else json.dumps(r, indent=1))
