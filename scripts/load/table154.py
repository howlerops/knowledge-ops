#!/usr/bin/env python3
"""Spike 0154: the rows table of the report. python3 -I table154.py DIR NAME [NAME ...]   (see rows154.py for what DIR holds)"""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import rows154  # noqa: E402


def stmts_per_save(dirname, name, saves):
    f = os.path.join(dirname, f"acct-{name}.jsonl")
    if not os.path.exists(f):
        return None, None, None
    n = c = k = 0
    for line in open(f):
        d = json.loads(line)
        if d["kind"] == "idle":
            continue
        n += d["n"]["sql"] + d["n"]["queue"]
        c += d["n"]["commit"]
        k += 1
    return n / saves, c / saves, k


def fmt(x, nd=1):
    return "-" if x is None else (f"{x:.{nd}f}" if isinstance(x, float) else str(x))


if __name__ == "__main__":
    d = sys.argv[1]
    print("| row | time to empty (s) | jobs/s | saves/s | server cores | Postgres cores | server CPU s | Postgres CPU s | SQL statements a save | commits a save (worker) | head-moved reruns | failed or dead | missing / checked | leaks | pairs with one conflict | claims (marker / distinct) |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for n in sys.argv[2:]:
        r = rows154.row(d, n)
        if "error" in r:
            print(f"| {n} | {r['error']} |")
            continue
        sp, cp, _ = stmts_per_save(d, n, r["saves"])
        import re
        m = re.search(r"claims_marker=(\d+) distinct_statements=(\d+)", r["dup"])
        print(f"| {n} | {fmt(r['empty_s'])} | {fmt(r['jobs_s'])} | {fmt(r['saves_s'], 2)} | {fmt(r['server_cores'], 2)} | {fmt(r['pg_cores'], 2)} | {fmt(r['server_cpu_s'])} | {fmt(r['pg_cpu_s'])} | "
              f"{fmt(sp)} | {fmt(r.get('worker_commits_per_save'), 2)} | {r.get('head_moved_reruns', 0)} | {r.get('failed', 0) + r.get('dead', 0)} | {r['missing']} / {r['checked']} | {r['leaks']} | {r['pairs_exactly_one']} / {r['pairs']} | {m.group(1) if m else '-'} / {m.group(2) if m else '-'} |")
