#!/usr/bin/env python3
"""Spec 0181 step 6: where one lane job's time goes, by step, from the accounting file of a row.

    python3 -I steps181.py DIR NAME [--json]

From `acct-NAME.jsonl` (one line per job: kind, wall, steps with their own wall, commits by message with count, microseconds and head losses), for each job kind that ran after the first
acknowledged save: jobs in the sample, mean wall, the mean time of each step a job (extract = the extraction's model calls and writes, detect, affected_by, beliefs, index_since,
mark_ingested, trigger_since; for Remember rg_reads, rg_calls, rg_writes; for a refresh refresh_packs, fresh_probe), the commits a job by message (count, ms, lost races) and the SQL
statements a job (process-wide: the API's statements while the job ran are in it; the API's `save chat capture` commits are left out). `ms_a_save` scales each mean by the row's lane seconds of that kind (the lease log, beside181.py) over the saves acknowledged, so the steps add up to the lane's own
figure (the accounting is a sample of jobs; its means are used as shares)."""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import beside181  # noqa: E402


def analyze(d, name):
    b = beside181.analyze(d, name)
    t0 = b["t0"]
    kinds = {}
    p = os.path.join(d, f"acct-{name}.jsonl")
    for l in open(p):
        try:
            r = json.loads(l)
        except ValueError:
            continue
        if r.get("kind") in (None, "", "idle") or r.get("t_end", 0) / 1e6 < t0:
            continue
        k = kinds.setdefault(r["kind"], {"n": 0, "wall": 0, "steps": {}, "commits": {}, "stmts": 0, "cpu": 0})
        k["n"] += 1
        k["wall"] += r["wall"]
        k["cpu"] += r.get("cpu_us", 0)
        k["stmts"] += sum(v[0] for v in r.get("stmts", {}).values())
        for s in r.get("steps", []):
            k["steps"][s["name"]] = k["steps"].get(s["name"], 0) + s["wall"]
        for m, v in r.get("commits", {}).items():
            if m.startswith("save chat capture"):  # the API's own commits, seen by the process-wide record, not the job's
                continue
            c = k["commits"].setdefault(m, [0, 0, 0])
            for i in range(3):
                c[i] += v[i]
    saves = b["saves"] or 1
    lane_ms = dict(b["lane_ms_a_save_by_kind"])
    lane_ms["pack_refresh"] = round(b["refresh_s"] * 1000 / saves, 1)
    out = {"name": name, "saves": b["saves"], "kinds": {}}
    for k, a in kinds.items():
        key = {"ingest": "Ingest", "remember": "Remember", "pack_refresh": "pack_refresh"}.get(k, k)
        mean = a["wall"] / a["n"] / 1000
        scale = (lane_ms.get(key) or 0) / mean if mean else 0
        out["kinds"][k] = {"jobs_sampled": a["n"], "mean_wall_ms": round(mean, 1), "ms_a_save_lane": lane_ms.get(key), "stmts_a_job": round(a["stmts"] / a["n"], 1),
                           "steps_ms_a_job": {s: round(v / a["n"] / 1000, 1) for s, v in sorted(a["steps"].items(), key=lambda x: -x[1])},
                           "steps_ms_a_save": {s: round(v / a["n"] / 1000 * scale, 1) for s, v in sorted(a["steps"].items(), key=lambda x: -x[1])},
                           "commits_a_job": {m: {"n": round(c[0] / a["n"], 2), "ms": round(c[1] / a["n"] / 1000, 1), "lost": round(c[2] / a["n"], 2)} for m, c in sorted(a["commits"].items(), key=lambda x: -x[1][1])[:8]},
                           "commit_ms_a_save": round(sum(c[1] for c in a["commits"].values()) / a["n"] / 1000 * scale, 1)}
    return out


if __name__ == "__main__":
    print(json.dumps(analyze(sys.argv[1], sys.argv[2]), indent=None if "--json" in sys.argv else 1))
