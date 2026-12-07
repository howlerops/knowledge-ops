#!/usr/bin/env python3
"""Spec 0133: 0122, 0124 and this run, row for row, from the raw results (nothing typed by hand).

    python3 -I tables133.py            # reads results/0122-results-*.jsonl, results/0124-*.jsonl and results/0133-*.jsonl

Same sizes as 0124 (1,000, 6,000, largest). Each cell: size (Source nodes), rate, times, SQL transactions per op, drain, load at the start of
the row. 'inside spread' uses the widest run-to-run difference 0122 itself showed between repeats (30 percent, `tables124.py`)."""
import glob
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))
LIM = 0.30


def load(pat):
    rows = []
    for f in sorted(glob.glob(os.path.join(HERE, "results", pat))):
        for l in open(f):
            if l.strip():
                r = json.loads(l)
                r["_file"] = os.path.basename(f)
                rows.append(r)
    return rows


old = (load("0122-results-size-writes*.jsonl") + load("0122-results-size-s*.jsonl") + load("0122-results-size-diag.jsonl")
       + load("0122-results-w.jsonl") + load("0122-results-w2.jsonl") + load("0122-results-w4.jsonl"))
mid = load("0124-*.jsonl")
new = load("0133-*.jsonl")


def lv(rows, wl, clients, lo, hi, op=None, first=True, profiled=None):
    c = [r for r in rows if r.get("event") == "level" and r["workload"] == wl and r["clients"] == clients and lo <= (r.get("seed") or 0) <= hi
         and (op or wl) in r["ops"] and (profiled is None or bool(r.get("profile")) == profiled)]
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


def rel(a, b):
    return abs(a - b) / max(a, b)


def verdict(a, b):
    if not a or not b:
        return "no pair"
    return ("inside spread" if rel(a, b) <= LIM else "outside spread") + f" ({b / a:.2f}x)"


def show_w(r):
    if not r:
        return "no row"
    o = r["ops"].get("write_chat", {})
    q = r.get("queue_wait") or {}
    ar = r.get("ack_to_readable") or {}
    return (f"{r.get('seed')}, {o.get('per_s')}/s, save {cell(r, 'capture_save', 'p50', 2)} s, drain {q.get('idle_s', '-')} s, readable p50 {ar.get('p50_s', '-')} s "
            f"(over 60 s: {ar.get('over_60s', '-')}), xacts/ack {xacts(r, 'write_chat')}, load {r['loadavg_before']}")


def show_r(r):
    if not r:
        return "no row"
    return f"{r.get('seed')}, {cell(r, r['workload'], 'per_s', 1)}/s, p50 {cell(r, r['workload'], 'p50', 3)}, p95 {cell(r, r['workload'], 'p95', 3)}, xacts/op {xacts(r, r['workload'])}, load {r['loadavg_before']}"


SIZES = [("1k", (900, 1100)), ("6k", (5900, 6500)), ("largest", (7000, 20000))]
print("### Write rows (20 s; one writer 40 s). 0122 has no write row at 1k or 6k; 0122 largest = 8,5xx records, 0124 largest = 7,999, 0133 largest = see the seed column")
print("| size | row | 0122 | 0124 | 0133 | 0124 to 0133 |")
print("|---|---|---|---|---|---|")
for sz, (lo, hi) in SIZES:
    for c in (1, 8, 64):
        a = (lv(old, "write_chat", c, 8000, 9000, "write_chat", first=(c != 1)) if sz == "largest" else None)
        b = lv(mid, "write_chat", c, lo, hi, "write_chat", profiled=False)
        n = lv(new, "write_chat", c, lo, hi, "write_chat", profiled=False)
        key = "per_s" if c > 1 else "per_s"
        print(f"| {sz} | {c} writers | {show_w(a) if sz == 'largest' else 'no row at this size'} | {show_w(b)} | {show_w(n)} | "
              f"{verdict(cell(b, 'write_chat', key), cell(n, 'write_chat', key))}; save s {cell(b, 'capture_save', 'p50')} to {cell(n, 'capture_save', 'p50')} |")
    n = lv(new, "write_chat", 8, lo, hi, "write_chat", profiled=True)
    if n:
        print(f"| {sz} | 8 writers, with stack samples | - | {show_w(lv(mid, 'write_chat', 8, lo, hi, 'write_chat', profiled=True))} | {show_w(n)} | profiled rows are slower (gdb stops the server) |")

print()
print("### Read rows at 8 and 64 clients (ok/s, p50 s, p95 s, SQL transactions per op, load at start)")
print("| size | op, clients | 0122 | 0124 | 0133 | 0124 to 0133 |")
print("|---|---|---|---|---|---|")
for sz, (lo, hi) in SIZES:
    for wl in ("search", "open", "ask"):
        for c in (8, 64):
            lo2, hi2 = (8400, 8700) if sz == "largest" else (lo, hi)
            a = lv(old, wl, c, lo2, hi2, wl)
            b = lv(mid, wl, c, lo, hi, wl, profiled=False)
            n = lv(new, wl, c, lo, hi, wl, profiled=False)
            print(f"| {sz} | {wl} {c} | {show_r(a)} | {show_r(b)} | {show_r(n)} | {verdict(cell(b, wl, 'per_s'), cell(n, wl, 'per_s'))}; p95 {cell(b, wl, 'p95', 3)} to {cell(n, wl, 'p95', 3)} |")
