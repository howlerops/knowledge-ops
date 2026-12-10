#!/usr/bin/env python3
"""Spike 0177: one live row (or the held backlog) from what spikes/0177-load/run_row.sh keeps for it.

    python3 -I live177.py DIR NAME [--json]

DIR holds NAME.jsonl (the level record), NAME.jsonl.acks.jsonl (every acknowledged save: token, capture id, epoch time), NAME.queue.txt (queue length every 5 s), NAME.joblog.csv.gz
(the queue's lease / done / requeue events from a trigger on the harness database), NAME.claims.csv.gz and NAME.turns.csv.gz (token to the source a claim derives from and to the
Remember job's turn), NAME.server.log.gz, and acct-NAME.jsonl (+ .fresh) from the accounting binary (KO_ACCT_FILE).

Prints per row: saves a second, queue every 5 s and at the end, drain time, whole rebuilds by reason, catch-ups, head-moved reruns (count, worst lost a job), for each save (time its claims
were stored) minus (time acknowledged) (p50, p95, max, share over 60 s), pack freshness, the lane time by job kind and the refreshes that ran ahead of older jobs."""
import collections
import csv
import gzip
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fresh177  # noqa: E402

ANSI = re.compile(r"\x1b\[[0-9;]*m")


def pct(xs, p):
    return fresh177.pct(xs, p)


def dist(xs):
    if not xs:
        return {"n": 0}
    return {"n": len(xs), "p50": round(pct(xs, 50), 1), "p95": round(pct(xs, 95), 1), "max": round(max(xs), 1), "over60": round(100.0 * sum(1 for v in xs if v > 60) / len(xs), 1)}


def jl(path):
    out = []
    for line in open(path):
        try:
            out.append(json.loads(line, strict=False))
        except ValueError:
            pass
    return out


def openr(path):
    return gzip.open(path, "rt") if path.endswith(".gz") else open(path)


def ts_of(line):
    import datetime
    m = re.match(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d+)Z", line)
    if not m:
        return None
    return datetime.datetime.fromisoformat(m.group(1)).replace(tzinfo=datetime.timezone.utc).timestamp()


def log_stats(path):
    c = collections.Counter()
    rebuilds, moved = [], []
    global REFRESH_LOST
    REFRESH_LOST = []
    if not os.path.exists(path):
        return {}, [], []
    for line in openr(path):
        line = ANSI.sub("", line)
        if "text index catch-up" in line:
            m = re.search(r'outcome="?(\w+)"?', line)
            c["catchup_" + (m.group(1) if m else "?")] += 1
            if m and m.group(1) == "rebuilt":
                rm = re.search(r'reason="?(\w+)"?', line)
                nm = re.search(r"count=(\d+)", line)
                c["rebuilt:" + (rm.group(1) if rm else "?")] += 1
                rebuilds.append((line[:27].strip(), rm.group(1) if rm else "?", int(nm.group(1)) if nm else 0))
        elif "head moved: running the job again" in line:
            m = re.search(r"lost=(\d+)", line)
            if 'kind="pack_refresh' in line:
                c["head_moved_reruns_refresh"] += 1
                REFRESH_LOST.append((ts_of(line), int(m.group(1)) if m else 1))
                continue
            c["head_moved_reruns"] += 1
            moved.append(int(m.group(1)) if m else 1)
        elif "head moved again and again" in line:
            c["head_moved_again_and_again"] += 1
        elif "job dead-lettered" in line:
            c["dead"] += 1
        elif "job failed" in line:
            c["job_failed"] += 1
        elif "ingest finished" in line:
            c["ingest_groups"] += 1
    return dict(c), rebuilds, moved


def worst_per_job(moved):
    """`lost` counts up 1, 2, 3 ... within one job: the worst of a job is the value before it falls back to 1 (or the last)."""
    worst, prev = [], 0
    for v in moved:
        if v <= prev and prev:
            worst.append(prev)
        prev = v
    if prev:
        worst.append(prev)
    return worst


def analyze(d, name):
    out = {"name": name}
    recs = jl(f"{d}/{name}.jsonl")
    lv = next((r for r in recs if r.get("event") == "level" and r.get("workload") in ("write_save", "chat_and_ask", "save_and_ask")), None)
    if not lv:
        lv = next((r for r in recs if r.get("event") == "level"), {})
    ops = lv.get("ops", {})
    cs = ops.get("capture_save", {})
    out["saves_per_s"] = cs.get("per_s")
    out["save_p50_p95"] = (cs.get("p50"), cs.get("p95"))
    out["acked"] = lv.get("new_acked")
    out["ask"] = ops.get("ask")
    out["chat_ask"] = ops.get("chat_ask")
    qw = lv.get("queue_wait", {})
    out["claims_s"] = qw.get("claims_s")
    out["idle_s"] = qw.get("idle_s")
    out["jobs_after_load"] = lv.get("jobs_after_load")
    out["verify"] = lv.get("verify")
    t_end = lv.get("t_load_end_epoch")
    # queue
    q = []
    if os.path.exists(f"{d}/{name}.queue.txt"):
        for line in open(f"{d}/{name}.queue.txt"):
            f = line.split()
            if len(f) == 5:
                q.append(tuple(float(x) for x in f))
    out["queue_samples"] = len(q)
    if q and t_end:
        near = min(q, key=lambda r: abs(r[0] - t_end))
        out["queue_at_load_end"] = {"queued": int(near[1]), "leased": int(near[2]), "other": int(near[3]), "refresh": int(near[4]), "dt": round(near[0] - t_end, 1)}
        during = [r for r in q if r[0] <= t_end]
        out["queue_max_during"] = int(max(r[1] for r in during)) if during else None
        a0 = min((a["t"] for a in jl(f"{d}/{name}.jsonl.acks.jsonl")), default=during[0][0] if during else 0) if os.path.exists(f"{d}/{name}.jsonl.acks.jsonl") else (during[0][0] if during else 0)
        out["queue_trace"] = [(round(r[0] - a0), int(r[1])) for r in during]
        out["first_save_epoch"] = a0
        out["queue_last"] = int(q[-1][1])
    # log
    c, rebuilds, moved = log_stats(f"{d}/{name}.server.log.gz")
    out["log"] = c
    out["rebuilds"] = rebuilds
    w = worst_per_job(moved)
    out["head_moved"] = {"reruns": len(moved), "jobs": len(w), "worst": max(w) if w else 0}
    # job log
    jlp = f"{d}/{name}.joblog.csv.gz"
    jobs = collections.defaultdict(dict)
    leases = []
    if os.path.exists(jlp):
        for row in csv.reader(gzip.open(jlp, "rt")):
            ev, at, jid, pos, enq, kind, att, older, plen, ref = (row + [""] * 10)[:10]
            at = float(at)
            j = jobs[jid]
            j["kind"] = kind
            j["ref"] = ref
            j["enq"] = float(enq) if enq else None
            if ev == "lease":
                j.setdefault("lease", at)
                j["lease_last"] = at
                if kind.startswith("pack_refresh") or kind == "PackRefresh":
                    leases.append((at, int(older) if older else 0, kind))
            elif ev == "done":
                j["done"] = at
            elif ev == "requeue":
                j["requeues"] = j.get("requeues", 0) + 1
    out["refresh_lost"] = [(round(t - (t_end or t), 1), n) for t, n in REFRESH_LOST]
    # lane time of refresh jobs (lease to done, all their attempts) in the window from the first save to the last non-refresh job done
    acks0 = [a["t"] for a in jl(f"{d}/{name}.jsonl.acks.jsonl")] if os.path.exists(f"{d}/{name}.jsonl.acks.jsonl") else []
    nonref_done = [j["done"] for j in jobs.values() if "done" in j and not j["kind"].startswith("pack_refresh")]
    if acks0 and nonref_done:
        w0, w1 = min(acks0), max(nonref_done)
        rt = sum(max(0.0, min(j["done"], w1) - max(j["lease"], w0)) for j in jobs.values() if j["kind"].startswith("pack_refresh") and "done" in j and "lease" in j)
        out["refresh_lane"] = {"window_s": round(w1 - w0, 1), "refresh_s": round(rt, 1), "share_pct": round(100 * rt / (w1 - w0), 1),
                               "refresh_jobs_s": [round(j["done"] - j["lease"], 1) for j in jobs.values() if j["kind"].startswith("pack_refresh") and "done" in j and "lease" in j]}
        busy = []
        for j in jobs.values():
            if "done" in j and "lease" in j and j["kind"] != "Tick":
                busy.append((max(j["lease"], w0), min(j["done"], w1), j["kind"].startswith("pack_refresh")))
        busy.sort()
        tot, cur = 0.0, None
        for a, b, r in busy:
            if b <= a:
                continue
            if cur is None or a > cur[1]:
                if cur:
                    tot += cur[1] - cur[0]
                cur = [a, b]
            else:
                cur[1] = max(cur[1], b)
        if cur:
            tot += cur[1] - cur[0]
        out["lane_busy_pct"] = round(100 * tot / (w1 - w0), 1)
    out["refresh_leases"] = {"n": len(leases), "ahead_of_older": sum(1 for x in leases if x[1] > 0), "older_passed_total": sum(x[1] for x in leases), "older_passed_max": max([x[1] for x in leases], default=0)}
    out["requeues"] = sum(j.get("requeues", 0) for j in jobs.values())
    kinds = collections.Counter(j["kind"] for j in jobs.values())
    out["jobs_by_kind"] = dict(kinds)
    # per save claims lag
    acks = jl(f"{d}/{name}.jsonl.acks.jsonl") if os.path.exists(f"{d}/{name}.jsonl.acks.jsonl") else []
    claims, turns = {}, {}
    if os.path.exists(f"{d}/{name}.claims.csv.gz"):
        for tok, src, cat in csv.reader(gzip.open(f"{d}/{name}.claims.csv.gz", "rt")):
            claims[tok] = (src, float(cat))
    if os.path.exists(f"{d}/{name}.turns.csv.gz"):
        for nid, tok in csv.reader(gzip.open(f"{d}/{name}.turns.csv.gz", "rt")):
            turns[tok] = nid
    by_ref = {j["ref"]: j for j in jobs.values() if j.get("ref")}
    lag_c, lag_b, lag_i, lag_r, missing = [], [], [], [], 0
    for a in acks:
        t = a["t"]
        cl = claims.get(a["tok"])
        ij = by_ref.get(cl[0]) if cl else None
        rj = by_ref.get(turns.get(a["tok"]))
        i_done = ij.get("done") if ij else None
        r_done = rj.get("done") if rj else None
        if i_done is None and cl:
            i_done = cl[1]
        if i_done is None:
            missing += 1
            continue
        lag_i.append(i_done - t)
        if r_done is not None:
            lag_r.append(r_done - t)
            lag_b.append(max(i_done, r_done) - t)
    out["saves_acked"] = len(acks)
    out["claims_lag"] = dist(lag_i)  # the Ingest job's claims stored
    out["claims_and_remember_lag"] = dist(lag_b)  # Ingest and Remember both done
    out["remember_lag"] = dist(lag_r)
    out["no_claims_found"] = missing
    # lane time by kind (accounting file)
    ap = f"{d}/acct-{name}.jsonl"
    if os.path.exists(ap) or os.path.exists(ap + ".gz"):
        t_first = min((a["t"] for a in acks), default=0)
        lane = collections.defaultdict(float)
        n = collections.Counter()
        for r in jl(ap) if os.path.exists(ap) else (json.loads(l) for l in gzip.open(ap + ".gz", "rt")):
            if r["t_end"] / 1e6 < t_first:
                continue
            lane[r["kind"]] += r["wall"] / 1e6
            n[r["kind"]] += 1
        out["lane_s"] = {k: round(v, 1) for k, v in lane.items()}
        out["lane_n"] = dict(n)
        busy = sum(v for k, v in lane.items() if k != "idle")
        out["lane_busy_s"] = round(busy, 1)
    fp = ap + ".fresh"
    if os.path.exists(fp) or os.path.exists(fp + ".gz"):
        rs = jl(fp) if os.path.exists(fp) else [json.loads(l) for l in gzip.open(fp + ".gz", "rt")]
        out["fresh"] = fresh177.summary(fresh177.lags(rs))
        out["fresh_refreshes"] = len(rs)
        out["refresh_wall_s"] = round(sum(r["refresh_us"] for r in rs) / 1e6, 1)
        out["refresh_probe_s"] = round(sum(r["probe_us"] for r in rs) / 1e6, 1)
        out["refresh_commits"] = [r["commits"] for r in rs]
        out["refresh_done_at"] = [round(r["t_done_us"] / 1e6 - (t_end or 0), 1) for r in rs]
        out["fresh_lags_by_refresh"] = [(round(pct(v, 50), 1), round(max(v), 1)) for v in ([(r["t_done_us"] - s) / 1e6 for s in r["stale"]] for r in rs) if v]
    return out


if __name__ == "__main__":
    d, name = sys.argv[1], sys.argv[2]
    o = analyze(d, name)
    if "--json" in sys.argv:
        print(json.dumps(o))
    else:
        for k, v in o.items():
            if k in ("rebuilds", "queue_trace"):
                print(f"{k}: {len(v)} entries; first {v[:3]} last {v[-2:]}")
            else:
                print(f"{k}: {v}")
