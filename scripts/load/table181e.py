#!/usr/bin/env python3
"""Spec 0181: the report's tables from results/0181/ (what summ_row.sh kept for each row).

    python3 -I table181e.py live NAME [NAME ...]      a live row a line: saves, queue, claims stored, packs fresh, claims lag, lane, CPU, pack freshness (0177's columns)
    python3 -I table181e.py refresh NAME [...]        per row: the pack refreshes (jobs, leases, done, packs built, summary calls, re-plans, re-pins, seconds, seconds beside a lane job, lease minus due)
    python3 -I table181e.py lane NAME [...]           lane ms a save by job kind, ingest job wall and limiter wait, re-pins and reruns, commits by message
    python3 -I table181e.py ask NAME [...]            the ask client's latency (mixed rows)
    python3 -I table181e.py correct NAME [...]        the end-of-row correctness read (check181.py)
"""
import json
import os
import sys

D = os.path.join(os.path.dirname(os.path.abspath(__file__)), "results", "0181")
BEFORE = "/var/tmp/ko-load181/res"


def J(name, suffix):
    for base in (D, BEFORE):
        p = os.path.join(base, f"{name}.{suffix}")
        if os.path.exists(p):
            try:
                return json.load(open(p))
            except ValueError:
                return None
    return None


def level(name):
    for base in (D, BEFORE):
        p = os.path.join(base, name + ".jsonl")
        if os.path.exists(p):
            for l in open(p):
                if '"event": "level"' in l:
                    return json.loads(l)
    return None


def beside(name):
    import beside181
    for base in (BEFORE, D):
        if os.path.exists(os.path.join(base, name + ".joblog.csv.gz")):
            return beside181.analyze(base, name)
    return None


def f(x, n=1):
    return "-" if x is None else (f"{x:.{n}f}" if isinstance(x, float) else str(x))


def live(names):
    print("| row | acked saves/s | save p50 / p95 (ms) | queue at end (peak) | claims stored after load (s) | packs fresh after load (s) | claims lag p50, p95, max (s) | lane busy (job s / window) | ingest groups | server / PG CPU avg | pack freshness p50 / p95 / max (s), share over 60 s |")
    print("|---|---|---|---|---|---|---|---|---|---|---|")
    for n in names:
        a = J(n, "analysis.json")
        lv = level(n)
        if not a:
            print(f"| {n} | missing |")
            continue
        q = a.get("queue_at_load_end") or {}
        cl = a.get("claims_lag") or {}
        fr = a.get("fresh") or {}
        p = a.get("save_p50_p95") or [None, None]
        b = J(n, "beside.json")
        lane = "-"
        if b:
            win = (lv or {}).get("secs", 120) or 120
            lane = f"{b['lane_job_s']:.0f} s of {win + 2:.0f}"
        print(f"| {n} | {f(a.get('saves_per_s'), 2)} | {f(p[0] * 1000 if p[0] is not None else None, 0)} / {f(p[1] * 1000 if p[1] is not None else None, 0)} | {q.get('queued', '-')} ({a.get('queue_max_during')}) | {f(a.get('claims_s'))} | {f(a.get('idle_s'))} | "
              f"{f(cl.get('p50'))}, {f(cl.get('p95'))}, {f(cl.get('max'))} | {lane} ({f(a.get('lane_busy_pct'))} % lane+refresh) | {(a.get('log') or {}).get('ingest_groups')} | {f((lv or {}).get('server_cpu_avg_pct'), 0)} % / {f((lv or {}).get('pg_cpu_pct'), 0)} % | "
              f"{f(fr.get('p50'))} / {f(fr.get('p95'))} / {f(fr.get('max'))}, {f(fr.get('share_over_60'))} % |")


def refresh(names):
    print("| row | refresh jobs | leases | done | packs built | summary calls | re-plans | re-pins | refresh seconds | beside a lane job (s, jobs) | lease minus due, mean / max (s) |")
    print("|---|---|---|---|---|---|---|---|---|---|---|")
    for n in names:
        b = J(n, "beside.json")
        if not b:
            print(f"| {n} | missing |")
            continue
        late = [x["lease"] - x["due"] for x in b["refresh_jobs"] if x["due"] is not None and x["leases"] == 1]
        print(f"| {n} | {b['refresh_jobs_n']} | {b['refresh_leases']} | {b['refresh_done']} | {b['packs_built']} | {b['summary_calls']} | {b['replans']} | {b['repins']} | {f(b['refresh_s'])} | {f(b['refresh_beside_lane_s'])}, {b['refresh_beside_jobs']} | "
              f"{f(sum(late) / len(late) if late else None)} / {f(max(late) if late else None)} |")


def capacity(names):
    """How far one lane is from 50 saves a second (20 ms of lane time a save): lane ms a save (the lane's jobs; for the old binary the refreshes held the lane too, for the new one they run beside it)."""
    print("| row | latency | lane ms a save (lane jobs only) | refresh ms a save | lane ms a save with refresh in it | saves a second one lane can do (lane jobs only / with refresh) | times over the 20 ms of 50 saves a second (lane jobs only / with refresh) |")
    print("|---|---|---|---|---|---|---|")
    for n in names:
        b = J(n, "beside.json") or beside(n)
        if not b:
            print(f"| {n} | missing |")
            continue
        lat = "0.2 s" if n.startswith(("s", "l", "y", "hl", "e")) else "0"
        lane_ms = b["lane_job_s"] * 1000 / b["saves"]
        ref_ms = b["refresh_s"] * 1000 / b["saves"]
        print(f"| {n} | {lat} | {lane_ms:.0f} | {ref_ms:.0f} | {lane_ms + ref_ms:.0f} | {1000 / lane_ms:.1f} / {1000 / (lane_ms + ref_ms):.1f} | {lane_ms / 20:.1f} / {(lane_ms + ref_ms) / 20:.1f} |")


def timeline(names):
    print("| row | refresh | enqueued (s) | due (s) | leased (s) | ended (s) | seconds | of which a lane job was leased | leases |")
    print("|---|---|---|---|---|---|---|---|---|")
    for n in names:
        b = J(n, "beside.json")
        if not b:
            print(f"| {n} | missing |")
            continue
        for i, x in enumerate(b["refresh_jobs"], 1):
            print(f"| {n} | {i} | {f(x['enq'])} | {f(x['due'])} | {f(x['lease'])} | {f(x['end'])} | {f(x['run_s'])} | {f(x['beside_s'])} | {x['leases']} |")


def lane(names):
    print("| row | lane ms a save: Ingest / Remember / Tick / refresh | ingest job wall (ms) | limiter wait a job (ms) | model calls a job | re-pins ok (extract, beliefs) | worker reruns | stub peak in flight |")
    print("|---|---|---|---|---|---|---|---|")
    for n in names:
        b = J(n, "beside.json")
        li = J(n, "limiter.json") or {}
        rp = J(n, "repin.json") or {}
        if not b:
            print(f"| {n} | missing |")
            continue
        k = b["lane_ms_a_save_by_kind"]
        refms = round(b["refresh_s"] * 1000 / b["saves"], 1) if b["saves"] else None
        rps = rp.get("repins", {})
        print(f"| {n} | {f(k.get('Ingest'))} / {f(k.get('Remember'))} / {f(k.get('Tick'))} / {f(refms)} | {f(li.get('job_wall_ms'), 0)} | {f(li.get('limiter_wait_ms_a_job'), 0)} | {f(li.get('model_calls_a_job'))} | "
              f"{rps.get('extract', {}).get('ok', 0)}, {rps.get('beliefs', {}).get('ok', 0)} | {rp.get('reruns_total', 0)} | {li.get('stub_peak_in_flight')} |")


def steps(names):
    """ms a save by step: the lane's own seconds (the lease log) by kind, split by the accounting sample's step shares; re-pin rewrites from the re-pin lines; the rest is `other`."""
    import steps181
    print("| row | lane ms a save (Ingest + Remember + Tick) | extraction (model call + writes) | detection | beliefs | affected_by, sweep, mark, trigger | of which re-pin rewrites (extract + beliefs; inside the two columns before) | Remember (reads, calls, writes) | other (leases, commits outside steps, waits) | refresh beside (ms a save) |")
    print("|---|---|---|---|---|---|---|---|---|---|")
    for n in names:
        base = BEFORE if os.path.exists(os.path.join(BEFORE, n + ".joblog.csv.gz")) else D
        try:
            st = steps181.analyze(base, n)
        except Exception as e:  # noqa: BLE001
            print(f"| {n} | {e} |")
            continue
        rp = J(n, "repin.json") or {}
        b = beside(n)
        saves = st["saves"] or 1
        ing = st["kinds"].get("ingest", {})
        rem = st["kinds"].get("remember", {})
        ref = st["kinds"].get("pack_refresh", {})
        isv = ing.get("steps_ms_a_save", {})
        rsv = rem.get("steps_ms_a_save", {})
        k = b["lane_ms_a_save_by_kind"]
        lane_total = sum(v for kk, v in k.items())
        rew = sum(v.get("rewrite_s", 0) for v in (rp.get("repin_cost") or {}).values() if v) * 1000 / saves
        rew_x = ((rp.get("repin_cost") or {}).get("extract") or {}).get("rewrite_s", 0) * 1000 / saves
        rew_b = ((rp.get("repin_cost") or {}).get("beliefs") or {}).get("rewrite_s", 0) * 1000 / saves
        other_i = isv.get("affected_by", 0) + isv.get("sweep", 0) + isv.get("mark_ingested", 0) + isv.get("trigger_since", 0) + isv.get("index_since", 0)
        acc = isv.get("extract", 0) + isv.get("detect", 0) + isv.get("beliefs", 0) + other_i + sum(rsv.values())
        refms = round(b["refresh_s"] * 1000 / saves, 1)
        print(f"| {n} | {lane_total:.0f} | {f(isv.get('extract'))} | {f(isv.get('detect'))} | {f(isv.get('beliefs'))} | {other_i:.1f} | {rew:.1f} ({rew_x:.1f} + {rew_b:.1f}) | {sum(rsv.values()):.1f} "
              f"({rsv.get('rg_reads', 0):.1f}, {rsv.get('rg_calls', 0):.1f}, {rsv.get('rg_writes', 0):.1f}) | {lane_total - acc:.1f} | {refms} |")


def ask(names):
    print("| row | ask p50 / p95 (s), n | chat_ask p50 / p95 | capture_save p50 / p95 |")
    print("|---|---|---|---|")
    for n in names:
        lv = level(n) or {}
        ops = lv.get("ops", {})
        def g(k):
            o = ops.get(k)
            return f"{f(o['p50'], 3)} / {f(o['p95'], 3)}" + (f", {o['ok']}" if k == "ask" else "") if o else "-"
        print(f"| {n} | {g('ask')} | {g('chat_ask')} | {g('capture_save')} |")


def correct(names):
    print("| row | acked | missing | leaks | failed or dead jobs | unfinished other than refresh | refreshes left in table | refresh requeues, without successor | claims never readable (probe) |")
    print("|---|---|---|---|---|---|---|---|---|")
    for n in names:
        c = J(n, "check.json")
        if not c:
            print(f"| {n} | missing |")
            continue
        v = c.get("verify") or (J(n, "analysis.json") or {}).get("verify") or {}
        ar = c.get("ack_to_readable") or {}
        print(f"| {n} | {v.get('acked_chat')} | {v.get('missing')} | {v.get('leaks')} | {len(c.get('dead_or_failed', []))} (dead {c.get('jobs_by_state', {}).get('dead', 0)}) | {c.get('non_refresh_unfinished')} | {len(c.get('refresh_in_table', []))} | "
              f"{c.get('refresh_requeues')}, {c.get('refresh_requeue_without_successor')} | {ar.get('never_readable')} of {ar.get('sampled')} |")


if __name__ == "__main__":
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    globals()[sys.argv[1]](sys.argv[2:])
