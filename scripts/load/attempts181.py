#!/usr/bin/env python3
"""Spike 0177 step 5: what one lost ingest attempt repeats, and who moved the head, from a statement-logged row.

    python3 -I attempts181.py PGLOG.gz FROM_EPOCH TO_EPOCH ATTEMPTS [TOP]

FROM and TO bound a stretch of one ingest job's reruns (the debug lines `head moved: running the job again lost=N` of the server log), ATTEMPTS is how many lost attempts it holds. Prints:
 - commits written in the stretch by message and by connection (INSERT INTO commits, the message read from its parameters): who moved the head;
 - the statements of the stretch by shape, per lost attempt (runs and time inside Postgres), the harness's own samplers taken out."""
import collections
import re
import sys

sys.path.insert(0, __file__.rsplit("/", 1)[0])
import pglog166 as p  # noqa: E402
import pglog181 as q  # noqa: E402

SAMPLER = ("select coalesce(sum((state='queued')", "select extract(epoch from now()), state", "select 'xacts'")

if __name__ == "__main__":
    path, a, b, n = sys.argv[1], float(sys.argv[2]) * 1e6, float(sys.argv[3]) * 1e6, int(sys.argv[4])
    top = int(sys.argv[5]) if len(sys.argv) > 5 else 14
    agg = collections.defaultdict(lambda: [0, 0.0])
    msgs = collections.Counter()
    total = tot_ms = 0
    pids = collections.Counter()
    for r in p.records(path):
        if r["level"] != "LOG" or not (a <= r["t"] <= b):
            continue
        m = p.DUR.match(r["text"])
        if not m or m.group(2) not in ("execute", "statement"):
            continue
        sql = p.norm(m.group(4))
        if sql.startswith(SAMPLER):
            continue
        ms = float(m.group(1))
        k = q.shape(sql)
        if k.startswith("INSERT INTO commits"):
            mm = re.search(r'"message": ?"([^"]{0,40})', r["detail"])
            msgs[(mm.group(1) if mm else "?")] += 1
        agg[k][0] += 1
        agg[k][1] += ms
        total += 1
        tot_ms += ms
        pids[r["pid"]] += 1
    print(f"stretch {(b - a) / 1e6:.2f} s, {n} lost attempts: {total} statements, {tot_ms / 1000:.2f} s inside Postgres; per lost attempt {total / n:.1f} statements, {tot_ms / n:.1f} ms in Postgres")
    print("commits written in the stretch, by message:")
    for k, v in msgs.most_common():
        print(f"  {v:5d}  {k}")
    print("connections by statements:", pids.most_common(6))
    print("-- by runs a lost attempt")
    for k, v in sorted(agg.items(), key=lambda kv: -kv[1][0])[:top]:
        print(f"{v[0] / n:7.2f} runs {v[1] / n:8.2f} ms  {k}")
