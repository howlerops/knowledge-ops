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
    wv = ",".join(f"{k.split(':')[1]}" for k in (r.get("work_values") or {}))
    return (f"{r.get('seed')}, {o.get('per_s')}/s, work={wv or '-'}, save {cell(r, 'capture_save', 'p50', 2)} s, drain {q.get('idle_s', '-')} s, readable p50 {ar.get('p50_s', '-')} s "
            f"(over 60 s: {ar.get('over_60s', '-')}), xacts/ack {xacts(r, 'write_chat')}, load {r['loadavg_before']}")


def show_r(r):
    if not r:
        return "no row"
    return f"{r.get('seed')}, {cell(r, r['workload'], 'per_s', 1)}/s, p50 {cell(r, r['workload'], 'p50', 3)}, p95 {cell(r, r['workload'], 'p95', 3)}, xacts/op {xacts(r, r['workload'])}, load {r['loadavg_before']}"


# size rows: (name, 0122 range, 0124 range, 0133 range). The 0133 'mid' row is 2,498 records (not 6,000; see the report) and the 'largest' row
# has a queue of 5,000 to 7,700 jobs behind it (not drained: see the report), so only the acknowledged rates and the reads are comparable, with a warning.
SIZES = [("1k", (900, 1100), (900, 1100), (900, 1100)),
         ("mid (0124: 6,006; 0133: 2,498)", (5900, 6500), (5900, 6500), (2400, 2600)),
         ("largest (0124: 7,999; 0133: 7,066, queue not drained)", (8400, 9000), (7000, 9999), (7000, 7100))]
print("### Write rows (20 s; one writer 40 s). 0122 has no write row at 1k or mid; 0122 largest = 8,5xx records")
print("| size | row | 0122 | 0124 | 0133 | 0124 to 0133 |")
print("|---|---|---|---|---|---|")
for sz, r22, r24, r33 in SIZES:
    for c in (1, 8, 64):
        a = (lv(old, "write_chat", c, 8000, 9000, "write_chat", first=(c != 1)) if sz.startswith("largest") else None)
        b = lv(mid, "write_chat", c, *r24, "write_chat", profiled=False)
        n = lv(new, "write_chat", c, *r33, "write_chat", profiled=False)
        print(f"| {sz} | {c} writers | {show_w(a) if a else 'no row at this size'} | {show_w(b)} | {show_w(n)} | "
              f"{verdict(cell(b, 'write_chat', 'per_s'), cell(n, 'write_chat', 'per_s'))}; save s {cell(b, 'capture_save', 'p50')} to {cell(n, 'capture_save', 'p50')} |")
    n = lv(new, "write_chat", 8, *r33, "write_chat", profiled=True)
    if n:
        print(f"| {sz} | 8 writers, with stack samples | - | {show_w(lv(mid, 'write_chat', 8, *r24, 'write_chat', profiled=True))} | {show_w(n)} | profiled rows are slower (gdb stops the server) |")

print()
print("### Read rows at 8 and 64 clients (ok/s, p50 s, p95 s, SQL transactions per op, load at start)")
print("| size | op, clients | 0122 | 0124 | 0133 | 0124 to 0133 |")
print("|---|---|---|---|---|---|")
for sz, r22, r24, r33 in SIZES:
    for wl in ("search", "open", "ask"):
        for c in (8, 64):
            a = lv(old, wl, c, *r22, wl)
            b = lv(mid, wl, c, *r24, wl, profiled=False)
            n = lv(new, wl, c, *r33, wl, profiled=False)
            print(f"| {sz} | {wl} {c} | {show_r(a)} | {show_r(b)} | {show_r(n)} | {verdict(cell(b, wl, 'per_s'), cell(n, wl, 'per_s'))}; p95 {cell(b, wl, 'p95', 3)} to {cell(n, wl, 'p95', 3)} |")
