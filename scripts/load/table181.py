#!/usr/bin/env python3
"""Spike 0177: the live-row tables of the report.

    python3 -I table181.py DIR LABEL=NAME[:TARGET] ...      e.g. r7=r7:7.5

Prints (1) the keep-up table, (2) the queue every 5 s thinned to 15 s, (3) the refresh account."""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import live181  # noqa: E402


def f(x, nd=1):
    return "-" if x is None else (f"{x:.{nd}f}" if isinstance(x, float) else str(x))


def dd(d, k=("p50", "p95", "max")):
    return " / ".join(f(d.get(x)) for x in k) if d.get("n") else "-"


if __name__ == "__main__":
    d = sys.argv[1]
    rows = []
    for a in sys.argv[2:]:
        lab, rest = a.split("=")
        name, _, tgt = rest.partition(":")
        rows.append((lab, tgt, live181.analyze(d, name)))
    print("| row | target saves/s | acked saves/s | saves | queue at load end | peak queue | claims stored after load (s) | packs fresh after load (s) | whole rebuilds | catch-ups applied / current | head-moved reruns, ingest (jobs, worst) | head-moved reruns, refresh | claims lag p50 / p95 / max (s) | share over 60 s |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for lab, tgt, o in rows:
        lg = o["log"]
        rb = {k.split(":")[1]: v for k, v in lg.items() if k.startswith("rebuilt:")}
        print(f"| {lab} | {tgt} | {f(o['saves_per_s'], 2)} | {o['saves_acked']} | {o.get('queue_at_load_end', {}).get('queued')} | {o.get('queue_max_during')} | {f(o['claims_s'])} | {f(o['idle_s'])} | "
              f"{sum(rb.values())}{(' (' + ', '.join(f'{k} {v}' for k, v in rb.items()) + ')') if rb else ''} | {lg.get('catchup_applied', 0)} / {lg.get('catchup_current', 0)} | "
              f"{lg.get('head_moved_reruns', 0)} ({o['head_moved']['jobs']}, {o['head_moved']['worst']}) | {lg.get('head_moved_reruns_refresh', 0)} | {dd(o['claims_lag'])} | {f(o['claims_lag'].get('over60'))} % |")
    print()
    print("| row | packs | refreshes | pack freshness p50 / p95 / max (s) | share over 60 s | refresh job lane time (s, each, lease to done) | share of the lane, first save to last claims | lane busy | refreshes ahead of older jobs |")
    print("|---|---|---|---|---|---|---|---|---|")
    for lab, tgt, o in rows:
        fr = o.get("fresh", {})
        rl = o.get("refresh_lane", {})
        rf = o["refresh_leases"]
        print(f"| {lab} | {fr.get('packs')} | {o.get('fresh_refreshes')} | {f(fr.get('p50'))} / {f(fr.get('p95'))} / {f(fr.get('max'))} | {f(fr.get('share_over_60'))} % | {rl.get('refresh_jobs_s')} | {f(rl.get('share_pct'))} % of {f(rl.get('window_s'))} s | {f(o.get('lane_busy_pct'))} % | {rf['ahead_of_older']} of {rf['n']} (older jobs passed: {rf['older_passed_total']}) |")
    print()
    print("Queue (jobs queued) over the load, every 15 s from the first save:")
    for lab, tgt, o in rows:
        tr = o.get("queue_trace") or []
        print(f"- {lab}: " + ", ".join(f"{t}s {n}" for t, n in tr if t % 15 < 5 and t >= 0) + f"; at load end {o.get('queue_at_load_end', {}).get('queued')}")
