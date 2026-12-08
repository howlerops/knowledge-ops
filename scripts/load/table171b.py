#!/usr/bin/env python3
"""Spike 0171: the refresh-job table and the packs-behind table of the live rows.

    python3 -I table171b.py DIR LABEL=NAME ...

Per row: each pack-refresh job's lane time (sum of its lease intervals), lost commits (re-pins), planning passes' re-planned packs, summary model calls (all from the local patch's
`acct-NAME.jsonl.refresh`), and from `NAME.behind.json` how far behind packs were when written and how many are behind at the end of the row's tail wait."""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import refresh171  # noqa: E402

if __name__ == "__main__":
    d = sys.argv[1]
    rows = []
    for a in sys.argv[2:]:
        lab, name = a.split("=")
        rows.append((lab, name, refresh171.analyze(d, name)))
    print("| row | refresh jobs | lane time each (s) | lost commits each | re-planned packs each | model calls each | model calls total | older jobs passed |")
    print("|---|---|---|---|---|---|---|---|")
    for lab, name, r in rows:
        js = r["jobs"]
        print(f"| {lab} | {len(js)} | {', '.join(str(j['lane_s']) for j in js)} | {', '.join(str(j['repins']) for j in js)} | {', '.join(str(j['replanned']) for j in js)} | "
              f"{', '.join(str(j['calls']) for j in js)} | {r['calls_total']} | {sum(sum(j['older_passed']) for j in js)} |")
    print()
    print("| row | packs written | written behind (gap > 0) | gap p50 / p95 / max (commits) | refresh commits | packs at the end | behind at the end (after the tail wait) |")
    print("|---|---|---|---|---|---|---|")
    for lab, name, r in rows:
        p = os.path.join(d, name + ".behind.json")
        if not os.path.exists(p):
            print(f"| {lab} | - |")
            continue
        b = json.load(open(p))
        print(f"| {lab} | {b['written']} | {b['written_behind']} | {b['gap_p50']} / {b['gap_p95']} / {b['gap_max']} | {b['refresh_commits']} | {b['end_packs']} | {b['end_behind']} |")
