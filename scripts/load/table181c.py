#!/usr/bin/env python3
"""Spike 0177: the live table of the report, one line a row, from `NAME.analysis.json` (live181.py), `NAME.repin.json` (repin181.py) and `NAME.refresh.json` in a results directory.

    python3 -I table181c.py DIR NAME=TARGET [...]            e.g. z7=7.5   (rows in the order given)
    python3 -I table181c.py DIR --causes NAME [...]           the reruns of each row by cause

Columns: acked saves a second, queue at the end of the load (peak), claims stored after the load, packs fresh after the load, claims lag p50 / p95 / max and the share over 60 s,
re-pins (ok) extraction / detection / beliefs, re-pins stopped by a commit that was not harmless (by kind), worker reruns (jobs, worst a job), jobs that gave up, lost-attempt time
and its share of the busy lane (lane busy = share of the window from the first save to the last non-refresh job, from the queue's lease log), pack freshness."""
import json
import os
import sys


def load(d, name, kind):
    p = os.path.join(d, f"{name}.{kind}.json")
    try:
        return json.load(open(p))
    except (OSError, ValueError):
        return {}


def f(x, nd=1):
    return "-" if x is None else (f"{x:.{nd}f}" if isinstance(x, float) else str(x))


def row(d, name, tgt):
    a, r = load(d, name, "analysis"), load(d, name, "repin")
    lg = a.get("claims_lag", {})
    fr = a.get("fresh", {})
    rl = a.get("refresh_lane", {})
    win = rl.get("window_s") or 0
    busy = (a.get("lane_busy_pct") or 0) / 100.0 * win
    rp = r.get("repins", {})
    ok = [rp.get(k, {}).get("ok", 0) for k in ("extract", "detect", "beliefs")]
    stop = {k: rp.get(k, {}).get("stopped", 0) for k in ("extract", "detect", "beliefs")}
    rr = r.get("reruns", {})
    ing = rr.get("ingest", {})
    hm = a.get("head_moved", {})
    others = {k: v["n"] for k, v in rr.items() if k != "ingest"}
    lost = r.get("lost_attempt_s", 0)
    qe = a.get("queue_at_load_end", {}).get("queued")
    return (f"| {name} | {tgt} | {f(a.get('saves_per_s'), 2)} | {qe} ({a.get('queue_max_during')}) | {f(a.get('claims_s'))} | {f(a.get('idle_s'))} | "
            f"{f(lg.get('p50'))}, {f(lg.get('p95'))}, {f(lg.get('max'))} / {f(lg.get('over60'))} % | "
            f"{ok[0]} / {ok[1]} / {ok[2]} | {', '.join(f'{k} {v}' for k, v in stop.items() if v) or '0'} | "
            f"{r.get('reruns_total', 0)} ({hm.get('jobs', 0)}, {hm.get('worst', 0)}){(' other ' + str(others)) if others else ''} | {sum(v.get('gave_up', 0) for v in rr.values())} | "
            f"{f(lost)} s of {f(busy)} s ({f(100.0 * lost / busy if busy else None)} %) | "
            f"{f(fr.get('p50'))} / {f(fr.get('p95'))} / {f(fr.get('max'))}, {f(fr.get('share_over_60'))} % |")


if __name__ == "__main__":
    d = sys.argv[1]
    if sys.argv[2] == "--causes":
        for n in sys.argv[3:]:
            r = load(d, n, "repin")
            print(f"**{n}**: stopped re-pins by kind and cause:")
            for k, w, c in r.get("stopped_by", []):
                print(f"  - {k}: {w} x {c}")
            for kind, v in r.get("reruns", {}).items():
                print(f"  - reruns of {kind}: {v['n']} (gave up {v['gave_up']}), lost attempts {v['lost_attempt_s']} s, p50 {v['attempt_p50_s']} s")
                for w, c in v["why"]:
                    print(f"      {c} x {w}")
        sys.exit(0)
    if sys.argv[2] == "--cost":
        print("| row | re-pins extraction (rewrite ms each, check ms each) | re-pins beliefs (rewrite ms each) | time writing again + checks (s) | share of busy lane | most re-pins one commit needed |")
        print("|---|---|---|---|---|---|")
        for n in sys.argv[3:]:
            a, r = load(d, n, "analysis"), load(d, n, "repin")
            c = r.get("repin_cost", {})
            e, b = c.get("extract", {}), c.get("beliefs", {})
            tot = sum(v.get("rewrite_s", 0) + v.get("check_s", 0) for v in c.values())
            busy = (a.get("lane_busy_pct") or 0) / 100.0 * (a.get("refresh_lane", {}).get("window_s") or 0)
            print(f"| {n} | {e.get('rewrites', 0)} ({f(e.get('rewrite_ms_each'))}, {f(e.get('check_ms_each'))}) | {b.get('rewrites', 0)} ({f(b.get('rewrite_ms_each'))}) | {tot:.1f} | {f(100.0 * tot / busy if busy else None)} % | {', '.join(f'{k} {v}' for k, v in r.get('max_repins_one_commit', {}).items() if k != 'detect')} |")
        sys.exit(0)
    print("| row | target | acked saves/s | queue at load end (peak) | claims stored after load (s) | packs fresh after load (s) | claims lag p50, p95, max / over 60 s | re-pins ok: extraction / detection / beliefs | re-pins stopped | worker reruns (jobs, worst) | gave up | lost-attempt time of busy lane | pack freshness p50 / p95 / max, over 60 s |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for x in sys.argv[2:]:
        n, _, t = x.partition("=")
        print(row(d, n, t))
