"""Turns results/stage-*.jsonl into the markdown tables of the report. Run: python3 -I tables.py"""
import json, glob, re, sys

def load(path):
    out = []
    for line in open(path):
        line = line.strip()
        if line.startswith("{"):
            out.append(json.loads(line))
    return out

def f(x, d=1):
    return f"{x:.{d}f}" if isinstance(x, (int, float)) else str(x)

def stages():
    return sorted({int(re.search(r"stage-(\d+)-", p).group(1)) for p in glob.glob("results/stage-*-*.jsonl")})

def writes_table(n):
    rows = [r for r in load(f"results/stage-{n}-writes.jsonl") if r.get("event") == "writes"]
    print(f"\n#### Writes at {n:,} nodes stored\n")
    print("| writers | nodes per commit | mode | path | commits/s | node rows/s | p50 ms | p95 ms | p99 ms | attempts per commit | load |")
    print("|---|---|---|---|---|---|---|---|---|---|---|")
    for r in rows:
        path = ("unconditional" if r["unconditional"] else "expected head + retry") + (" + group commit" if r.get("group") else "") + (f" + backoff {r['backoff_us']}us" if r.get("backoff_us") else "") + (" [synchronous_commit=off]" if r.get("sync_off") else "")
        att = r["attempts"] / max(r["commits"], 1)
        print(f"| {r['writers']} | {r['size']} | {r['mode']} | {path} | {f(r['commits_per_s'])} | {f(r['node_rows_per_s'],0)} | {f(r['p50_ms'])} | {f(r['p95_ms'])} | {f(r['p99_ms'])} | {f(att)} | {f(r['load_start'])}-{f(r['load_end'])} |")

def reads_table(n):
    rows = [r for r in load(f"results/stage-{n}-reads.jsonl") if r.get("event") == "reads"]
    print(f"\n#### Reads at {n:,} nodes stored\n")
    print("| op | readers | ops/s | p50 ms | p95 ms | p99 ms | rows per op | errors | load |")
    print("|---|---|---|---|---|---|---|---|---|")
    for r in rows:
        print(f"| {r['op']} | {r['readers']} | {f(r['per_s'],0)} | {f(r['p50_ms'],2)} | {f(r['p95_ms'],2)} | {f(r['p99_ms'],2)} | {f(r['rows_returned_per_op'],0)} | {r['errors']} | {f(r['load_start'])}-{f(r['load_end'])} |")

def sizes_table():
    print("\n#### Size by stage (MiB)\n")
    print("| nodes | node_versions heap | tokens GIN | pkey | type idx | edge_versions + idx | commits + idx | total |")
    print("|---|---|---|---|---|---|---|---|")
    for n in stages():
        try:
            rs = [r for r in load(f"results/stage-{n}-reads.jsonl") if r.get("event") == "sizes"]
        except OSError:
            continue
        if not rs: continue
        r = rs[0]; m = {x["name"]: x["mib"] for x in r["relations"]}
        edge = sum(v for k, v in m.items() if k.startswith("edge_versions"))
        com = sum(v for k, v in m.items() if k.startswith("commits"))
        tot = sum(v for k, v in m.items())
        print(f"| {n:,} | {f(m.get('node_versions',0))} | {f(m.get('node_versions_tokens',0))} | {f(m.get('node_versions_pkey',0))} | {f(m.get('node_versions_ty',0))} | {f(edge)} | {f(com)} | {f(tot)} (+TOAST {f(r['toast_mib'])}) |")

if __name__ == "__main__" and "compact" not in sys.argv[1:]:
    what = sys.argv[1:] or ["writes", "reads", "sizes"]
    if "sizes" in what: sizes_table()
    for n in stages():
        if "writes" in what:
            try: writes_table(n)
            except OSError: pass
        if "reads" in what:
            try: reads_table(n)
            except OSError: pass


def compact():
    """The two compact tables of the report: writes by (path, writers, size) across stages; reads by op."""
    st = stages()
    W = {n: [r for r in load(f"results/stage-{n}-writes.jsonl") if r.get("event") == "writes"] for n in st}

    def pick(n, **kw):
        out = [r for r in W[n] if all(r.get(k) == v for k, v in kw.items()) and not r.get("sync_off") and not r.get("backoff_us")]
        return out[0] if out else None

    def cell(r):
        return "-" if r is None else f"{r['commits_per_s']:.0f} ({r['p50_ms']:.0f} / {r['p95_ms']:.0f})"

    for title, kw in [
        ("expected head + retry (what callers do)", dict(unconditional=False, mode="update", group=False)),
        ("no expected head, group commit on", dict(unconditional=True, mode="update", group=True)),
    ]:
        print(f"\n#### {title}: commits per second (time per commit p50 / p95 ms)\n")
        print("| writers | nodes per commit | " + " | ".join(f"{n:,} nodes" for n in st) + " |")
        print("|---|---|" + "---|" * len(st))
        for w in (1, 8, 64):
            for s in (1, 10, 100):
                cells = [cell(pick(n, writers=w, size=s, **kw)) for n in st]
                if all(c == "-" for c in cells):
                    continue
                print(f"| {w} | {s} | " + " | ".join(cells) + " |")
    print("\n#### other write cells (10 nodes per commit)\n")
    print("| cell | " + " | ".join(f"{n:,}" for n in st) + " |")
    print("|---|" + "---|" * len(st))
    for label, kw in [
        ("8 writers, no expected head, no group commit", dict(writers=8, size=10, unconditional=True, group=False)),
        ("64 writers, no expected head, no group commit", dict(writers=64, size=10, unconditional=True, group=False)),
        ("8 writers, new nodes, expected head + retry", dict(writers=8, size=10, mode="new", unconditional=False)),
        ("64 writers, new nodes, group commit", dict(writers=64, size=10, mode="new", unconditional=True, group=True)),
    ]:
        print(f"| {label} | " + " | ".join(cell(pick(n, **kw)) for n in st) + " |")
    for label, kw in [
        ("8 writers, expected head + 0-2 ms backoff", dict(writers=8, size=10, backoff_us=2000)),
        ("64 writers, expected head + 0-2 ms backoff", dict(writers=64, size=10, backoff_us=2000)),
        ("1 writer, synchronous_commit=off (diagnostic)", dict(writers=1, size=10, sync_off=True)),
        ("8 writers, group commit, synchronous_commit=off (diagnostic)", dict(writers=8, size=10, sync_off=True)),
    ]:
        cells = []
        for n in st:
            r = [x for x in W[n] if all(x.get(k) == v for k, v in kw.items())]
            cells.append(cell(r[0] if r else None))
        print(f"| {label} | " + " | ".join(cells) + " |")

    R = {n: [r for r in load(f"results/stage-{n}-reads.jsonl") if r.get("event") == "reads"] for n in st}
    print("\n#### reads: p50 / p95 ms (1 reader; 64 readers)\n")
    print("| op | " + " | ".join(f"{n:,} nodes" for n in st) + " |")
    print("|---|" + "---|" * len(st))
    ops = ["get", "get_branch", "old_get", "older_get", "list_first", "list_page_mid", "old_list_first", "list_all", "old_list_all", "history", "edges", "log", "search"]
    for op in ops:
        cells = []
        for n in st:
            one = [r for r in R[n] if r["op"] == op and r["readers"] == 1]
            many = [r for r in R[n] if r["op"] == op and r["readers"] > 1]
            a = f"{one[0]['p50_ms']:.2f} / {one[0]['p95_ms']:.2f}" if one else "-"
            b = f"{many[0]['p50_ms']:.1f} / {many[0]['p95_ms']:.1f} ({many[0]['readers']}r, {many[0]['per_s']:.0f}/s)" if many else "-"
            cells.append(f"{a}; {b}")
        print(f"| {op} | " + " | ".join(cells) + " |")


if __name__ == "__main__" and "compact" in sys.argv[1:]:
    compact()
