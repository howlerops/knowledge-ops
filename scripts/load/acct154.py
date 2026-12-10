#!/usr/bin/env python3
"""Spike 0154: the time account of the worker's jobs, from the file the accounting patch writes (spikes/0154-job-time/acct.patch).

    python3 -I acct154.py ACCT.jsonl [--after EPOCH_US] [--json]

One line per `run_once`. The parts of a job are a partition of its wall time (see crates/kernel/src/spike_acct.rs in the patch): at each instant the
category with the lowest number among those open (commit, sql, queue, limiter, model, index, vault, write) gets it; instants with none are "other".
Prints, for each job kind, the jobs, the mean wall time, the mean of each part, the sums of raw durations (which may overlap) with counts per job,
the steps of the pipeline, the commits by message and the most frequent statements."""
import collections
import json
import sys

CATS = ["commit", "sql", "queue", "limiter", "model", "index", "vault", "write"]


def load(path, after=0):
    out = []
    for line in open(path):
        line = line.strip()
        if not line:
            continue
        d = json.loads(line)
        if d["t_end"] >= after:
            out.append(d)
    return out


def summarise(jobs):
    by = collections.defaultdict(list)
    for j in jobs:
        by[j["kind"]].append(j)
    res = {}
    for kind, js in by.items():
        n = len(js)
        mean = lambda f: sum(f(j) for j in js) / n  # noqa: E731
        r = {"jobs": n, "sources": sum(j["sources"] for j in js), "wall_ms": mean(lambda j: j["wall"]) / 1000, "total_s": sum(j["wall"] for j in js) / 1e6,
             "cpu_ms": mean(lambda j: j["cpu_us"]) / 1000}
        r["parts_ms"] = {c: mean(lambda j, c=c: j["parts"][c]) / 1000 for c in CATS}
        r["parts_ms"]["other"] = mean(lambda j: j["other"]) / 1000
        r["sum_ms"] = {c: mean(lambda j, c=c: j["sum"][c]) / 1000 for c in CATS}
        r["n"] = {c: mean(lambda j, c=c: j["n"][c]) for c in CATS}
        steps = collections.defaultdict(lambda: {"n": 0, "wall": 0.0, "parts": collections.Counter(), "other": 0.0, "cnt": collections.Counter()})
        for j in js:
            for s in j["steps"]:
                e = steps[s["name"]]
                e["n"] += 1
                e["wall"] += s["wall"]
                e["other"] += s["other"]
                for c in CATS:
                    e["parts"][c] += s["parts"][c]
                    e["cnt"][c] += s["n"][c]
        sst = collections.defaultdict(lambda: collections.Counter())
        for j in js:
            for s in j["steps"]:
                for k, c in s.get("stmts", {}).items():
                    sst[s["name"]][k] += c
        r["step_stmts"] = {name: [[k, c / n] for k, c in cnt.most_common(6)] for name, cnt in sst.items()}
        r["steps"] = {k: {"per_job_n": v["n"] / n, "wall_ms": v["wall"] / n / 1000, "parts_ms": {c: v["parts"][c] / n / 1000 for c in CATS}, "other_ms": v["other"] / n / 1000,
                          "sql_n": v["cnt"]["sql"] / n, "commit_n": v["cnt"]["commit"] / n, "model_n": v["cnt"]["model"] / n} for k, v in steps.items()}
        cm = collections.defaultdict(lambda: [0, 0, 0])
        for j in js:
            for k, (c, us, moved) in j["commits"].items():
                cm[k][0] += c
                cm[k][1] += us
                cm[k][2] += moved
        r["commits"] = {k: {"per_job": v[0] / n, "ms_each": v[1] / max(v[0], 1) / 1000, "head_moved_per_job": v[2] / n} for k, v in cm.items()}
        st = collections.defaultdict(lambda: [0, 0])
        for j in js:
            for k, (c, us) in j["stmts"].items():
                st[k][0] += c
                st[k][1] += us
        r["stmts"] = sorted(([k, v[0] / n, v[1] / max(v[0], 1) / 1000] for k, v in st.items()), key=lambda x: -x[1])[:40]
        res[kind] = r
    return res


def show(res):
    for kind, r in sorted(res.items(), key=lambda kv: -kv[1]["total_s"]):
        print(f"\n## {kind}: {r['jobs']} jobs ({r['sources']} sources), mean wall {r['wall_ms']:.1f} ms, total {r['total_s']:.1f} s, server CPU {r['cpu_ms']:.1f} ms a job")
        p = r["parts_ms"]
        tot = sum(p.values())
        print("parts (ms a job): " + ", ".join(f"{c} {p[c]:.1f}" for c in CATS + ["other"]) + f"; sum {tot:.1f} of wall {r['wall_ms']:.1f}")
        print("raw sums (ms a job, count a job): " + ", ".join(f"{c} {r['sum_ms'][c]:.1f} ({r['n'][c]:.1f})" for c in CATS))
        for k, s in r["steps"].items():
            print(f"  step {k}: {s['per_job_n']:.2f} a job, {s['wall_ms']:.1f} ms; " + ", ".join(f"{c} {s['parts_ms'][c]:.1f}" for c in CATS if s["parts_ms"][c] >= 0.05) + f", other {s['other_ms']:.1f}; sql {s['sql_n']:.1f}, commits {s['commit_n']:.1f}, model {s['model_n']:.1f}")
        for name, lst in r.get("step_stmts", {}).items():
            tot = sum(c for _, c in lst)
            if tot >= 5:
                print(f"  statements in step {name} (a job): " + "; ".join(f"{c:.0f} {k[:60]}" for k, c in lst[:5]))
        for k, c in sorted(r["commits"].items(), key=lambda kv: -kv[1]["per_job"]):
            print(f"  commit '{k}': {c['per_job']:.2f} a job, {c['ms_each']:.2f} ms each (whole call), lost the head {c['head_moved_per_job']:.2f} a job")
        for k, n, ms in r["stmts"][:14]:
            print(f"  stmt {n:6.2f} a job, {ms:6.2f} ms each  {k}")


if __name__ == "__main__":
    after = int(sys.argv[sys.argv.index("--after") + 1]) if "--after" in sys.argv else 0
    res = summarise(load(sys.argv[1], after))
    if "--json" in sys.argv:
        print(json.dumps(res, indent=1))
    else:
        show(res)
