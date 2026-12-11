#!/usr/bin/env python3
"""Spike 0177 step 5: `migrate` of a second server process on the current schema while 8 writers commit, from `NAME.jsonl` (the level record with `second_start`), `NAME.migrate.txt`
(the `SPIKE migrate_ms=` lines of both processes and the error lines of the second) and `NAME.jsonl.acks.jsonl` (every acknowledged save).

    python3 -I migrate192.py DIR NAME

Prints: the migrate time of each process, the time from the second process's start to its first health answer, the saves acknowledged a second in the 10 s before and after the start, the
slowest acknowledged-to-acknowledged gap of any writer window around it, the writers' errors, and the error lines of the second process."""
import json
import os
import sys


def main(d, name):
    lv = {}
    for line in open(os.path.join(d, f"{name}.jsonl")):
        try:
            r = json.loads(line)
        except ValueError:
            continue
        if r.get("event") == "level":
            lv = r
        if r.get("event") == "second_server":
            lv["second_event"] = r
    sec = lv.get("second_start") or lv.get("second_event") or {}
    t_start = sec.get("t_start_epoch")
    acks = sorted(json.loads(l)["t"] for l in open(os.path.join(d, f"{name}.jsonl.acks.jsonl")) if l.strip())
    out = {"name": name, "second": {k: sec.get(k) for k in ("started", "healthz_s", "t_start_epoch")}, "migrate_txt": open(os.path.join(d, f"{name}.migrate.txt")).read().strip().splitlines()}
    if t_start and acks:
        b = [t for t in acks if t_start - 10 <= t < t_start]
        a = [t for t in acks if t_start <= t < t_start + 10]
        a2 = [t for t in acks if t_start + 10 <= t < t_start + 20]
        out["saves_per_s"] = {"10 s before": round(len(b) / 10, 2), "first 10 s after": round(len(a) / 10, 2), "next 10 s": round(len(a2) / 10, 2)}
        win = [t for t in acks if t_start - 5 <= t <= t_start + 15]
        out["max_gap_between_acks_s"] = round(max((y - x for x, y in zip(win, win[1:])), default=0), 2)
    ops = lv.get("ops", {})
    out["writer_ops"] = {k: {"ok": v.get("ok"), "p50": v.get("p50"), "p95": v.get("p95"), "p99": v.get("p99"), "errors": v.get("errors")} for k, v in ops.items()}
    out["verify"] = lv.get("verify")
    print(json.dumps(out, indent=1))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
