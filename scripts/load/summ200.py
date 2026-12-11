#!/usr/bin/env python3
"""Spec 0200: one row's numbers from what spikes/0200-load/run_row200.sh keeps in DIR (default /var/tmp/ko-load200/res).

    python3 -I summ200.py DIR NAME            # prints one JSON object

start rows: the first server start after the growth (log: when the process started, when the text index finished catching up or rebuilding, how, how many nodes), the restart (healthz, first search),
            RSS, database and relation sizes. reads rows: per workload and client count the count, per second, p50, p95, p99, max, errors; the content searches one by one. rate rows: saves acknowledged a second,
            the save request's p50 / p95 / max, the reads beside them, how many saves were stored and when (claims lag p50 / p95 / max, share over 60 s, from the job log), the queue at the end of the load and its
            drain, the lane time a save (the lane's own `lane released` lines, and the union of job lease-to-done), server RSS and CPU, Postgres size after."""
import collections
import datetime
import gzip
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import live192  # noqa: E402

ANSI = re.compile(r"\x1b\[[0-9;]*m")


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


def ts(line):
    m = re.match(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d+)Z", line)
    return datetime.datetime.fromisoformat(m.group(1)).replace(tzinfo=datetime.timezone.utc).timestamp() if m else None


def server_log(d, name):
    p = f"{d}/{name}.server.log.gz"
    out = {"first_line": None, "catchups": [], "errors": 0}
    if not os.path.exists(p):
        return out
    for line in gzip.open(p, "rt", errors="replace"):
        line = ANSI.sub("", line)
        t = ts(line)
        if t is None:
            continue
        if out["first_line"] is None:
            out["first_line"] = t
        if "text index catch-up" in line:
            m = re.search(r'outcome="?(\w+)"?', line)
            c = re.search(r"count=(\d+)", line)
            r = re.search(r'reason="?(\w+)"?', line)
            if m and m.group(1) != "current":
                out["catchups"].append({"t": t, "outcome": m.group(1), "count": int(c.group(1)) if c else None, "reason": r.group(1) if r else None})
        if " ERROR " in line or " panicked" in line:
            out["errors"] += 1
    return out


def cpu(d, name):
    rows = []
    p = f"{d}/{name}.cpu.txt"
    if os.path.exists(p):
        for line in open(p):
            f = line.split()
            if len(f) == 5:
                rows.append([float(x) for x in f])
    if not rows:
        return {}
    tick = os.sysconf("SC_CLK_TCK")
    return {"rss_max_mb": round(max(r[3] for r in rows) / 1024), "rss_last_mb": round(rows[-1][3] / 1024),
            "server_cpu_s": round((rows[-1][1] + rows[-1][2] - rows[0][1] - rows[0][2]) / tick, 1), "samples": len(rows), "loadavg_max": max(r[4] for r in rows)}


def ops_of(rec):
    return {k: {kk: v.get(kk) for kk in ("ok", "per_s", "p50", "p95", "p99", "errors")} | {"max": (rec.get("ops_max") or {}).get(k)} for k, v in rec.get("ops", {}).items()}


def summarize(d, name):
    recs = jl(f"{d}/{name}.jsonl")
    out = {"name": name}
    events = [r for r in recs if r.get("event") in ("snapshot", "restart", "settle", "start")]
    snaps = [r for r in recs if r.get("event") == "snapshot"]
    if snaps:
        s = snaps[-1]
        out["records_harness"] = s.get("seed")
        out["db_mb"] = s.get("db_mb")
        out["rss_mb_snapshot"] = [x.get("rss_mb") for x in snaps]
        out["relations_mb"] = s.get("relations_mb")
        out["rows"] = s.get("rows")
    rs = next((r for r in recs if r.get("event") == "restart"), None)
    if rs:
        out["restart"] = {k: rs.get(k) for k in ("stop_s", "healthz_s", "first_search_s", "first_ask_s", "since_start_to_first_answer_s", "rss_before_mb", "rss_after_mb")}
    levels = [r for r in recs if "workload" in r and "ops" in r]
    out["levels"] = [{"workload": r["workload"], "clients": r["clients"], "secs": r["secs"], "ops": ops_of(r), "loadavg_before": r.get("loadavg_before"), "new_acked": r.get("new_acked")} for r in levels]
    sl = server_log(d, name)
    start_ev = next((r for r in recs if r.get("event") == "start"), None)
    out["log"] = {"errors": sl["errors"], "catchups": sl["catchups"]}
    if sl["first_line"] and sl["catchups"]:
        out["log"]["first_line_to_catchup_s"] = [round(c["t"] - sl["first_line"], 1) for c in sl["catchups"]]
    out["cpu"] = cpu(d, name)
    sz = f"{d}/{name}.sizes.txt"
    if os.path.exists(sz):
        out["sizes_after"] = open(sz).read().strip()
    # saves
    lv = next((r for r in recs if r.get("workload") in ("save_and_ask", "write_save")), None)
    if lv:
        a = live192.analyze(d, name)
        out["rate"] = {k: a.get(k) for k in ("saves_per_s", "save_p50_p95", "acked", "claims_s", "idle_s", "queue_at_load_end", "queue_max_during", "queue_last", "claims_lag", "claims_and_remember_lag",
                                                "no_claims_found", "verify", "log", "head_moved", "lane_busy_pct", "refresh_lane", "requeues", "jobs_by_kind")}
        qw = lv.get("queue_wait", {})
        out["rate"]["queue_wait"] = {k: qw.get(k) for k in ("idle", "claims_s", "queued0_s", "idle_s")}
        out["rate"]["ack_to_readable"] = lv.get("ack_to_readable")
        t0 = a.get("first_save_epoch")
        idle_epoch = qw.get("idle_epoch")
        if t0 and idle_epoch and a.get("acked"):
            win = idle_epoch - t0
            r = subprocess.run([sys.executable, "-I", os.path.join(HERE, "lane192b.py"), d, name, str(t0), str(win), str(a["acked"])], capture_output=True, text=True)
            try:
                out["rate"]["lane"] = json.loads(r.stdout)
            except ValueError:
                out["rate"]["lane"] = {"error": r.stderr[-200:]}
    return out


if __name__ == "__main__":
    d = sys.argv[1] if len(sys.argv) > 2 else "/var/tmp/ko-load200/res"
    name = sys.argv[-1]
    print(json.dumps(summarize(d, name)))
