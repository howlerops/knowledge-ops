#!/usr/bin/env python3
"""Spike 0177 step 3: how far the worker's pass clock (`now` of each lease) is behind the wall clock, from the `clock` lines of the local patch in `acct-NAME.jsonl.repin`
(one line a run_once: kind of the job leased, `lag_us` = wall clock after the lease minus the `now` the lease was made at, `t_us` = wall clock).

    python3 -I clock177.py DIR NAME [--json]

Prints the lag p50 / p95 / max over the row and the maximum lag in each 10 s of the row (from the first save), so it can be set beside the refresh time lines."""
import json
import os
import sys


def analyze(d, name):
    acks = []
    p = os.path.join(d, f"{name}.jsonl.acks.jsonl")
    if os.path.exists(p):
        for line in open(p):
            try:
                acks.append(json.loads(line)["t"])
            except (ValueError, KeyError, TypeError):
                pass
    t0 = min(acks) if acks else 0
    rows = []
    fp = os.path.join(d, f"acct-{name}.jsonl.repin")
    if os.path.exists(fp):
        for line in open(fp, errors="replace"):
            if '"ev":"clock"' not in line:
                continue
            try:
                e = json.loads(line)
                rows.append((e["t_us"] / 1e6 - t0, e["lag_us"] / 1e6, e["kind"]))
            except (ValueError, KeyError):
                pass
    lags = sorted(r[1] for r in rows)
    out = {"name": name, "leases": len(rows)}
    if lags:
        out["lag_s"] = {"p50": round(lags[len(lags) // 2], 2), "p95": round(lags[int(0.95 * (len(lags) - 1))], 2), "max": round(lags[-1], 2)}
        b = {}
        for t, lag, k in rows:
            i = int(t // 10) * 10
            b[i] = max(b.get(i, 0), lag)
        out["max_lag_by_10s"] = {str(k): round(v, 1) for k, v in sorted(b.items())}
        out["lag_by_kind_max"] = {}
        for t, lag, k in rows:
            out["lag_by_kind_max"][k] = round(max(out["lag_by_kind_max"].get(k, 0), lag), 1)
    return out


if __name__ == "__main__":
    print(json.dumps(analyze(sys.argv[1], sys.argv[2])))
