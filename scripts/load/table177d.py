#!/usr/bin/env python3
"""Spike 0177: the tables of the report from the small per-row files in results/0177/ (live177.py, repin177.py, refresh177.py, limiter177.py JSON).

    python3 -I table177d.py DIR mixed NAME=TARGET [...]      one line a mixed row, with the reruns by cause
    python3 -I table177d.py DIR limiter NAME=LIMIT:RATE [...] one line a limiter row
    python3 -I table177d.py DIR refresh NAME [...]            the refresh time lines of a row (enqueued, due, leased, done, what the lane did in between)
    python3 -I table177d.py DIR rows NAME=TARGET [...]        one line a save-only row (acked, queue, claims, lag, lane, pack freshness)
"""
import csv
import gzip
import json
import os
import sys


def load(d, name, kind):
    try:
        return json.load(open(os.path.join(d, f"{name}.{kind}.json")))
    except (OSError, ValueError):
        return {}


def f(x, nd=1):
    return "-" if x is None else (f"{x:.{nd}f}" if isinstance(x, float) else str(x))


def mixed(d, items):
    print("| row (target) | acked / s | queue at end (peak) | claims stored after load (s) | lag p50 / p95 / max (s) | re-pins ok extract / beliefs | reruns (jobs, worst) | lost-attempt s (share of busy lane) | lane busy | ask p50 / p95 (s) | packs fresh max (s), over 60 s |")
    print("|---|---|---|---|---|---|---|---|---|---|---|")
    for name, tgt in items:
        a, r = load(d, name, "analysis"), load(d, name, "repin")
        lg, qe = a.get("claims_lag", {}), a.get("queue_at_load_end", {})
        rp = r.get("repins", {})
        hm = a.get("head_moved", {})
        fr = a.get("fresh", {})
        ask = a.get("ask") or {}
        busy_s = (a.get("refresh_lane", {}).get("window_s") or 0) * (a.get("lane_busy_pct") or 0) / 100.0
        lost = r.get("lost_attempt_s") or 0.0
        r["lost_attempt_share"] = round(100 * lost / busy_s, 1) if busy_s else None
        print(f"| {name} ({tgt}) | {f(a.get('saves_per_s'), 2)} | {f(qe.get('queued'))} ({f(a.get('queue_max_during'))}) | {f(a.get('claims_s'))} | {f(lg.get('p50'))} / {f(lg.get('p95'))} / {f(lg.get('max'))} | "
              f"{rp.get('extract', {}).get('ok', 0)} / {rp.get('beliefs', {}).get('ok', 0)} | {r.get('reruns_total', 0)} ({hm.get('jobs', 0)}, {hm.get('worst', 0)}) | "
              f"{f(r.get('lost_attempt_s'))} ({f(r.get('lost_attempt_share'))} %) | {f(a.get('lane_busy_pct'))} % | {f(ask.get('p50'), 2)} / {f(ask.get('p95'), 2)} | {f(fr.get('max'))}, {f(fr.get('share_over_60'))} % |")
    print()
    print("Reruns and stopped re-pins by cause (message of the commit that was not harmless, node type):")
    for name, tgt in items:
        r = load(d, name, "repin")
        rr = r.get("reruns", {})
        print(f"- {name}: stopped {r.get('stopped_by')}; reruns {json.dumps(rr.get('ingest', {}).get('why')) if rr else '[]'} (re-pins per commit at most {r.get('max_repins_one_commit')})")


def limiter(d, items):
    print("| row | acked saves / s | rounds per detection run (calls) | job wall (ms), sources a job | limiter wait a job (ms) | detection step (ms) | stub peak in flight | claims stored after (s), queue at end (peak) | lag p50 / p95 / max (s) | lane busy | ask p50 / p95 / p99 (s), n | refresh job lane time (s) each | packs fresh max (s) |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for name, tag in items:
        a, lm = load(d, name, "analysis"), load(d, name, "limiter")
        dt = lm.get("detect") or {}
        lg, qe = a.get("claims_lag", {}), a.get("queue_at_load_end", {})
        ask = lm.get("ask") or {}
        fr = a.get("fresh", {})
        print(f"| {name} ({tag}) | {f(a.get('saves_per_s'), 2)} | {f(dt.get('rounds_mean'), 2)} ({f(dt.get('calls_mean'))}, max {f(dt.get('calls_max'))}) | {f(lm.get('job_wall_ms'))}, {f(lm.get('sources_a_job'))} | "
              f"{f(lm.get('limiter_wait_ms_a_job'))} | {f((lm.get('steps_ms') or {}).get('detect'))} | {f(lm.get('stub_peak_in_flight'))} | {f(a.get('claims_s'))}, {f(qe.get('queued'))} ({f(a.get('queue_max_during'))}) | "
              f"{f(lg.get('p50'))} / {f(lg.get('p95'))} / {f(lg.get('max'))} | {f(a.get('lane_busy_pct'))} % | {f(ask.get('p50'), 2)} / {f(ask.get('p95'), 2)} / {f(ask.get('p99'), 2)}, {f(ask.get('n'))} | {a.get('refresh_lane', {}).get('refresh_jobs_s')} | {f(fr.get('max'))} |")


def rows(d, items):
    print("| row (target) | acked / s | queue at end (peak) | claims stored after load (s) | lag p50 / p95 / max (s) | re-pins ok extract / beliefs | reruns | lane busy | pack freshness p50 / p95 / max (s), over 60 s | refresh lane time each (s) |")
    print("|---|---|---|---|---|---|---|---|---|---|")
    for name, tgt in items:
        a, r = load(d, name, "analysis"), load(d, name, "repin")
        lg, qe, fr = a.get("claims_lag", {}), a.get("queue_at_load_end", {}), a.get("fresh", {})
        rp = r.get("repins", {})
        print(f"| {name} ({tgt}) | {f(a.get('saves_per_s'), 2)} | {f(qe.get('queued'))} ({f(a.get('queue_max_during'))}) | {f(a.get('claims_s'))} | {f(lg.get('p50'))} / {f(lg.get('p95'))} / {f(lg.get('max'))} | "
              f"{rp.get('extract', {}).get('ok', 0)} / {rp.get('beliefs', {}).get('ok', 0)} | {r.get('reruns_total', 0)} | {f(a.get('lane_busy_pct'))} % | "
              f"{f(fr.get('p50'))} / {f(fr.get('p95'))} / {f(fr.get('max'))}, {f(fr.get('share_over_60'))} % | {a.get('refresh_lane', {}).get('refresh_jobs_s')} |")


def refreshtab(d, names):
    print("| row | refresh | enqueued (s) | due (s), due minus enqueued | leased (s) | done (s) | leased after due (s) | leased after enqueue (s) | lane time (s) | lane busy between due and lease, job running at due | clock lag at that lease (max in the row, s) |")
    print("|---|---|---|---|---|---|---|---|---|---|---|")
    for name in names:
        x = load(d, name, "refresh2")
        c = load(d, name, "clock")
        for i, j in enumerate(x.get("jobs", []), 1):
            b = j.get("between") or {}
            run = b.get("running_at_due")
            print(f"| {name} | {i} | {f(j.get('enq'))} | {f(j.get('due'))}, {f(j['due'] - j['enq']) if j.get('due') is not None and j.get('enq') is not None else '-'} | {f(j.get('lease'))} | {f(j.get('done'))} | {f(j.get('late_s'))} | {f(j.get('after_enq_s'))} | {f(j.get('lane_s'))} | "
                  f"{f(b.get('lane_busy_share'), 2) if b else '-'}, {(run['kind'] + ' ' + str(run['len_s']) + ' s') if run else 'none'} | {f((c.get('lag_s') or {}).get('max'))} |")


def refresh(d, names):
    for name in names:
        x = load(d, name, "refresh2")
        if not x:
            x = load(d, name, "refresh")
        print(f"{name}:")
        for j in x.get("jobs", []):
            runs = j.get("runs", [])
            lease = runs[0]["lease"] if runs else None
            print(f"  enqueued {j.get('enq')} s, due {j.get('due')} s, leased {lease} s ({f((lease - j['enq']) if lease is not None and j.get('enq') is not None else None)} s after enqueue, {f((lease - j['due']) if lease is not None and j.get('due') is not None else None)} s after due), "
                  f"lane {j.get('lane_s')} s, done {j.get('done')} s, older jobs passed {j.get('older_passed')}, between due and lease: {j.get('between')}")


if __name__ == "__main__":
    d, kind = sys.argv[1], sys.argv[2]
    items = [tuple(a.split("=", 1)) if "=" in a else (a, "") for a in sys.argv[3:]]
    {"mixed": mixed, "limiter": limiter, "rows": rows, "refreshtab": lambda d, i: refreshtab(d, [n for n, _ in i])}.get(kind, lambda d, i: refresh(d, [n for n, _ in i]))(d, items)
