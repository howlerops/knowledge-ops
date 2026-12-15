#!/usr/bin/env python3
"""Prints the per-question table and totals of results.json (written by the ignored blocks_eval test)."""
import json, sys
d = json.load(open(sys.argv[1]))
rs = d["results"]
print("| Q | Shape | Expected | Model wrote | Valid first try | Server returned | Numbers right | Words |")
print("|" + "---|" * 8)
for r in rs:
    w = r["written"]
    wrote = "+".join(x["type"] for x in w) or "none"
    first = "n/a" if not w else ("yes" if all(x["valid_as_written"] for x in w) else "NO")
    got = "+".join(r["returned_blocks"]) or ("none" if r["outcome"] == "answered" else r["outcome"])
    nr = "n/a" if r["outcome"] != "answered" else ("yes" if r["numbers_right"] else "NO " + ",".join(r["number_problems"]))
    print(f'| {r["id"]}.{r["rep"]} | {r["shape"]} | {r["expect_block"]} | {wrote} | {first} | {got} | {nr} | {r["words"]} |')
ans = [r for r in rs if r["outcome"] == "answered"]
exp = [r for r in ans if r["expect_block"] != "none"]
non = [r for r in ans if r["expect_block"] == "none"]
chose = [r for r in exp if r["written"] and r["written"][0]["type"] == r["expect_block"]]
wrongtype = [r for r in exp if r["written"] and r["written"][0]["type"] != r["expect_block"]]
missed = [r for r in exp if not r["written"]]
spurious = [r for r in non if r["written"]]
allw = [x for r in rs for x in r["written"]]
print()
print(f'calls: {d["calls"]}; answered {len(ans)}/{len(rs)}')
print(f'expected a block: {len(exp)}; right type written {len(chose)}, wrong type {len(wrongtype)}, none written {len(missed)}')
print(f'expected none: {len(non)}; block written {len(spurious)}')
print(f'blocks written {len(allw)}; valid first try {sum(1 for x in allw if x["valid_as_written"])}; kept as written {sum(1 for x in allw if x["outcome"]=="kept")}; '
      f'fallback {sum(1 for x in allw if x["outcome"].startswith("fallback"))}; removed {sum(1 for x in allw if x["outcome"].startswith("removed"))}')
print(f'blocks returned by the server {sum(len(r["returned_blocks"]) for r in rs)}; numbers right (answered) {sum(1 for r in ans if r["numbers_right"])}/{len(ans)}')
for r in rs:
    for x in r["written"]:
        if x["outcome"] != "kept":
            print(f'  {r["id"]}.{r["rep"]} {x["type"]}: {x["outcome"]}')
    if r["outcome"] == "answered" and not r["numbers_right"]:
        print(f'  {r["id"]}.{r["rep"]} numbers: {r["number_problems"]}')
    if r.get("repeats_block"):
        print(f'  {r["id"]}.{r["rep"]} a list or table repeats the block')
    if r["block_first"] or not r["well_formed"]:
        print(f'  {r["id"]}.{r["rep"]} block_first={r["block_first"]} malformed={r["malformed"]}')
