#!/usr/bin/env python3
"""Spike 0174 step 6: how far behind packs are when written, and whether the next refresh catches them up.

    python3 -I behind174.py DBNAME M0 [--json]        DBNAME is the row's database (ko_w174, restored for the row and left as the row ended); M0 is the commit seq before the row

(A) for every pack version written after M0: gap = (seq of the commit that wrote it) - 1 - (seq of the commit named by its built_from) = commits between built_from and the head it
    was committed on (0 = built at the head it was committed on). By refresh commit: packs, packs with gap > 0, largest gap.
(B) the end state, read after the row's tail wait (the writers stopped 90 s or more before): for the latest version of each pack, whether the selection the builder would make now
    (behind174_end.sql: active claims of the pack's target, belief >= 0.2, at most 40, best belief first, no confidential claim for the open profile) differs from what it cites in a way
    that matters: a cited claim is no longer eligible, or an uncited eligible claim would be selected (room left, or belief above the lowest cited). Ties between equal beliefs are not
    counted. Written from the builder's rule in `crates/packs` (`PackConfig`), not by calling it."""
import json
import subprocess
import sys

PG = ["psql", "-h", "127.0.0.1", "-p", "55432", "-U", "ko", "-Atq", "-F", "|"]


def q(db, sql):
    r = subprocess.run(PG + ["-d", db, "-c", sql], capture_output=True, text=True)
    if r.returncode:
        sys.exit(r.stderr[:300])
    return [l.split("|") for l in r.stdout.splitlines() if l]


def analyze(db, m0):
    a = q(db, f"""with pv as (select node_id, seq s, props->>'built_from' bf from node_text where ty='Pack' and seq > {m0}),
 j as (select pv.s, c.seq b from pv join commits c on c.id = pv.bf)
 select s, count(*), sum((s-1-b>0)::int), max(s-1-b), min(s-1-b) from j group by s order by s""")
    commits = [{"seq": int(r[0]), "packs": int(r[1]), "behind": int(r[2]), "max_gap": int(r[3]), "min_gap": int(r[4])} for r in a]
    tot = sum(c["packs"] for c in commits)
    bh = sum(c["behind"] for c in commits)
    gaps = q(db, f"""with pv as (select node_id, seq s, props->>'built_from' bf from node_text where ty='Pack' and seq > {m0}),
 j as (select pv.s - 1 - c.seq g from pv join commits c on c.id = pv.bf)
 select g, count(*) from j group by g order by g""")
    gl = [(int(g), int(n)) for g, n in gaps]
    def pct(p):
        if not tot:
            return None
        k, acc = p / 100 * tot, 0
        for g, n in gl:
            acc += n
            if acc >= k:
                return g
    import os
    sql = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "behind174_end.sql")).read()
    b = q(db, "\n".join(l for l in sql.splitlines() if not l.startswith("--")).rstrip().rstrip(";"))
    end = [{"kind": r[0], "packs": int(r[1]), "behind": int(r[2])} for r in b]
    head = q(db, "select max(seq) from commits")[0][0]
    return {"written": tot, "written_behind": bh, "gap_p50": pct(50), "gap_p95": pct(95), "gap_max": gl[-1][0] if gl else None, "refresh_commits": len(commits), "head": int(head),
            "commits": commits, "end": end, "end_packs": sum(e["packs"] for e in end), "end_behind": sum(e["behind"] for e in end)}


if __name__ == "__main__":
    r = analyze(sys.argv[1], sys.argv[2])
    if "--json" in sys.argv:
        print(json.dumps(r))
    else:
        r = dict(r)
        c = r.pop("commits")
        print(json.dumps(r))
        for x in c:
            print(x)
