#!/usr/bin/env python3
"""Spec 0200: run_matrix.py with three additions, made by patching at run time (no existing file is changed).

  * workload `files_search`: GET /v1/files?q=WORD&in=content (the Files screen's content search), WORD one of the harness' item words.
  * `collect_ids` samples up to KO_COLLECT_N (3,000) Claim node ids spread over the whole tenant (TABLESAMPLE of node_versions) instead of the
    400 ids that 40 searches return, so `open` is not 400 hot nodes at any size.
  * with KO_LOAD_ASK_AS_READS=1 the "ask" clients of the `save_and_ask` workload do a read instead (search, open, list_files, files_search in turn),
    so the row measures reads beside paced saves, each kind recorded under its own name.

    python3 -I run_matrix200.py --plan plan.json --out out.jsonl     # as run_matrix.py (environment: /var/tmp/ko-load200/env.sh)
"""
import os
import random
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import loadgen  # noqa: E402
import run_matrix  # noqa: E402


async def files_search(self):
    q = self.w.rng.choice(loadgen.ITEMS)
    k, s, e, r = await loadgen.timed("files_search", self.p.req("GET", f"/v1/files?q={q}&in=content&limit=20"), lambda r: b'"items"' in r.body)
    self.rec(k, s, e)


_orig_ask = loadgen.Client.ask
_turn = {"n": 0}


async def mixed_read(self):
    if os.environ.get("KO_LOAD_ASK_AS_READS") != "1":
        return await _orig_ask(self)
    _turn["n"] += 1
    op = ("search", "open_record", "list_files", "files_search")[(_turn["n"] + self.idx) % 4]
    return await getattr(self, op)()


async def collect_ids(w, want=None):
    n = int(os.environ.get("KO_COLLECT_N", "3000"))
    url = f"postgres://ko@127.0.0.1:{run_matrix.PG_PORT}/{run_matrix.PG_DB}"
    out = subprocess.run(["psql", url, "-tAc",
                          f"select node_id from node_versions tablesample system (0.05) where ty = 'Claim' and not deleted limit {n}"],
                         capture_output=True, text=True, timeout=120).stdout.split()
    ids = list(dict.fromkeys(out))
    random.Random(7).shuffle(ids)
    if len(ids) < 50:  # a small tenant: fall back to the harness' own sample
        return await _orig_collect(w)
    w.node_ids = ids


_orig_collect = loadgen.collect_ids
loadgen.Client.files_search = files_search
loadgen.Client.ask = mixed_read
loadgen.WORKLOADS["files_search"] = [("files_search", 1)]
loadgen.collect_ids = collect_ids

if __name__ == "__main__":
    run_matrix.main()
