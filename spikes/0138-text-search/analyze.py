#!/usr/bin/env python3
"""Reads results/bench.jsonl; prints the tables (markdown)."""
import json, collections, statistics, sys
rows = [json.loads(l) for l in open("results/bench.jsonl")]
rows = [r for r in rows if not r.get("label")]
by = {(r["schema"], r["qkind"], r["limit"], r["cand"]): r for r in rows}


def spread(r, key):
    v = [p[key] for p in r["passes"] if p[key] is not None]
    return f"{statistics.median(v):.0f} ({min(v):.0f}-{max(v):.0f})" if v else "-"


def cmp(r, ref):
    if not ref:
        return "-", "-", "-"
    n = same = ordered = 0
    ov = []
    for i, ids in r["results"].items():
        if i not in ref["results"]:
            continue
        b = ref["results"][i]
        n += 1
        ov.append(len(set(ids) & set(b)) / max(1, len(b)))
        same += set(ids) == set(b)
        ordered += ids == b
    return (f"{statistics.mean(ov):.3f}" if ov else "-", f"{same}/{n}", f"{ordered}/{n}")


print("| corpus | size | queries | limit | candidate | n | p50 ms (min-max of 3) | p95 ms (min-max) | buffers/query | overlap@L vs today | same set | same order |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|")
for r in sorted(rows, key=lambda r: (r["corpus"], r["size"], r["qkind"], r["limit"], ["base", "exact_step", "exact_jump", "cap5", "cap20", "idf5", "idf20", "tsv"].index(r["cand"]))):
    ref = by.get((r["schema"], r["qkind"], 8, "base")) if r["limit"] == 8 else by.get((r["schema"], r["qkind"], r["limit"], "base")) or by.get((r["schema"], r["qkind"], r["limit"], "exact_step"))
    if r["cand"] == "base":
        o = ("-", "-", "-")
    else:
        o = cmp(r, ref)
    b = [x for x in r["buf_mean_per_query"] if x]
    print(f"| {r['corpus']} | {r['size']} | {r['qkind']} | {r['limit']} | {r['cand']} | {r['n_queries']}{'*' if r['cut_by_deadline'] else ''} | {spread(r, 'p50')} | {spread(r, 'p95')} | {statistics.median(b):.0f} | {o[0]} | {o[1]} | {o[2]} |" if b else
          f"| {r['corpus']} | {r['size']} | {r['qkind']} | {r['limit']} | {r['cand']} | {r['n_queries']}{'*' if r['cut_by_deadline'] else ''} | {spread(r, 'p50')} | {spread(r, 'p95')} | - | {o[0]} | {o[1]} | {o[2]} |")

print("\n### labelled runs\n")
allrows = [json.loads(l) for l in open("results/bench.jsonl")]
lab = [r for r in allrows if r.get("label")]
p3base = {(r["schema"], r["qkind"]): r for r in lab if r["label"] == "p3" and r["cand"] == "base"}
print("| label | corpus | size | queries | limit | candidate | n | p50 ms (min-max) | p95 ms (min-max) | buffers/query | k mean | overlap vs today (p3 only) | same order |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
for r in lab:
    b = [x for x in r["buf_mean_per_query"] if x]
    o = cmp(r, p3base.get((r["schema"], r["qkind"]))) if r["label"] == "p3" and r["cand"] != "base" else ("-", "-", "-")
    print(f"| {r['label']} | {r['corpus']} | {r['size']} | {r['qkind']} | {r['limit']} | {r['cand']} | {r['n_queries']}{'*' if r['cut_by_deadline'] else ''} | {spread(r,'p50')} | {spread(r,'p95')} | {statistics.median(b) if b else '-'} | {r.get('k_mean','-')} | {o[0]} ({o[1]}) | {o[2]} |")
