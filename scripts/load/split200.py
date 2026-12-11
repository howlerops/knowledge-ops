#!/usr/bin/env python3
"""Spec 0200: a multi-rate session (`run_row200.sh stage`) keeps one set of files for the whole session. This cuts them into one set per save level, named NAME_r<rate>, so that
summ200.py / live192.py read each as a row of its own: the level record, the acknowledged saves of the level (the file is appended level by level, `new_acked` apart), the queue samples, the job log,
the server log and the CPU samples between the level's first save (minus 130 s, for the captures' Remember jobs) and the moment its queue was idle (or the end of its wait), plus 10 s.

    python3 -I split200.py DIR NAME"""
import csv
import datetime
import gzip
import json
import os
import re
import sys

d, name = sys.argv[1], sys.argv[2]
ANSI = re.compile(r"\x1b\[[0-9;]*m")
recs = [json.loads(l, strict=False) for l in open(f"{d}/{name}.jsonl")]
acks = [l for l in open(f"{d}/{name}.jsonl.acks.jsonl")] if os.path.exists(f"{d}/{name}.jsonl.acks.jsonl") else []
levels = [r for r in recs if r.get("event") == "level" and r.get("workload") == "save_and_ask"]
pos = 0
sess_log = None
for lv in levels:
    n = lv.get("new_acked") or 0
    sl = acks[pos:pos + n]
    pos += n
    rate = lv.get("offered_rate")
    sub = f"{name}_r{rate:g}" if rate else f"{name}_l{pos}"
    t_first = min(json.loads(l)["t"] for l in sl) if sl else lv["t_load_end_epoch"] - 120
    qw = lv.get("queue_wait") or {}
    t_end = lv["t_load_end_epoch"]
    t_b = (qw.get("idle_epoch") or t_end + 900) + 10
    t_a = t_first - 130
    open(f"{d}/{sub}.jsonl", "w").write(json.dumps(lv) + "\n")
    open(f"{d}/{sub}.jsonl.acks.jsonl", "w").writelines(sl)
    with open(f"{d}/{sub}.queue.txt", "w") as f:
        for line in open(f"{d}/{name}.queue.txt"):
            x = line.split()
            if x and t_a <= float(x[0]) <= t_b:
                f.write(line)
    w = csv.writer(gzip.open(f"{d}/{sub}.joblog.csv.gz", "wt"))
    for row in csv.reader(gzip.open(f"{d}/{name}.joblog.csv.gz", "rt")):
        if t_a - 5 <= float(row[1]) <= t_b:
            w.writerow(row)
    for ext in ("claims.csv.gz", "turns.csv.gz"):
        if os.path.exists(f"{d}/{name}.{ext}"):
            with open(f"{d}/{name}.{ext}", "rb") as src, open(f"{d}/{sub}.{ext}", "wb") as dst:
                dst.write(src.read())
    with gzip.open(f"{d}/{sub}.server.log.gz", "wt") as out:
        for line in gzip.open(f"{d}/{name}.server.log.gz", "rt", errors="replace"):
            m = re.match(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d+)Z", ANSI.sub("", line))
            if not m:
                continue
            t = datetime.datetime.fromisoformat(m.group(1)).replace(tzinfo=datetime.timezone.utc).timestamp()
            if t_a <= t <= t_b:
                out.write(line)
    with open(f"{d}/{sub}.cpu.txt", "w") as f:
        for line in open(f"{d}/{name}.cpu.txt"):
            x = line.split()
            if len(x) == 5 and t_a <= float(x[0]) <= t_b:
                f.write(line)
    print(sub, "acks", len(sl), "window_s", round(t_b - t_a))
