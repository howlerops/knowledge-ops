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


def size_session(label, budget_s, seed_conc=4):
    """One persistent session: seed 1,000, reads; to 3,000, reduced reads; toward 10,000 within
    `budget_s` of seeding, full reads, mixed 90/10 at 256 clients for 60 s, restart."""
    snap = {"workload": "snapshot", "deep": True}
    levels = [snap] + reads()
    levels += [{"workload": "seed", "to": 3000, "concurrency": seed_conc, "every": 250}, snap] + reads((8, 64, 256))[:0] + \
        [l for l in reads() if l["clients"] in (8, 64, 256) and l["workload"] != "ask"] + \
        [{"workload": "ask", "clients": c, "secs": 20, "warm": 5} for c in (8, 64)]
    levels += [{"workload": "seed", "to": 10000, "concurrency": seed_conc, "every": 250, "budget_s": budget_s}, snap] + reads()
    levels += [{"workload": "mix", "clients": 256, "secs": 60, "warm": 5, "drain": 1500}, snap,
               {"workload": "restart"}, {"workload": "snapshot"}]
    return sess(label, OG, "omni", levels, seed=1000, seed_concurrency=seed_conc, people=128, seed_drain=1800)


if __name__ == "__main__":
    write("plan_size112.json", [size_session("OS", 6300)])


def attach_session(label, server_pid, stub_pid, already, budget_s, to=3000, seed_conc=4):
    """Continues the persistent session `label` (see `attach` in run_matrix.py) from `already` records:
    reads at that size, seeding to `to` (stopping after `budget_s` seconds of writing), reads, mixed, restart."""
    snap = {"workload": "snapshot", "deep": True}
    levels = [snap] + reads()
    levels += [{"workload": "seed", "to": to, "concurrency": seed_conc, "every": 250, "budget_s": budget_s}, snap] + reads()
    levels += [{"workload": "mix", "clients": 256, "secs": 60, "warm": 5, "drain": 1500}, snap,
               {"workload": "restart"}, {"workload": "snapshot"}]
    s = sess(label, OG, "omni", levels, seed=already, seed_concurrency=seed_conc, people=128, seed_drain=5400)
    s["attach"] = {"server_pid": server_pid, "stub_pid": stub_pid, "already": already}
    return s


def attach_final(label, server_pid, stub_pid, already, budget_s, to=3000, seed_conc=4, first_restart=True):
    """Second continuation (after the ask rows took the server to 7.4 GB and the seeding guard stopped the
    stage): restart first (clean memory, and the restart row at that size), seed, the reads without ask,
    restart at the largest size, then ask 8, the mixed run, and the heavy ask levels last, each after a restart,
    because 64 or 256 asks in flight cost gigabytes."""
    snap = {"workload": "snapshot", "deep": True}
    rd = [l for l in reads() if l["workload"] != "ask"]
    ask = lambda c: {"workload": "ask", "clients": c, "secs": 20, "warm": 5}
    levels = ([{"workload": "restart"}] if first_restart else []) + [snap,
              {"workload": "seed", "to": to, "concurrency": seed_conc, "every": 250, "budget_s": budget_s}, snap] + rd + \
        [{"workload": "restart"}, ask(8), {"workload": "mix", "clients": 256, "secs": 60, "warm": 5, "drain": 1500}, snap,
         {"workload": "restart"}, ask(64), snap, {"workload": "restart"}, ask(256), snap]
    s = sess(label, OG, "omni", levels, seed=already, seed_concurrency=seed_conc, people=128, seed_drain=5400)
    s["attach"] = {"server_pid": server_pid, "stub_pid": stub_pid, "already": already}
    return s


if __name__ == "__main__" and len(sys.argv) > 4 and sys.argv[2] == "attach2":
    write("plan_size3.json", [attach_final("OS", int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5]), float(sys.argv[6]),
                                           first_restart=(len(sys.argv) < 8 or sys.argv[7] != "norestart"))])

if __name__ == "__main__" and len(sys.argv) > 4 and sys.argv[2] == "attach":
    write("plan_size2.json", [attach_session("OS", int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5]), float(sys.argv[6]))])


def second_size_session(label="OS2", seed=1000, seed_conc=4):
    """The persistent session once more, alone on the machine (the first run had two harness processes
    running against one server for part of the time, see the spike), kept on disk if a guard fires
    (`keep_data`): seed, reads (ask 8 only), restart idle, the mixed run, restart again, then the heavy ask
    levels, each after a restart (64 or 256 asks in flight cost gigabytes)."""
    snap = {"workload": "snapshot", "deep": True}
    ask = lambda c: {"workload": "ask", "clients": c, "secs": 20, "warm": 5}
    rd = [l for l in reads() if l["workload"] != "ask"]
    levels = [snap] + rd + [ask(8), snap, {"workload": "restart"}, snap,
              {"workload": "mix", "clients": 256, "secs": 60, "warm": 5, "drain": 2400}, snap,
              {"workload": "restart"}, ask(16), snap, {"workload": "restart"}, ask(64), snap, {"workload": "restart"}, ask(256), snap]
    s = sess(label, OG, "omni", levels, seed=seed, seed_concurrency=seed_conc, people=128, seed_drain=5400)
    s["keep_data"] = True
    return s


if __name__ == "__main__" and len(sys.argv) > 2 and sys.argv[2] == "second":
    write("plan_size4.json", [second_size_session()])


def restart_under_load(n=3):
    """Spec 0112 finding check: SIGTERM the persistent server while jobs of acknowledged saves are still
    running (the level ends without waiting), start it again, wait for the queue and read every
    acknowledged write back; the `verify` event also carries the ledger route's status."""
    out = []
    for i in range(n):
        out.append(sess(f"RU{i + 1}", OG, "omni",
                        [{"workload": "write_chat", "clients": 4, "secs": 12, "warm": 2, "no_wait": True},
                         {"workload": "restart"}, {"workload": "verify", "drain": 600}],
                        people=32))
    return out


def wedge_repeats(n=4):
    """The 16-writer, 20 s row of section 1 repeated at the default log level (a tenant went unreadable in 3 of the first 12
    runs of 8 to 16 writers)."""
    return [sess(f"WR{i + 1}", OG, "omni", [{"workload": "write_chat", "clients": 16, "secs": 20, "warm": 2, "drain": 300},
                                           {"workload": "verify", "drain": 300}, {"workload": "restart"}, {"workload": "verify", "drain": 300}])
            for i in range(n)]


if __name__ == "__main__" and len(sys.argv) > 2 and sys.argv[2] == "extra":
    write("plan_ru112.json", restart_under_load())
    write("plan_wr112.json", wedge_repeats())


def third_size_session(label="OS3", seed=1000, seed_conc=4):
    """Fresh seed of 1,000 saves, then a warm mixed run (a short search level first), kept on disk
    (`keep_data`) so that a failed step can be repeated with `attach`."""
    snap = {"workload": "snapshot", "deep": True}
    levels = [snap, {"workload": "search", "clients": 8, "secs": 10, "warm": 2}, snap,
              {"workload": "mix", "clients": 256, "secs": 60, "warm": 5, "drain": 2400}, {"workload": "verify", "drain": 1200}, snap]
    s = sess(label, OG, "omni", levels, seed=seed, seed_concurrency=seed_conc, people=128, seed_drain=5400)
    s["keep_data"] = True
    return s


if __name__ == "__main__" and len(sys.argv) > 2 and sys.argv[2] == "third":
    write("plan_size5.json", [third_size_session()])
