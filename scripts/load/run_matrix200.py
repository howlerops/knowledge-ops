#!/usr/bin/env python3
"""Spec 0200: run_matrix.py with three additions, made by patching at run time (no existing file is changed).

  * workload `files_search`: GET /v1/files?q=WORD&in=content (the Files screen's content search), WORD one of the harness' item words.
  * `collect_ids` samples up to KO_COLLECT_N (3,000) Claim node ids spread over the whole tenant (TABLESAMPLE of node_versions) instead of the
    400 ids that 40 searches return, so `open` is not 400 hot nodes at any size.
  * workload `files_search_few`: KO_FS_N content searches in sequence per client (latencies in KO_FS_LOG), because one takes seconds at size and the level's own window would hold none.
  * with KO_LOAD_ASK_AS_READS=1 the "ask" clients of the `save_and_ask` workload do a read instead (KO_READ_OPS, default search, open_record, list_files, in turn),
    so the row measures reads beside paced saves, each kind recorded under its own name.

    python3 -I run_matrix200.py --plan plan.json --out out.jsonl     # as run_matrix.py (environment: /var/tmp/ko-load200/env.sh)
"""
import asyncio
import os
import random
import time
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import loadgen  # noqa: E402
import run_matrix  # noqa: E402

# run_matrix waits for /healthz in `for _ in range(120)` (about 60 s). The server's start-up repair scan grows with the
# records (about 45 s at 30,000), so lengthen that one wait (the only range(120) in run_matrix) by KO_START_WAIT_MULT.
_builtin_range = range
_MULT = int(os.environ.get("KO_START_WAIT_MULT", "40"))
run_matrix.range = lambda *a: _builtin_range(a[0] * _MULT) if a == (120,) else _builtin_range(*a)


async def files_search(self):
    q = self.w.rng.choice(loadgen.ITEMS)
    k, s, e, r = await loadgen.timed("files_search", self.p.req("GET", f"/v1/files?q={q}&in=content&limit=20"), lambda r: b'"items"' in r.body)
    self.rec(k, s, e)


async def files_search_few(self):
    """KO_FS_N (5) content searches one after the other by this client, each latency written to KO_FS_LOG (seconds, status, bytes); then the client idles. The first one pays
    the catalog and content index of the files screen (built in the server's memory on first use); the rest are warm."""
    n = int(os.environ.get("KO_FS_N", "5"))
    done = getattr(self, "_fs_done", 0)
    if done >= n:
        await asyncio.sleep(0.5)
        return
    self._fs_done = done + 1
    q = self.w.rng.choice(loadgen.ITEMS)
    t0 = time.monotonic()
    r = await self.p.req("GET", f"/v1/files?q={q}&in=content&limit=20")
    dt = time.monotonic() - t0
    with open(os.environ.get("KO_FS_LOG", "/var/tmp/ko-load200/res/fs.log"), "a") as f:
        f.write(f"{done + 1} {dt:.3f} {r.status} {len(r.body)}\n")
    self.rec("files_search_few", dt, None if r.status == 200 else f"status:{r.status}")


_orig_ask = loadgen.Client.ask
_turn = {"n": 0}


async def mixed_read(self):
    if os.environ.get("KO_LOAD_ASK_AS_READS") != "1":
        return await _orig_ask(self)
    _turn["n"] += 1
    ops = os.environ.get("KO_READ_OPS", "search,open_record,list_files").split(",")
    op = ops[(_turn["n"] + self.idx) % len(ops)]
    return await getattr(self, op)()


async def collect_ids(w, want=None):
    n = int(os.environ.get("KO_COLLECT_N", "3000"))
    url = f"postgres://ko@127.0.0.1:{run_matrix.PG_PORT}/{run_matrix.PG_DB}"
    out = subprocess.run(["psql", url, "-tAc",
                          f"select node_id from node_versions tablesample system (0.3) where ty = 'Claim' and not deleted limit {n}"],
                         capture_output=True, text=True, timeout=120).stdout.split()
    ids = list(dict.fromkeys(out))
    random.Random(7).shuffle(ids)
    if len(ids) < 50:  # a small tenant: fall back to the harness' own sample
        return await _orig_collect(w)
    w.node_ids = ids


_orig_collect = loadgen.collect_ids

# every level record also carries the largest latency of each kind (`ops_max`) and, with KO_OPS_LOG, one line per request of the kinds in KO_OPS_LOG_KINDS (epoch end time, kind, seconds, error)
_last_stats = {}
_orig_init = loadgen.Stats.__init__
_orig_done = loadgen.Stats.done


def _init(self):
    _orig_init(self)
    self.max = {}
    _last_stats["s"] = self


def _done(self, kind, secs, err):
    if self.recording:
        if secs > self.max.get(kind, 0.0):
            self.max[kind] = secs
        path = os.environ.get("KO_OPS_LOG")
        if path and kind in os.environ.get("KO_OPS_LOG_KINDS", "search,open,thread_create,capture_save,list_files").split(","):
            with open(path, "a") as f:
                f.write(f"{time.time():.3f} {kind} {secs:.4f} {err or ''}\n")
    _orig_done(self, kind, secs, err)


loadgen.Stats.__init__ = _init
loadgen.Stats.done = _done
_orig_run_level = loadgen.run_level


async def run_level(*a, **kw):
    # a save_and_ask level of a multi-rate session carries its rate in `pre` (captures a writer = rate * (secs + 15) / 8 + 4)
    if len(a) >= 3 and a[1] == "save_and_ask" and kw.get("pre"):
        os.environ["KO_LOAD_SAVE_RATE"] = str(round((kw["pre"] - 4) * 8 / (a[3] + 15), 2))
        os.environ.setdefault("KO_LOAD_PACE_N", "8")
    scrub = len(a) >= 2 and a[1] == "scrub_probe"
    if scrub:  # the erase (loadgen.erase_driver) and the per-request log are on for this level only
        os.environ["KO_LOAD_ERASE_AT"] = os.environ.get("KO_SCRUB_ERASE_AT", "30")
        os.environ["KO_LOAD_ERASE_MODE"] = "person"
        os.environ.setdefault("KO_LOAD_ERASE_WHO", "3")
        if os.environ.get("KO_OPS_LOG_SCRUB"):
            os.environ["KO_OPS_LOG"] = os.environ["KO_OPS_LOG_SCRUB"]
        os.environ["KO_OPS_LOG_KINDS"] = "search,open,thread_create"
    rec = await _orig_run_level(*a, **kw)
    if scrub:
        for k in ("KO_LOAD_ERASE_AT", "KO_OPS_LOG"):
            os.environ.pop(k, None)
    if len(a) >= 3 and a[1] == "save_and_ask" and kw.get("pre"):
        rec["offered_rate"] = float(os.environ["KO_LOAD_SAVE_RATE"])
    st = _last_stats.get("s")
    if st is not None:
        rec["ops_max"] = {k: round(v, 4) for k, v in st.max.items()}
    return rec


loadgen.run_level = run_level


async def scrub_probe_op(self):
    """KO_SCRUB probe (the erase row): client 0 commits (creates a chat thread, a commit of its own) every 0.1 s; the others alternate search and open every 0.05 s."""
    if self.idx == 0:
        k, s, e, r = await loadgen.timed("thread_create", self.p.req("POST", "/v1/threads", {"title": "probe"}))
        self.rec(k, s, e)
        await asyncio.sleep(0.1)
    elif self.idx == 1:
        await self.open_record()
        await asyncio.sleep(0.05)
    else:
        await self.search()
        await asyncio.sleep(0.05)


loadgen.Client.scrub_probe_op = scrub_probe_op
loadgen.WORKLOADS["scrub_probe"] = [("scrub_probe_op", 1)]
loadgen.Client.files_search = files_search
loadgen.Client.files_search_few = files_search_few
loadgen.WORKLOADS["files_search_few"] = [("files_search_few", 1)]
loadgen.Client.ask = mixed_read
loadgen.WORKLOADS["files_search"] = [("files_search", 1)]
loadgen.collect_ids = collect_ids

if __name__ == "__main__":
    run_matrix.main()
