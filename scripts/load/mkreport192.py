#!/usr/bin/env python3
"""Spec 0192: fills the tables of the report from results/0192/.

    python3 -I mkreport192.py TEMPLATE.md > docs/spikes/0192-refresh-beside-lane-measured.md

A line `@@KIND name name ...@@` in the template is replaced by the table `table192e.py KIND name ...` prints (KIND: live, refresh, lane, ask, correct), or by `heldtable192.py` for KIND `held`
(read from /var/tmp/ko-load192/res while that exists, else from results/0192)."""
import contextlib
import io
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import table192e  # noqa: E402


def table(kind, names):
    if kind == "held":
        src = "/var/tmp/ko-load192/res" if os.path.exists("/var/tmp/ko-load192/res") else os.path.join(HERE, "results", "0192")
        return subprocess.run([sys.executable, "-I", os.path.join(HERE, "heldtable192.py"), src] + names, capture_output=True, text=True).stdout.rstrip()
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        getattr(table192e, kind)(names)
    return buf.getvalue().rstrip()


def main(path):
    out = []
    for line in open(path):
        m = re.fullmatch(r"@@(\w+) ([^@]*)@@\s*", line)
        out.append(table(m.group(1), m.group(2).split()) + "\n" if m else line)
    sys.stdout.write("".join(out))


if __name__ == "__main__":
    main(sys.argv[1])
