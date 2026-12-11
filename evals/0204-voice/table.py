#!/usr/bin/env python3
"""Prints the per-question table of results.json (written by the ignored voice_eval test)."""
import json, sys
d = json.load(open(sys.argv[1] if len(sys.argv) > 1 else "results.json"))
rows = {}
for r in d["results"]:
    rows.setdefault(r["id"], {})[r["variant"]] = r
def st(r):
    s = []
    if r["bullets"]: s.append(f'{r["bullets"]}b')
    if r["headings"]: s.append(f'{r["headings"]}h')
    if r["tables"]: s.append(f'{r["tables"]}t')
    return "+".join(s) or "none"
def cell(r):
    pre = "yes" if r["preamble"] else "no"
    nr = "n/a" if r["outcome"] != "answered" else ("yes" if r["numbers_right"] else "NO")
    ok = "" if r["well_formed"] else " MALFORMED"
    return f'{r["words"]} | {r["longest_paragraph"]} | {pre} | {st(r)}{ok} | {r["max_marks_per_sentence"]}/{r["max_marks_in_a_row"]} | {r["stray_bold"]} | {nr}'
print("| Q | Shape | Old: words | longest para | preamble | structure | marks/sentence / in a row | stray bold | numbers right | New: words | longest para | preamble | structure | marks | stray bold | numbers right |")
print("|" + "---|" * 16)
for i, v in rows.items():
    o, n = v["old"], v["new"]
    print(f'| {i} | {o["shape"]} | {cell(o)} | {cell(n)} |')
for name in ("old", "new"):
    rs = [r for r in d["results"] if r["variant"] == name]
    a = [r for r in rs if r["outcome"] == "answered"]
    print(f'\n{name}: answered {len(a)}/{len(rs)}, mean words {sum(r["words"] for r in a)/len(a):.0f}, '
          f'max words {max(r["words"] for r in a)}, longest paragraph max {max(r["longest_paragraph"] for r in a)}, '
          f'preambles {sum(1 for r in rs if r["preamble"])}, closings {sum(1 for r in rs if r["closing"])}, '
          f'with structure {sum(1 for r in a if r["bullets"]+r["headings"]+r["tables"])}, '
          f'numbers wrong {sum(1 for r in a if not r["numbers_right"])}, '
          f'malformed {sum(1 for r in rs if not r["well_formed"])}, stray bold {sum(r["stray_bold"] for r in rs)}, '
          f'marks/sentence max {max(r["max_marks_per_sentence"] for r in rs)}, in a row max {max(r["max_marks_in_a_row"] for r in rs)}, '
          f'over 120 words {sum(1 for r in a if r["words"]>120)}')
