#!/usr/bin/env python3
"""Spike 0169: which thread of the server is busy. thread_cpu.py PID SECS: CPU a thread (name, tid) used over SECS, then a gdb backtrace (30 frames) of the busiest one. Read-only attach; only the pid it is given."""
import os, subprocess, sys, time
pid, secs = sys.argv[1], float(sys.argv[2])
def snap():
    out = {}
    for t in os.listdir(f"/proc/{pid}/task"):
        try:
            s = open(f"/proc/{pid}/task/{t}/stat").read()
            name = s[s.index("(") + 1:s.rindex(")")]
            f = s[s.rindex(")") + 2:].split()
            out[t] = (name, int(f[11]) + int(f[12]))
        except OSError:
            pass
    return out
a = snap(); time.sleep(secs); b = snap()
d = sorted(((b[t][1] - a[t][1], b[t][0], t) for t in b if t in a), reverse=True)
for ticks, name, t in d[:6]:
    print(f"tid {t} {name}: {ticks / 100 / secs:.2f} cores")
top = d[0][2]
out = subprocess.run(["gdb", "-p", pid, "-batch", "-ex", "thread apply all bt 30"], capture_output=True, text=True, timeout=180).stdout
for th in out.split("\nThread ")[1:]:
    if f"LWP {top}" in th.split("\n")[0]:
        print("Thread " + th[:6000])
