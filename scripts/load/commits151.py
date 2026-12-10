#!/usr/bin/env python3
"""Spec 0151: commits per second by kind inside the load window of each write row (from the `commits` table, `at` and `meta`), so a row's rate can be set beside
what the commit lock had to carry. Run on the kept database while it exists.
    python3 -I commits151.py RESULTS.jsonl [...]      # PGDB (default ko_w151) and PGPORT (default 55432) from the environment; psql with no password (trust auth)"""
import json
import os
import subprocess
import sys
import time

DB, PORT = os.environ.get("KO_LOAD_PG_DB", "ko_w151"), os.environ.get("KO_LOAD_PG_PORT", "55432")


def sec(t):
    h, m, s = t.split(":")
    return int(h) * 3600 + int(m) * 60 + float(s)


def main():
    day = time.strftime("%Y-%m-%d")
    print("| row | load window | human commits per s (chat turn + save + thread summary + thread create) | worker commits per s (build pack, belief, ingest marker, extraction) | all commits per s | saves per s |")
    print("|---|---|---|---|---|---|")
    for path in sys.argv[1:]:
        for l in open(path):
            try:
                r = json.loads(l, strict=False)
            except ValueError:
                continue
            if r.get("event") != "level" or r.get("workload") not in ("write_chat", "write_save") or not r.get("t_load_end"):
                continue
            e = sec(r["t_load_end"])
            lo, hi = e - r["secs"], e
            f = lambda x: f"{int(x // 3600):02d}:{int(x % 3600 // 60):02d}:{x % 60:06.3f}"  # noqa: E731
            q = (f"select coalesce(sum((meta->>'cause' = 'human')::int),0), coalesce(sum((meta->>'cause' <> 'human')::int),0), count(*) from commits "
                 f"where at >= timestamptz '{day} {f(lo)}+00' and at < timestamptz '{day} {f(hi)}+00'")
            out = subprocess.run(["psql", "-h", "127.0.0.1", "-p", PORT, "-U", "ko", DB, "-tA", "-F", " ", "-c", q], capture_output=True, text=True).stdout.split()
            if len(out) == 3:
                h, w, a = (int(x) for x in out)
                saves = r["ops"].get("capture_save", {}).get("per_s")
                print(f"| {r['workload']} {r['clients']} ({os.path.basename(path)[5:-6]}) | {f(lo)[:8]}-{f(hi)[:8]} | {h / r['secs']:.1f} | {w / r['secs']:.1f} | {a / r['secs']:.1f} | {saves} |")


if __name__ == "__main__":
    main()
