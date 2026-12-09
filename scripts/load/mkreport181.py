#!/usr/bin/env python3
"""Spec 0181: fills the tables of the report from results/0181/.

    python3 -I mkreport181.py TEMPLATE.md > docs/spikes/0181-refresh-beside-lane-measured.md

A line `@@KIND name name ...@@` in the template is replaced by the table `table181e.py KIND name ...` prints (KIND: live, refresh, lane, ask, correct), or by `heldtable181.py` for KIND `held`
(read from /var/tmp/ko-load181/res while that exists, else from results/0181)."""
import contextlib
import io
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import table181e  # noqa: E402


def table(kind, names):
    if kind == "held":
        src = "/var/tmp/ko-load181/res" if os.path.exists("/var/tmp/ko-load181/res") else os.path.join(HERE, "results", "0181")
        return subprocess.run([sys.executable, "-I", os.path.join(HERE, "heldtable181.py"), src] + names, capture_output=True, text=True).stdout.rstrip()
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        getattr(table181e, kind)(names)
    return buf.getvalue().rstrip()


def main(path):
    out = []
    for line in open(path):
        m = re.fullmatch(r"@@(\w+) ([^@]*)@@\s*", line)
        out.append(table(m.group(1), m.group(2).split()) + "\n" if m else line)
    sys.stdout.write("".join(out))


if __name__ == "__main__":
    main(sys.argv[1])
