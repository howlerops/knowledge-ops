#!/usr/bin/env python3
"""Spike 0171: per pack-refresh job, from what run_row.sh keeps for a row.

    python3 -I refresh171.py DIR NAME [--json]

DIR holds NAME.joblog.csv.gz (lease / requeue / done events of the queue table, from the trigger of jobtrig.sql), NAME.jsonl.acks.jsonl (every acknowledged save) and acct-NAME.jsonl.refresh
(one line per PackBuilder::refresh_keys call from the local patch: lost commits (repins), planning passes, keys planned again, summary calls, wall time).
A job's lane time is the sum of its lease-to-(requeue or done) intervals; a refresh that fails on a lost commit is requeued and leased again later, which is another interval of the same job.
Each interval is matched to the refresh_keys lines that ended inside it."""
import csv
import gzip
import json
import os
import sys


def jl(path):
    out = []
    if not os.path.exists(path):
        return out
    for line in open(path):
        try:
            out.append(json.loads(line, strict=False))
        except ValueError:
            pass
    return out


def jobs(d, name):
    ev = []
    for row in csv.reader(gzip.open(f"{d}/{name}.joblog.csv.gz", "rt")):
        e, at, jid, pos, enq, kind, att, older, plen, ref = (row + [""] * 10)[:10]
        ev.append((float(at), e, jid, kind, int(older) if older else 0, float(enq) if enq else None))
    ev.sort()
    open_ = {}
    out = {}
    for at, e, jid, kind, older, enq in ev:
        if not kind.startswith("pack_refresh"):
            continue
        j = out.setdefault(jid, {"id": jid, "enq": enq, "ivs": [], "older": []})
        if e == "lease":
            open_[jid] = at
            j["older"].append(older)
        elif jid in open_:
            j["ivs"].append((open_.pop(jid), at, e))
    return list(out.values())


def analyze(d, name):
    acks = [a["t"] for a in jl(f"{d}/{name}.jsonl.acks.jsonl")]
    t0 = min(acks) if acks else 0
    refs = jl(f"{d}/acct-{name}.jsonl.refresh")
    for r in refs:
        r["t"] = r["t_end_us"] / 1e6
    res = []
    for j in sorted(jobs(d, name), key=lambda j: j["ivs"][0][0] if j["ivs"] else 0):
        if not j["ivs"]:
            continue
        rows = []
        for a, b, e in j["ivs"]:
            rr = [r for r in refs if a - 0.01 <= r["t"] <= b + 0.01]
            rows.append({"lease": round(a - t0, 1), "lane_s": round(b - a, 1), "end": e,
                         "refresh_calls": len(rr), "ok": [r["ok"] for r in rr], "repins": sum(r["repins"] for r in rr), "passes": sum(r["passes"] for r in rr),
                         "replanned": sum(r["replanned"] for r in rr), "none": sum(r["none"] for r in rr), "calls": sum(r["calls"] for r in rr), "keys": [r["keys"] for r in rr],
                         "ref_dur_s": round(sum(r["dur_us"] for r in rr) / 1e6, 1)})
        res.append({"enq": round(j["enq"] - t0, 1) if j["enq"] else None, "leases": len(rows), "lane_s": round(sum(x["lane_s"] for x in rows), 1),
                    "repins": sum(x["repins"] for x in rows), "replanned": sum(x["replanned"] for x in rows), "calls": sum(x["calls"] for x in rows),
                    "older_passed": j["older"], "runs": rows})
    return {"name": name, "t0": t0, "jobs": res, "refresh_calls": len(refs), "calls_total": sum(r["calls"] for r in refs)}


if __name__ == "__main__":
    r = analyze(sys.argv[1], sys.argv[2])
    if "--json" in sys.argv:
        print(json.dumps(r))
    else:
        print(f"{r['name']}: {len(r['jobs'])} refresh jobs, {r['refresh_calls']} refresh_keys calls, {r['calls_total']} summary calls")
        for j in r["jobs"]:
            print(f"  enq {j['enq']} s: lane {j['lane_s']} s in {j['leases']} lease(s), lost commits {j['repins']}, re-planned {j['replanned']}, model calls {j['calls']}, older jobs passed {j['older_passed']}")
            for x in j["runs"]:
                print(f"     lease {x['lease']} s lane {x['lane_s']} s ({x['end']}) calls {x['refresh_calls']} ok {x['ok']} keys {x['keys']} repins {x['repins']} passes {x['passes']} replanned {x['replanned']} none {x['none']} model {x['calls']}")
