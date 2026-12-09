#!/usr/bin/env python3
"""Spike 0177: pack freshness after a delayed refresh (ADR 0018): for every pack a refresh rebuilt, (the time the refresh finished) minus (the time of the save that made the pack stale).

    python3 -I fresh181.py ACCT.jsonl.fresh [--json]

The file is written by the local patch (spikes/0181-load/port.py, `spike_fresh`): one line per delayed refresh, `t_done_us` (the refresh's last pack written, epoch microseconds), `stale` (for
each pack the refresh covered, the earliest save time, epoch microseconds, of a commit that made it stale: the earliest `captured_at` of the sources the commit derives from) and the
refresh's own time and the probe's. Prints one line per refresh and the distribution over packs: p50, p95, max, share over 60 s."""
import json
import sys


def pct(xs, p):
    xs = sorted(xs)
    if not xs:
        return None
    k = (len(xs) - 1) * p / 100.0
    lo = int(k)
    hi = min(lo + 1, len(xs) - 1)
    return xs[lo] + (xs[hi] - xs[lo]) * (k - lo)


def load(path):
    out = []
    for line in open(path):
        line = line.strip()
        if line:
            out.append(json.loads(line))
    return out


def lags(refreshes, release_us=None):
    """Seconds from the save to the refresh that made the pack fresh; with `release_us` (epoch microseconds) from the later of the save and that moment: the held backlog's
    worker was let go at `release_us`, so the time before it is the harness's pause, not the worker being behind."""
    allv = []
    for r in refreshes:
        allv += [(r["t_done_us"] - (s if release_us is None else max(s, release_us))) / 1e6 for s in r["stale"]]
    return allv


def summary(allv):
    if not allv:
        return {"packs": 0}
    return {"packs": len(allv), "p50": round(pct(allv, 50), 1), "p95": round(pct(allv, 95), 1), "max": round(max(allv), 1), "share_over_60": round(100.0 * sum(1 for v in allv if v > 60) / len(allv), 1),
            "share_over_30": round(100.0 * sum(1 for v in allv if v > 30) / len(allv), 1)}


if __name__ == "__main__":
    rs = load(sys.argv[1])
    rel = None
    if "--release" in sys.argv:
        rel = int(float(sys.argv[sys.argv.index("--release") + 1]) * 1e6)
    rs.sort(key=lambda r: r["t_done_us"])
    t0 = rs[0]["t_done_us"] if rs else 0
    if "--json" in sys.argv:
        print(json.dumps({"from_save": summary(lags(rs)), "from_release": summary(lags(rs, rel)) if rel else None}))
        sys.exit(0)
    for i, r in enumerate(rs):
        v = [(r["t_done_us"] - s) / 1e6 for s in r["stale"]]
        print(f"refresh {i + 1}: done at +{(r['t_done_us'] - t0) / 1e6:6.1f} s, {r['commits']} commits, {len(v)} packs, refresh {r['refresh_us'] / 1e3:7.0f} ms (probe {r['probe_us'] / 1e3:.0f} ms), lag p50 {pct(v, 50):.1f} max {max(v):.1f} s" if v else f"refresh {i + 1}: {r['commits']} commits, no packs")
    print("from the save:   ", json.dumps(summary(lags(rs))))
    if rel:
        print("from the release:", json.dumps(summary(lags(rs, rel))))
