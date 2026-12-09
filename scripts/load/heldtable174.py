#!/usr/bin/env python3
"""Spike 0174: the held-backlog table of the report, with the two moments (claims stored, packs fresh).

    python3 -I heldtable174.py DIR NAME [NAME ...]    DIR holds NAME.jsonl, NAME.server.log.gz, NAME.commits.txt, NAME.xacts.txt, stub-NAME.txt, acct-NAME.jsonl (and acct-NAME.jsonl.fresh)

`queue_wait.claims_s` is the first moment nothing but pack refreshes is queued or leased (every ingest and Remember job is done); `idle_s` is the moment the last job, a pack refresh when
the delay is above zero, is done. CPU is over the drain up to the claims moment (`cpu_at_claims`) and up to the end. Statements, commits and model calls a save are the accounting file's
(statements are process-wide while a job runs; the freshness probe's own reads are taken out of the refresh job)."""
import collections
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import rows154  # noqa: E402


def acct(dirname, name):
    f = os.path.join(dirname, f"acct-{name}.jsonl")
    out = collections.defaultdict(lambda: collections.Counter())
    if not os.path.exists(f):
        return out
    for line in open(f):
        d = json.loads(line)
        k = d["kind"]
        if k == "idle":
            continue
        e = out[k]
        e["jobs"] += 1
        e["wall_us"] += d["wall"]
        sql = d["n"]["sql"] + d["n"]["queue"]
        com = d["n"]["commit"]
        mod = d["n"]["model"]
        for s in d["steps"]:
            if s["name"] == "fresh_probe":
                sql -= s["n"]["sql"] + s["n"]["queue"]
                e["probe_us"] += s["wall"]
                e["wall_us"] -= s["wall"]
        e["sql"] += sql
        e["commit"] += com
        e["model"] += mod
        e["sources"] += d["sources"]
    return out


def stub_max(dirname, name):
    """Spike 0174: the stub's calls by kind over the held level. The harness resets the stub's counters at the start of the level (and the leftover refresh of the seed makes calls before it), so the
    file is cut where a counter falls and the last piece is taken, at its largest. 0169 read the last sample, which is after a reset at the end of the row and shows zeros."""
    f = os.path.join(dirname, "stub-" + name + ".txt")
    if not os.path.exists(f):
        return {}
    cur, prev = {}, {}
    for line in open(f):
        try:
            _, js = line.split(" ", 1)
            c = {k: v for k, v in (json.loads(js).get("calls") or {}).items() if isinstance(v, (int, float))}
        except Exception:
            continue
        if any(c.get(k, 0) < v for k, v in prev.items()):
            cur = {}
        for k, v in c.items():
            cur[k] = max(cur.get(k, 0), v)
        prev = c
    return cur


def level(path):
    for l in open(path):
        d = json.loads(l)
        if d.get("event") == "level" and d.get("workload") == "write_save":
            return d


def fmt(x, nd=1):
    return "-" if x is None else (f"{x:.{nd}f}" if isinstance(x, float) else str(x))


if __name__ == "__main__":
    d = sys.argv[1]
    print("| row | claims stored (s) | packs fresh (s) | saves/s by claims | saves/s by packs | server / PG cores to claims | server / PG CPU s to claims | server / PG CPU s whole | SQL stmts a save | worker commits a save | model calls a save (extraction, conflict, summary, memory) | refresh jobs | head-moved | failed or dead | missing / checked | leaks | pairs with one conflict | claims (marker / distinct) |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for n in sys.argv[2:]:
        r = rows154.row(d, n)
        if "error" in r:
            print(f"| {n} | {r['error']} |")
            continue
        lv = level(os.path.join(d, n + ".jsonl"))
        qw = lv["queue_wait"]
        saves = r["saves"]
        cs, ps = qw.get("claims_s"), qw.get("idle_s")
        cc = qw.get("cpu_at_claims") or {}
        a = acct(d, n)
        sql = sum(e["sql"] for e in a.values())
        com = sum(e["commit"] for e in a.values())
        refresh = sum(e["jobs"] for k, e in a.items() if k.startswith("pack_refresh"))
        calls = (lv.get("stub") or {}).get("calls") or {}
        st = r.get("stub_last") or {}
        sc = stub_max(d, n) or st.get("calls") or calls
        mc = ", ".join(f"{sc.get(k, 0) / saves:.2f}" for k in ("extraction", "conflict", "summary", "memory"))
        m = re.search(r"claims_marker=(\d+) distinct_statements=(\d+)", r["dup"])
        print(f"| {n} | {fmt(cs)} | {fmt(ps)} | {fmt(saves / cs if cs else None, 2)} | {fmt(saves / ps if ps else None, 2)} | "
              f"{fmt(cc['server_s'] / cc['wall_s'] if cc else None, 2)} / {fmt(cc['pg_s'] / cc['wall_s'] if cc else None, 2)} | {fmt(cc.get('server_s'))} / {fmt(cc.get('pg_s'))} | {fmt(r['server_cpu_s'])} / {fmt(r['pg_cpu_s'])} | "
              f"{fmt(sql / saves)} | {fmt(r.get('worker_commits_per_save'), 2)} | {mc} (stub counts, whole level) | {refresh} | {r.get('head_moved_reruns', 0)} | {r.get('failed', 0) + r.get('dead', 0)} | {r['missing']} / {r['checked']} | {r['leaks']} | {r['pairs_exactly_one']} / {r['pairs']} | {m.group(1) if m else '-'} / {m.group(2) if m else '-'} |")
