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
        path = ("unconditional" if r["unconditional"] else "expected head + retry") + (" + group commit" if r.get("group") else "")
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

if __name__ == "__main__":
    what = sys.argv[1:] or ["writes", "reads", "sizes"]
    if "sizes" in what: sizes_table()
    for n in stages():
        if "writes" in what:
            try: writes_table(n)
            except OSError: pass
        if "reads" in what:
            try: reads_table(n)
            except OSError: pass
