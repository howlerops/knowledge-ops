#!/usr/bin/env python3
"""Spec 0190: what a purge did to the tenant's lane, from the job log of one row (`spike_joblog`, see jobtrig.sql).

    python3 -I purge190.py RES_DIR NAME [--json]

Reads RES_DIR/NAME.joblog.csv.gz (ev, at, id, pos, enq, kind, attempts, older, payload_len, ref, nb). A hold is the time from a
job's `lease` to its `done` (or `requeue`). The lane is held by every kind except `pack_refresh*` (ADR 0019). Prints, per kind: runs,
longest hold, total hold; then, for the purge's kinds, each run; then the delay of `ingest` jobs (lease minus enqueue) that were
queued while a purge held the lane, against the others. Counts and seconds only, no text."""
import csv
import gzip
import json
import statistics
import sys


def load(path):
    rows = []
    with gzip.open(path, "rt") as f:
        for r in csv.reader(f):
            if len(r) < 11:
                continue
            ev, at, jid, pos, enq, kind = r[0], float(r[1]), int(r[2]), r[3], r[4], r[5]
            rows.append({"ev": ev, "at": at, "id": jid, "enq": float(enq) if enq else None, "kind": kind})
    return rows


def holds(rows):
    """[(kind, id, lease_at, end_at, end_ev, enq)] for every lease that ended."""
    open_ = {}
    out = []
    for r in rows:
        if r["ev"] == "lease":
            open_[r["id"]] = r
        elif r["ev"] in ("done", "requeue") and r["id"] in open_:
            s = open_.pop(r["id"])
            out.append((s["kind"], s["id"], s["at"], r["at"], r["ev"], s["enq"]))
    return out


def pct(xs, p):
    if not xs:
        return None
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(round(p * (len(xs) - 1))))]


def main(res, name, as_json):
    rows = load(f"{res}/{name}.joblog.csv.gz")
    hs = holds(rows)
    by_kind = {}
    for k, _, a, b, _, _ in hs:
        by_kind.setdefault(k, []).append(b - a)
    out = {"kinds": {k: {"runs": len(v), "longest_s": round(max(v), 3), "total_s": round(sum(v), 3)} for k, v in sorted(by_kind.items())}}
    lane = [h for h in hs if not h[0].lower().startswith("packrefresh") and not h[0].lower().startswith("pack_refresh")]
    purges = [h for h in lane if h[0].lower() in ("purgeerased", "purge_erased")]
    out["purge_runs"] = [{"id": h[1], "start": round(h[2], 2), "hold_s": round(h[3] - h[2], 3), "end": h[4]} for h in purges]
    windows = [(h[2], h[3]) for h in purges]
    in_purge, other = [], []
    for k, _, a, b, ev, enq in hs:
        if k.lower() != "ingest" or enq is None or ev != "done":
            continue
        wait = a - enq
        (in_purge if any(w0 <= enq <= w1 for w0, w1 in windows) else other).append(wait)
    for label, xs in (("ingest_wait_queued_during_purge", in_purge), ("ingest_wait_otherwise", other)):
        out[label] = {"n": len(xs), "median_s": round(statistics.median(xs), 2) if xs else None, "p95_s": round(pct(xs, 0.95), 2) if xs else None, "max_s": round(max(xs), 2) if xs else None}
    # the lane as a whole: stretches with no lane job leased are idle; the longest single lane hold of any kind
    out["longest_lane_hold"] = max(((h[0], round(h[3] - h[2], 3)) for h in lane), key=lambda x: x[1], default=None)
    if as_json:
        print(json.dumps(out))
        return
    print("kind                 runs  longest_s   total_s")
    for k, v in out["kinds"].items():
        print(f"{k:20s} {v['runs']:5d} {v['longest_s']:10.3f} {v['total_s']:9.3f}")
    print("purge runs:", out["purge_runs"])
    print("ingest queued during a purge:", out["ingest_wait_queued_during_purge"])
    print("ingest otherwise:", out["ingest_wait_otherwise"])
    print("longest lane hold:", out["longest_lane_hold"])


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2], "--json" in sys.argv)
