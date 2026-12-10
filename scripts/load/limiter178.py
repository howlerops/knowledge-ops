#!/usr/bin/env python3
"""Spike 0177 step 2: one row of the limiter table, from what run_row.sh keeps (`acct-NAME.jsonl`, `.repin`, the level record `NAME.jsonl`).

    python3 -I limiter178.py DIR NAME [--json]

Per row: the ingest jobs of the accounting sample (jobs, sources a job, wall, limiter wait, model time, detection step), detection's calls and rounds per job (from the `detect_calls` lines
of the local patch: calls of one detection run, the wall of the phase that issues them; rounds = that wall divided by the stub's latency), the stub's peak calls in flight, and the ask
client's latency (p50, p95, count) from the level record. The accounting loses jobs that overlap an idle poll (0154), so the job figures are a sample; the size is printed."""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import acct178  # noqa: E402


def jl(path):
    out = []
    if os.path.exists(path):
        for line in open(path, errors="replace"):
            try:
                out.append(json.loads(line, strict=False))
            except ValueError:
                pass
    return out


def analyze(d, name):
    a = acct178.analyze(d, name)
    ing = a["kinds"].get("ingest", {})
    recs = jl(os.path.join(d, f"{name}.jsonl"))
    lv = next((r for r in recs if r.get("event") == "level" and r.get("workload") in ("save_and_ask", "write_save", "chat_and_ask")), {})
    lat = lv.get("model_latency_s") or float(os.environ.get("KO_LOAD_LATENCY_LIVE", "0") or 0) or None
    dc = [e for e in jl(os.path.join(d, f"acct-{name}.jsonl.repin")) if e.get("ev") == "detect_calls"]
    calls = [e["n"] for e in dc]
    us = [e["us"] for e in dc]
    out = {"name": name, "latency_s": lat, "ingest_sample": ing.get("jobs"), "sources_a_job": ing.get("sources"), "job_wall_ms": ing.get("wall_ms"),
           "limiter_wait_ms_a_job": (ing.get("parts_ms") or {}).get("limiter"), "model_ms_a_job": (ing.get("parts_ms") or {}).get("model"),
           "model_calls_a_job": ing.get("model_calls"), "steps_ms": ing.get("steps_ms")}
    if dc:
        out["detect"] = {"runs": len(dc), "calls_mean": round(sum(calls) / len(calls), 1), "calls_max": max(calls),
                         "phase_ms_mean": round(sum(us) / len(us) / 1e3, 1), "phase_ms_max": round(max(us) / 1e3, 1),
                         "rounds_mean": round(sum(us) / len(us) / 1e6 / lat, 2) if lat else None,
                         "runs_over_8_calls": sum(1 for c in calls if c > 8)}
    out["stub_peak_in_flight"] = (lv.get("stub") or {}).get("peak")
    ask = (lv.get("ops") or {}).get("ask") or {}
    out["ask"] = {"n": ask.get("ok"), "p50": ask.get("p50"), "p95": ask.get("p95"), "p99": ask.get("p99"), "errors": ask.get("errors")} if ask else None
    return out


if __name__ == "__main__":
    for n in sys.argv[2:]:
        if n.startswith("--"):
            continue
        print(json.dumps(analyze(sys.argv[1], n)))
