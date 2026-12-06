#!/usr/bin/env python3
"""Writes the spec 0112 plans next to this file: python3 -I plans112.py [outdir].
Binaries are private copies in /var/tmp/ko-load112 (see README)."""
import json
import os
import sys

OG = "/var/tmp/ko-load112/ko-server-omnigraph"
MEM = "/var/tmp/ko-load112/ko-server"
out = sys.argv[1] if len(sys.argv) > 1 else os.path.dirname(os.path.abspath(__file__))


def sess(label, server, kind, levels, seed=0, people=64, env=None, **kw):
    s = {"label": label, "server": server, "kind": kind, "pg": True, "build": "release", "seed": seed,
         "people": people, "max_rss_mb": 8192, "levels": levels}
    if kind == "omni":
        s["storage"] = "s3"
    if env:
        s["env"] = env
    s.update(kw)
    return s


def write(name, sessions):
    with open(os.path.join(out, name), "w") as f:
        json.dump({"sessions": sessions}, f, indent=1)


# 1. writes and backlog: 1, 8, 64, 256 writers, 20 s; coalescing on (default) and off (=1); both servers
ws = []
for tag, binary, kind in (("O", OG, "omni"), ("M", MEM, "mem")):
    for coalesce_off in (False, True):
        for n in (1, 8, 64, 256):
            ws.append(sess(f"{tag}W{n}{'c1' if coalesce_off else ''}", binary, kind,
                           [{"workload": "write_chat", "clients": n, "secs": 20, "warm": 2, "drain": 900}],
                           env={"KO_INGEST_COALESCE": "1"} if coalesce_off else None))
write("plan_w112.json", ws)

# 2. interviews (4, 8 writers) and uploads (8 writers); persistent first, then in memory
iv = []
for tag, binary, kind in (("O", OG, "omni"), ("M", MEM, "mem")):
    iv.append(sess(f"{tag}I4", binary, kind, [{"workload": "write_interview", "clients": 4, "secs": 20, "warm": 2, "drain": 900}], people=32))
    iv.append(sess(f"{tag}I8", binary, kind, [{"workload": "write_interview", "clients": 8, "secs": 20, "warm": 2, "drain": 900}], people=32))
    iv.append(sess(f"{tag}U8", binary, kind, [{"workload": "write_file", "clients": 8, "secs": 20, "warm": 2, "drain": 900}], people=32))
write("plan_iv112.json", iv)


# 3 to 6. sizes, reads, mixed, restart on the persistent server
def reads(sizes=(8, 64, 256, 1024)):
    lv = []
    for wl in ("search", "open", "list_files"):
        for c in sizes:
            lv.append({"workload": wl, "clients": c, "secs": 20, "warm": 5})
    for c in (8, 64, 256):
        lv.append({"workload": "ask", "clients": c, "secs": 20, "warm": 5})
    return lv


def size_session(label, stages, seed_conc, mode="chat", mix=True):
    """stages: sizes to reach (the first is the session's `seed`). Reads after each stage."""
    levels = [{"workload": "snapshot"}] + reads()
    for s in stages[1:]:
        levels += [{"workload": "seed", "to": s, "concurrency": seed_conc, "mode": mode, "every": 500}, {"workload": "snapshot"}] + reads()
    if mix:
        levels += [{"workload": "mix", "clients": 256, "secs": 60, "warm": 5, "drain": 1200}, {"workload": "snapshot"},
                   {"workload": "restart"}, {"workload": "snapshot"}]
    return sess(label, OG, "omni", levels, seed=stages[0], seed_concurrency=seed_conc, people=128, seed_drain=1800)


if __name__ == "__main__":
    write("plan_size112.json", [size_session("OS", [1000, 10000], 8)])
