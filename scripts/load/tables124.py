#!/usr/bin/env python3
"""Spec 0124: 0122 against this run, row for row, from the raw results (nothing typed by hand).

    python3 -I tables124.py                 # reads results/0122-results-*.jsonl and results/0124-*.jsonl next to this file

Prints: seeding rates per 500 records, the write rows at each size, the read rows at each size, SQL transactions
per operation, memory and database size, with the 1-minute load average at the start of every row. The column
"spread" says whether the difference is inside the run-to-run spread 0122 itself saw between repeats of the same row
(computed below from 0122's repeated rows; a difference inside it is not a result)."""
import glob
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))


def load(pat):
    rows = []
    for f in sorted(glob.glob(os.path.join(HERE, "results", pat))):
        for l in open(f):
            if l.strip():
                r = json.loads(l)
                r["_file"] = os.path.basename(f)
                rows.append(r)
    return rows


old = load("0122-results-size-writes*.jsonl") + load("0122-results-size-s*.jsonl") + load("0122-results-size-diag.jsonl") + load("0122-results-w.jsonl") + load("0122-results-w2.jsonl") + load("0122-results-w4.jsonl")
new = [r for r in load("0124-*.jsonl")]


def lv(rows, wl, clients, lo, hi, op=None, first=True):
    c = [r for r in rows if r.get("event") == "level" and r["workload"] == wl and r["clients"] == clients and lo <= (r.get("seed") or 0) <= hi
         and (op or wl) in r["ops"]]
    return (c[0] if first else c[-1]) if c else None


def cell(r, op, key, nd=2):
    if not r:
        return None
    v = r["ops"].get(op, {}).get(key)
    return None if v is None else round(v, nd)


def xacts(r, op):
    if not r or not r.get("pg_xacts"):
        return None
    n = r["ops"].get(op, {}).get("ok")
    return round(r["pg_xacts"] / n) if n else None


def fmt(x):
    return "-" if x is None else str(x)


def ratio(a, b):
    if a is None or b is None or a == 0:
        return "-"
    return f"{b / a:.2f}x"


# spread seen by 0122 between repeats of one row (relative range), from rows it ran more than once
SPREAD = {
    "search 8 at 8.5k ok/s": (141.89, 113.85), "search 64 at 8.5k ok/s": (166.81, 146.52), "open 64 at 8.5k ok/s": (486.12, 439.57),
    "1 writer save at 8.6k s": (8.7183, 8.5157), "8 writers empty ok/s": (12.45, 15.4), "1 writer empty ok/s": (3.1, 4.45), "64 writers empty ok/s": (6.1, 7.75),
}


def rel(a, b):
    return abs(a - b) / max(a, b)


print("### Run-to-run spread seen by 0122 (the same row run twice or more)")
for k, (a, b) in SPREAD.items():
    print(f"- {k}: {a} and {b}: range {rel(a, b) * 100:.0f} percent")
LIM = max(rel(a, b) for a, b in SPREAD.values())
print(f"\nA difference smaller than the widest of these ({LIM * 100:.0f} percent) is called 'inside spread'; a throughput or time that differs by more is called 'outside'.\n")


def verdict(a, b):
    if a is None or b is None:
        return "no pair"
    return "inside spread" if rel(a, b) <= LIM else "outside spread"


print("### Seeding by chat saves, 8 writers (records per second per band; 0122 reported at 500, 1000, 3499 and 5999 only)")
print("| source | records at the end of the band | band s | band rate /s | cumulative /s | RSS MB | queued jobs | load |")
print("|---|---|---|---|---|---|---|---|")
START = {"0122-results-size-s1.jsonl": 0, "0122-results-size-s2.jsonl": 999}  # records stored before the segment (0122's reports were 500 apart only to 1,000)
for tag, rows in (("0122", old), ("0124", new)):
    byfile = {}
    for r in rows:
        if r.get("event") == "seed_progress" and r["_file"] in (START if tag == "0122" else {x["_file"] for x in rows}):
            byfile.setdefault(r["_file"], []).append(r)
    for f, rs in byfile.items():
        prev = (START.get(f, rs[0]["records"] - 500), 0.0)
        for r in rs:
            band = r["secs"] - prev[1]
            n = r["records"] - prev[0]
            print(f"| {tag} ({f.replace('.jsonl', '')}) | {r['records']} | {band:.1f} | {n / band:.1f} | {(r['records'] - rs[0]['records'] + (rs[0]['records'] - START.get(f, rs[0]['records'] - 500))) / r['secs']:.1f} | {r['rss_mb']} | {r.get('queue')} | {r['loadavg']:.1f} |")
            prev = (r["records"], r["secs"])
print()
print("Seed events (segment totals; 'drain' is the wait for the job table to be idle after the writers stopped):")
print("| source | segment | records seeded | writing s | rec/s | drain s | RSS MB | database MB | missing | leaks | load |")
print("|---|---|---|---|---|---|---|---|---|---|---|")
for tag, rows in (("0122", old), ("0124", new)):
    for r in rows:
        if r.get("event") == "seed" and r.get("mode", "chat") == "chat":
            v = r["verify"]
            print(f"| {tag} | {r['_file'].replace('.jsonl', '')} | {r['seeded']} | {r['secs']} | {r['per_s']} | {r['queue_drain_s']} | {r['rss_mb']} | {r.get('db_mb')} | {v['missing']} | {v['leaks']} | {r['loadavg']:.1f} |")

SIZES = [("1k", (900, 1100)), ("6k", (5900, 6500)), ("largest", (7000, 9999))]
print()
print("`xacts/ack` counts every SQL transaction of the database in the level window per acknowledged save, so it holds requests the previous level dropped unless a `settle` row preceded the level (0124 largest size only: idle rate 1.4 to 1.8 per second).")
print()
print("### Write rows (20 s; one writer 40 s in 0124, 30 s in 0122's size rows). Time is per `write_chat` = ask then save; `save` is the save alone. 0122 has no write row at 1k or 6k: its empty-graph rows (PW*, runs w, w2, w4) stand in")
print("| size | row | 0122: size, ok/s, save p50 s, write p50 s, xacts/ack, drain s, ack to readable p50 s, load | 0124: same | ok/s ratio | spread |")
print("|---|---|---|---|---|---|")
for sz, (lo, hi) in SIZES:
    for c in (1, 8, 64):
        a = lv(old, "write_chat", c, 8000, 9000, "write_chat") if sz == "largest" else None
        if sz == "largest" and c == 1:
            a = lv(old, "write_chat", 1, 8000, 9000, "write_chat", first=False)
        e = [r for r in old if r.get("event") == "level" and r["workload"] == "write_chat" and r["clients"] == c and r["_file"].startswith("0122-results-w") and r["session"] in (f"PW{c}",)]
        b = lv(new, "write_chat", c, lo, hi, "write_chat")

        def show(r):
            if not r:
                return "no row"
            o = r["ops"].get("write_chat", {})
            q = r.get("queue_wait") or {}
            ar = r.get("ack_to_readable") or {}
            return (f"{r.get('seed')}, {o.get('per_s')}, {cell(r, 'capture_save', 'p50', 2)}, {o.get('p50')}, {xacts(r, 'write_chat')}, {q.get('idle_s', '-')}, {ar.get('p50_s', '-')}, {r['loadavg_before']}")
        if a:
            ref = show(a)
            base = a["ops"]["write_chat"].get("per_s")
        elif sz != "largest" and e:
            ref = "empty graph: " + " / ".join(f"{r['ops']['write_chat']['per_s']} ok/s, save {cell(r, 'capture_save', 'p50', 2)} s, load {r['loadavg_before']}" for r in e)
            base = sum(r["ops"]["write_chat"]["per_s"] for r in e) / len(e)
        else:
            ref, base = "no row", None
        nb = b["ops"]["write_chat"].get("per_s") if b else None
        if not a:
            base = None  # a different size: no ratio
        print(f"| {sz} | {c} writers | {ref} | {show(b)} | {ratio(base, nb)} | {verdict(base, nb) if a else 'no 0122 row at this size'} |")

print()
print("### Read rows (ok per second; p95 s; load) at 8 and 64 clients")
print("| size | op, clients | 0122: size, ok/s, p50 s, p95 s, xacts/op, load | 0124: same | ok/s ratio | spread |")
print("|---|---|---|---|---|---|")
for sz, (lo, hi) in (("1k", (900, 1100)), ("6k", (5900, 6500)), ("largest", (7000, 9999))):
    for wl in ("search", "open", "ask"):
        for c in (8, 64):
            lo2, hi2 = (8400, 8700) if sz == "largest" else (lo, hi)
            a = lv(old, wl, c, lo2, hi2, wl)
            b = lv(new, wl, c, lo, hi, wl)

            def show(r):
                if not r:
                    return "no row"
                return f"{r.get('seed')}, {cell(r, r['workload'], 'per_s', 1)}, {cell(r, r['workload'], 'p50', 3)}, {cell(r, r['workload'], 'p95', 3)}, {xacts(r, r['workload'])}, {r['loadavg_before']}"
            ra = cell(a, wl, "per_s", 2)
            rb = cell(b, wl, "per_s", 2)
            print(f"| {sz} | {wl} {c} | {show(a)} | {show(b)} | {ratio(ra, rb)} | {verdict(ra, rb)} |")

print()
print("### Memory and database (snapshots after the reads, deep)")
for tag, rows in (("0122", old), ("0124", new)):
    for r in rows:
        if r.get("event") == "snapshot" and r.get("db_mb") is not None and r.get("rows") and "-w" not in r["_file"][:11]:
            print(f"- {tag} {r['_file'].replace('.jsonl', '')} at {r['seed']}: database {r['db_mb']} MB, server RSS {r['rss_mb']} MB, node versions {r['rows'].get('node_versions')}, commits {r['rows'].get('commits')}, load {r['loadavg']:.1f}")
