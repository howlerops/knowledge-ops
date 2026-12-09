#!/usr/bin/env python3
"""Closed-loop load generator for ko-server (spec 0091). Standard library only (asyncio).

N clients = N concurrent in-flight requests or open SSE streams in one event loop, each a
person (cookie session from the stub OIDC provider; see people.py) that sends its next
request when the previous one has finished.

Used by run_matrix.py. Run it by hand with --help.
"""

from __future__ import annotations

import argparse
import asyncio
import collections
import hashlib
import json
import os
import random
import re
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import aio  # noqa: E402
import people as ppl  # noqa: E402

ITEMS = ["widget", "gasket", "bearing", "pallet", "invoice", "contract", "firmware", "turbine", "sensor",
         "rebate", "tariff", "audit", "license", "forklift", "freezer", "router", "valve", "ledger",
         "harness", "coupling"] * 10
ITEMS = [f"{w}{i}" for i, w in enumerate(ITEMS)]  # 200 distinct item words
SITES = ["annex", "depot", "harbour", "plant", "campus", "yard"]

# ----------------------------------------------------------------------------- statistics


def pct(xs: list[float], p: float) -> float:
    if not xs:
        return float("nan")
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(p / 100.0 * len(xs)))]


class Stats:
    def __init__(self):
        self.lat: dict[str, list[float]] = collections.defaultdict(list)
        self.errs: collections.Counter = collections.Counter()
        self.work: collections.Counter = collections.Counter()  # the `work` field of save responses (spec 0106)
        self.recording = False

    def done(self, kind: str, secs: float, err: str | None):
        if not self.recording:
            return
        if err:
            self.errs[(kind, err)] += 1
        else:
            self.lat[kind].append(secs)


def classify(status: int | None, exc: Exception | None) -> str | None:
    if exc is not None:
        if isinstance(exc, (asyncio.TimeoutError, TimeoutError)):
            return "timeout"
        return "conn:" + type(exc).__name__
    if status is None or status < 300:
        return None
    if status == 429:
        return "429"
    if status >= 500:
        return f"5xx:{status}"
    return f"4xx:{status}"


# ----------------------------------------------------------------------------- the world


class World:
    def __init__(self, host: str, port: int, stub_port: int, clients: int, token: str, pg: str | None, pid: int | None):
        self.api = aio.Client(host, port, limit=max(clients, 64) + 256)
        self.api2 = None  # spec 0122: a second server process on the same database
        self.idp = aio.Client("127.0.0.1", stub_port, limit=64)
        self.stub = aio.Client("127.0.0.1", stub_port, limit=8)
        self.admin = ppl.Person("admin", self.api, bearer=token)
        self.people: list[ppl.Person] = []
        self.node_ids: list[str] = []
        self.pg = pg
        self.pid = pid
        self.run = hashlib.sha1(str(time.time()).encode()).hexdigest()[:6]
        self.acked: list[dict] = []  # every acknowledged write: kind, person index, token, confidential
        self.seq = 0
        self.rng = random.Random(91)
        self.probe = LagProbe(self)
        self.precap: dict = {}  # spec 0151: captures made ahead of a save-only row, by client index

    def token(self, who: int, kind: str) -> str:
        self.seq += 1
        return f"W{kind}{self.run}x{who}x{self.seq}z"

    async def sign_in_all(self, n: int, concurrency: int = 16) -> float:
        """Creates/signs in n people. Returns seconds taken."""
        started = time.monotonic()
        sem = asyncio.Semaphore(concurrency)
        base = len(self.people)
        made: list = [None] * n

        async def one(i):
            async with sem:
                p = ppl.Person(f"u{base + i:05d}@dev.example", self.api)
                n = base + i
                await p.sign_in(self.idp, source=f"127.7.{n // 250}.{n % 250 + 1}")
                made[i] = p

        if base == 0 and n > 1:
            # Concurrent first sign-ins race on the server's first JWKS fetch and are refused
            # (`token_unknown_key`); one sign-in first warms the key cache. Reported as a finding.
            await one(0)
            await asyncio.gather(*(one(i) for i in range(1, n)))
        else:
            await asyncio.gather(*(one(i) for i in range(n)))
        self.people.extend(made)
        return time.monotonic() - started


# ----------------------------------------------------------------------------- operations
# Each returns a list of (request kind, seconds, error|None); the first entry is the op itself.


BAD: dict = {}  # first body of each kind that failed its check, for the report


async def timed(kind: str, coro, ok=lambda r: True):
    t = time.monotonic()
    try:
        r = await coro
        err = classify(r.status, None)
        if err is None and not ok(r):
            err = "bad_body"
            BAD.setdefault(kind, r.text()[:300])
        elif err is not None:  # spec 0112: the first body of each failing kind and status (error text only)
            BAD.setdefault(f"{kind}:{r.status}", r.text()[:300])
        return kind, time.monotonic() - t, err, r
    except Exception as e:  # noqa: BLE001
        return kind, time.monotonic() - t, classify(None, e), None


def sse_events(text: str) -> list[tuple[str, dict]]:
    out = []
    for block in text.split("\n\n"):
        name, data = None, None
        for line in block.split("\n"):
            if line.startswith("event:"):
                name = line[6:].strip()
            elif line.startswith("data:"):
                data = line[5:].strip()
        if name:
            try:
                out.append((name, json.loads(data) if data else None))
            except ValueError:
                out.append((name, None))
    return out


class Client:
    """One simulated person at a desk."""

    def __init__(self, w: World, idx: int, stats: Stats):
        self.w, self.idx, self.stats = w, idx, stats
        self.p = w.people[idx % len(w.people)]
        self.thread: str | None = None
        self.thread_uses = 0
        self.turn: str | None = None
        self.interview_count = 0
        self.rating_n = 0

    def rec(self, kind, secs, err):
        self.stats.done(kind, secs, err)

    async def ensure_thread(self):
        if self.thread and self.thread_uses < 20:
            self.thread_uses += 1
            return
        k, s, e, r = await timed("thread_create", self.p.req("POST", "/v1/threads", {"title": "load"}))
        self.rec(k, s, e)
        if e:
            raise RuntimeError("thread")
        self.thread, self.thread_uses, self.turn = r.json()["id"], 1, None

    # -- reads
    async def search(self):
        q = self.w.rng.choice(ITEMS)
        k, s, e, r = await timed("search", self.p.req("GET", f"/v1/search?q={q}&limit=20"),
                                 lambda r: b'"nodes"' in r.body)
        self.rec(k, s, e)

    async def open_record(self):
        if not self.w.node_ids:
            return await self.search()
        nid = self.w.rng.choice(self.w.node_ids)
        k, s, e, r = await timed("open", self.p.req("GET", f"/v1/nodes/{nid}"), lambda r: b'"node"' in r.body)
        self.rec(k, s, e)

    async def list_files(self):
        k, s, e, r = await timed("list_files", self.p.req("GET", "/v1/files"), lambda r: b'"items"' in r.body)
        self.rec(k, s, e)

    async def ask(self):
        q = f"Where is {self.w.rng.choice(ITEMS)} stored?"
        k, s, e, r = await timed("ask", self.p.req("POST", "/v1/ask", {"question": q}),
                                 lambda r: b"event: answer" in r.body or b"event: unanswered" in r.body)
        self.rec(k, s, e)

    # -- writes
    async def write_chat(self, confidential: bool = False):
        await self.ensure_thread()
        tok = self.w.token(self.idx, "c")
        msg = f"FACT Marker {tok} was recorded by the {self.w.rng.choice(ITEMS)} team at the {self.w.rng.choice(SITES)}."
        t0 = time.monotonic()
        k, s, e, r = await timed("chat_ask", self.p.req("POST", f"/v1/threads/{self.thread}/ask", {"message": msg}),
                                 lambda r: b"event: capture" in r.body)
        if e == "bad_body" and r is not None:
            # a 200 whose SSE stream carries `event: error {"code": ...}` (spec 0112 counts these by code)
            for n_, d_ in sse_events(r.text()):
                if n_ == "error":
                    e = "sse_error:" + str((d_ or {}).get("code", "unknown"))
                    break
        self.rec(k, s, e)
        if e:
            self.rec("write_chat", time.monotonic() - t0, e)
            return
        events = sse_events(r.text())
        cap = next(d for n, d in events if n == "capture")
        k, s, e2, r2 = await timed("capture_save", self.p.req("POST", f"/v1/captures/{cap['id']}/save",
                                                              {"confidential": confidential}),
                                   lambda r: b'"saved"' in r.body)
        self.rec(k, s, e2)
        self.rec("write_chat", time.monotonic() - t0, e2)
        if not e2:
            try:
                wk = r2.json().get("work")
            except Exception:  # noqa: BLE001
                wk = None
            if self.stats.recording:
                self.stats.work[f"chat:{wk}"] += 1
            self.w.acked.append({"kind": "chat", "who": self.idx % len(self.w.people), "tok": tok, "cid": cap["id"],
                                 "conf": confidential, "t": time.time()})
            if not confidential:
                self.w.probe.offer(tok, self.idx % len(self.w.people))
        await self.pace("KO_LOAD_CHAT_RATE", "KO_LOAD_CHAT_N")  # spec 0169: the mixed row's chat writers

    # -- spec 0151: save only. The captures were made before the timed window (`precreate`), so the row times the save request alone.
    async def precreate_one(self, confidential: bool = False):
        await self.ensure_thread()
        tok = self.w.token(self.idx, "c")
        msg = f"FACT Marker {tok} was recorded by the {self.w.rng.choice(ITEMS)} team at the {self.w.rng.choice(SITES)}."
        k, s, e, r = await timed("chat_ask", self.p.req("POST", f"/v1/threads/{self.thread}/ask", {"message": msg}),
                                 lambda r: b"event: capture" in r.body)
        if e:
            return False
        cap = next((d for n, d in sse_events(r.text()) if n == "capture"), None)
        if cap:
            self.w.precap.setdefault(self.idx, []).append((tok, cap["id"], confidential))
            return True
        return False

    async def pace(self, env_name: str, n_name: str = "KO_LOAD_PACE_N"):
        """Spec 0169: open-loop pacing. env_name = saves a second over all `n` writers (n = $KO_LOAD_PACE_N, default 8); each writer keeps its own schedule (interval n/rate) so that the achieved
        rate does not drift with the server's latency. Returns after sleeping to this writer's next slot; a writer more than 1 s behind its schedule restarts it."""
        rate = float(os.environ.get(env_name, "0") or 0)
        if rate <= 0:
            return
        n = int(os.environ.get(n_name, "8"))
        iv = n / rate
        now = time.monotonic()
        nxt = getattr(self, "_next", None)
        if nxt is None:
            nxt = now + iv * (self.idx % n) / n
        nxt += iv
        if nxt < now - 1.0:
            nxt = now
        self._next = nxt
        if nxt > now:
            await asyncio.sleep(nxt - now)

    async def write_save(self):
        q = self.w.precap.get(self.idx)
        if not q:  # out of captures: counted, the client idles
            if self.stats.recording:
                self.stats.work["save_only:exhausted"] += 1
            await asyncio.sleep(0.05)
            return
        tok, cid, conf = q.pop()
        k, s, e2, r2 = await timed("capture_save", self.p.req("POST", f"/v1/captures/{cid}/save", {"confidential": conf}),
                                   lambda r: b'"saved"' in r.body)
        self.rec(k, s, e2)
        if not e2:
            try:
                wk = r2.json().get("work")
            except Exception:  # noqa: BLE001
                wk = None
            if self.stats.recording:
                self.stats.work[f"chat:{wk}"] += 1
            self.w.acked.append({"kind": "chat", "who": self.idx % len(self.w.people), "tok": tok, "cid": cid,
                                 "conf": conf, "t": time.time()})
            if not conf:
                self.w.probe.offer(tok, self.idx % len(self.w.people))
        await self.pace("KO_LOAD_SAVE_RATE")  # spec 0169
        gap = float(os.environ.get("KO_LOAD_SAVE_GAP", "0") or 0)  # spec 0166: seconds a writer waits after each save (a throttled save-only row); 0 = as fast as the server accepts
        if gap > 0:
            await asyncio.sleep(gap)

    # -- spec 0153: one half of a pair of statements that contradict each other (payment terms net 30 against net 45 for one made-up company).
    # The harness' stub model (`stub.py`, conflict check) answers "contradicts" for exactly these pairs and "unrelated" for everything else.
    async def write_pair_half(self, pid: str, net: int):
        await self.ensure_thread()
        tok = f"{pid}n{net}"
        msg = f"FACT Record {tok} states payment terms are net {net}, according to the {pid} team."
        k, s, e, r = await timed("pair_ask", self.p.req("POST", f"/v1/threads/{self.thread}/ask", {"message": msg}),
                                 lambda r: b"event: capture" in r.body)
        self.rec(k, s, e)
        if e:
            return False
        cap = next((d for n, d in sse_events(r.text()) if n == "capture"), None)
        if not cap:
            return False
        k, s, e2, r2 = await timed("pair_save", self.p.req("POST", f"/v1/captures/{cap['id']}/save", {"confidential": False}),
                                   lambda r: b'"saved"' in r.body)
        self.rec(k, s, e2)
        if e2:
            return False
        self.w.acked.append({"kind": "chat", "who": self.idx % len(self.w.people), "tok": tok, "conf": False, "t": time.time()})
        return True

    async def write_file(self):
        tok = self.w.token(self.idx, "f")
        boundary = "----load" + tok
        content = (f"Notes {tok}\n" + "The depot keeps spare gaskets on shelf nine.\n" * 40).encode()
        body = (f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{tok}.txt\"\r\n"
                f"Content-Type: text/plain\r\n\r\n").encode() + content + f"\r\n--{boundary}--\r\n".encode()
        t = time.monotonic()
        try:
            r = await self.p.req("POST", "/v1/files", body, extra={"content-type": f"multipart/form-data; boundary={boundary}"})
            err = classify(r.status, None)
        except Exception as ex:  # noqa: BLE001
            r, err = None, classify(None, ex)
        self.rec("write_file", time.monotonic() - t, err)
        if err and r is not None:
            BAD.setdefault(f"write_file:{r.status}", r.text()[:300])
        if not err:
            if self.stats.recording:
                self.stats.work[f"file:{r.json().get('work')}"] += 1
            fid = r.json()["item"]["id"] if "item" in r.json() else r.json().get("id")
            self.w.acked.append({"kind": "file", "who": self.idx % len(self.w.people), "tok": tok, "id": fid,
                                 "conf": False, "t": time.time()})

    async def write_bulk(self, lines: int = 50):
        """Seed path 2 (spec 0095): one upload of a document with `lines` statements, one per
        line (the stub model's extraction returns a claim per line of a document that starts
        with BULK). Same public route as any upload, same ingest job, `lines` claims per job."""
        toks = [self.w.token(self.idx, "b") for _ in range(lines)]
        body_text = "BULK\n" + "\n".join(
            f"FACT Marker {t} was recorded by the {self.w.rng.choice(ITEMS)} team at the {self.w.rng.choice(SITES)}." for t in toks)
        boundary = "----bulk" + toks[0]
        body = (f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{toks[0]}.txt\"\r\n"
                f"Content-Type: text/plain\r\n\r\n").encode() + body_text.encode() + f"\r\n--{boundary}--\r\n".encode()
        t = time.monotonic()
        try:
            r = await self.p.req("POST", "/v1/files", body, extra={"content-type": f"multipart/form-data; boundary={boundary}"})
            err = classify(r.status, None)
        except Exception as ex:  # noqa: BLE001
            r, err = None, classify(None, ex)
        self.rec("write_bulk", time.monotonic() - t, err)
        if err and r is not None:
            BAD.setdefault(f"write_bulk:{r.status}", r.text()[:300])
        if not err:
            if self.stats.recording:
                self.stats.work[f"bulk:{r.json().get('work')}"] += 1
            who = self.idx % len(self.w.people)
            for tk in toks:
                self.w.acked.append({"kind": "bulk", "who": who, "tok": tk, "conf": False, "t": time.time()})

    async def write_interview_long(self, replies: int = 30):
        """Seed path 2 (spec 0095): one interview with many replies, one `complete`: the worker
        ingests all the replies as sources in ONE ingest job (the chat path makes one job per
        saved fact). Everything goes through the public interview routes."""
        t0 = time.monotonic()
        k, s, e, r = await timed("iv_create", self.p.req("POST", "/v1/interviews", {"topic": f"Long {self.w.token(self.idx, 'l')}", "language": "en"}))
        self.rec(k, s, e)
        if e:
            return self.rec("write_interview_long", time.monotonic() - t0, e)
        iid = r.json()["id"]
        k, s, e, r = await timed("iv_start", self.p.req("POST", f"/v1/interviews/{iid}/start", {"consent": True}))
        self.rec(k, s, e)
        if e:
            return self.rec("write_interview_long", time.monotonic() - t0, e)
        toks = []
        for _ in range(replies):
            tok = self.w.token(self.idx, "l")
            text = f"Marker {tok} is how the {self.w.rng.choice(ITEMS)} team labels the {self.w.rng.choice(SITES)} stock."
            k, s, e, r = await timed("iv_reply", self.p.req("POST", f"/v1/interviews/{iid}/reply?wait=25",
                                                            {"text": text, "language": "en", "confidential": False}, timeout=90))
            self.rec(k, s, e)
            if e:
                break
            toks.append(tok)
        k, s, e, r = await timed("iv_complete", self.p.req("POST", f"/v1/interviews/{iid}/complete?wait=25", {}, timeout=90))
        self.rec(k, s, e)
        if not e and r.status == 202:
            for _ in range(20):
                k2, s2, e2, r2 = await timed("iv_poll", self.p.req("GET", f"/v1/interviews/{iid}?wait=25", timeout=90))
                self.rec(k2, s2, e2)
                if e2 or r2.status == 200:
                    break
        self.rec("write_interview_long", time.monotonic() - t0, e)
        if not e:
            who = self.idx % len(self.w.people)
            for tk in toks:
                self.w.acked.append({"kind": "interview", "who": who, "tok": tk, "id": iid, "conf": False, "t": time.time()})

    async def write_feedback(self):
        await self.ensure_thread()
        if not self.turn:
            k, s, e, r = await timed("feedback_turn", self.p.req("POST", "/v1/ask" if False else f"/v1/threads/{self.thread}/ask",
                                                                 {"message": "Where is bearing3 stored?"}),
                                     lambda r: b"event: turn" in r.body)
            self.rec(k, s, e)
            if e:
                return
            self.turn = next(d for n, d in sse_events(r.text()) if n == "turn")["id"]
        self.rating_n += 1
        rating = "helpful" if self.rating_n % 2 else "not_helpful"
        t = time.monotonic()
        k, s, e, r = await timed("write_feedback", self.p.req("PUT", f"/v1/turns/{self.turn}/rating",
                                                              {"rating": rating, "comment": f"c{self.rating_n}"}))
        self.rec(k, s, e)
        if not e:
            self.w.acked.append({"kind": "feedback", "who": self.idx % len(self.w.people), "turn": self.turn,
                                 "thread": self.thread, "rating": rating, "n": self.rating_n, "t": time.time(),
                                 "conf": False, "tok": f"{self.turn}:{self.rating_n}"})

    async def write_interview(self):
        tok = self.w.token(self.idx, "i")
        t0 = time.monotonic()
        steps = []
        k, s, e, r = await timed("iv_create", self.p.req("POST", "/v1/interviews", {"topic": f"Topic {tok}", "language": "en"}))
        self.rec(k, s, e)
        if e:
            return self.rec("write_interview", time.monotonic() - t0, e)
        iid = r.json()["id"]
        k, s, e, r = await timed("iv_start", self.p.req("POST", f"/v1/interviews/{iid}/start", {"consent": True}))
        self.rec(k, s, e)
        if e:
            return self.rec("write_interview", time.monotonic() - t0, e)
        text = f"Marker {tok} is how the {self.w.rng.choice(ITEMS)} team labels the {self.w.rng.choice(SITES)} stock."
        k, s, e, r = await timed("iv_reply", self.p.req("POST", f"/v1/interviews/{iid}/reply?wait=25",
                                                        {"text": text, "language": "en", "confidential": False}, timeout=90))
        self.rec(k, s, e)
        if e:
            return self.rec("write_interview", time.monotonic() - t0, e)
        k, s, e, r = await timed("iv_complete", self.p.req("POST", f"/v1/interviews/{iid}/complete?wait=25", {}, timeout=90))
        self.rec(k, s, e)
        if not e and self.stats.recording:
            try:
                self.stats.work[f"interview_complete:{r.status}:{(r.json().get('work') or {}).get('state')}"] += 1
            except Exception:  # noqa: BLE001
                pass
        if not e and r.status == 202:
            # still working: poll like the UI does
            for _ in range(10):
                k2, s2, e2, r2 = await timed("iv_poll", self.p.req("GET", f"/v1/interviews/{iid}?wait=25", timeout=90))
                self.rec(k2, s2, e2)
                if e2 or r2.status == 200:
                    break
        self.rec("write_interview", time.monotonic() - t0, e)
        if not e:
            self.w.acked.append({"kind": "interview", "who": self.idx % len(self.w.people), "tok": tok, "id": iid,
                                 "conf": False, "t": time.time()})


WORKLOADS = {
    "search": [("search", 1)],
    "open": [("open_record", 1)],
    "list_files": [("list_files", 1)],
    "ask": [("ask", 1)],
    "write_chat": [("write_chat", 1)],
    "write_save": [("write_save", 1)],
    "save_and_ask": [("write_save", 1)],  # spec 0177: clients below KO_LOAD_MIX_WRITERS save (paced by KO_LOAD_SAVE_RATE), the others (a light ask client) ask
    "chat_and_ask": [("write_chat", 1)],  # spec 0169: client index < KO_LOAD_MIX_WRITERS (8) writes through chat (paced by KO_LOAD_CHAT_RATE), the others ask
    "write_file": [("write_file", 1)],
    "write_bulk": [("write_bulk", 1)],
    "write_interview_long": [("write_interview_long", 1)],
    "write_feedback": [("write_feedback", 1)],
    "write_interview": [("write_interview", 1)],
    # 90 percent reads, 10 percent writes
    "mix": [("search", 40), ("open_record", 20), ("list_files", 10), ("ask", 20),
            ("write_chat", 6), ("write_feedback", 2), ("write_file", 1), ("write_interview", 1)],
}


async def client_loop(c: Client, workload: str, until: float, rng: random.Random):
    ops, weights = zip(*WORKLOADS[workload])
    while time.monotonic() < until:
        name = rng.choices(ops, weights)[0]
        if workload == "chat_and_ask":
            name = "write_chat" if c.idx < int(os.environ.get("KO_LOAD_MIX_WRITERS", "8")) else "ask"
        if workload == "save_and_ask":
            name = "write_save" if c.idx < int(os.environ.get("KO_LOAD_MIX_WRITERS", "8")) else "ask"
        try:
            fn = getattr(c, name)
            if name == "write_chat":
                await fn(confidential=(rng.random() < 0.05))
            else:
                await fn()
        except Exception as ex:  # noqa: BLE001
            c.stats.errs[("client", "exception:" + type(ex).__name__)] += 1
            await asyncio.sleep(0.05)


# ----------------------------------------------------------------------------- sampling


def proc_cpu_ticks(pid: int) -> int:
    try:
        f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
        return int(f[11]) + int(f[12])
    except OSError:
        return 0


def thread_ticks(pid: int) -> dict:
    """CPU ticks (user+system) per thread of the process, by thread id."""
    out = {}
    try:
        for tid in os.listdir(f"/proc/{pid}/task"):
            try:
                f = open(f"/proc/{pid}/task/{tid}/stat").read().rsplit(")", 1)[1].split()
                out[tid] = int(f[11]) + int(f[12])
            except OSError:
                pass
    except OSError:
        pass
    return out


def proc_rss_mb(pid: int) -> float:
    try:
        for line in open(f"/proc/{pid}/status"):
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) / 1024
    except OSError:
        pass
    return 0.0


def sched_ns(pid: int) -> tuple:
    """(on-CPU ns, waiting-for-a-CPU ns) summed over the threads of the process (/proc/<pid>/task/*/schedstat).
    The second is how long runnable threads waited for a core: the other agents' load on this machine (spec 0122)."""
    run = wait = 0
    try:
        for tid in os.listdir(f"/proc/{pid}/task"):
            try:
                a = open(f"/proc/{pid}/task/{tid}/schedstat").read().split()
                run += int(a[0])
                wait += int(a[1])
            except (OSError, ValueError, IndexError):
                pass
    except OSError:
        pass
    return run, wait


def pg_cpu_ticks(db: str) -> int:
    """CPU ticks (user+system) of the Postgres processes that work for the harness' database (spec 0122):
    its backends (process title `postgres: <role> <db> ...`) and the writer processes of the cluster
    (WAL writer, checkpointer, background writer), which serve every database of the instance."""
    total = 0
    try:
        pids = [x for x in os.listdir("/proc") if x.isdigit()]
    except OSError:
        return 0
    for pid in pids:
        try:
            cmd = open(f"/proc/{pid}/cmdline", "rb").read()
            if not cmd.startswith(b"postgres:"):
                continue
            if db.encode() in cmd or b"walwriter" in cmd or b"checkpointer" in cmd or b"background writer" in cmd:
                f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
                total += int(f[11]) + int(f[12])
        except OSError:
            pass
    return total


def psql_scalar(url: str, sql: str) -> str | None:
    try:
        out = subprocess.run(["psql", url, "-tAc", sql], capture_output=True, text=True, timeout=10)
        return out.stdout.strip() or None
    except Exception:  # noqa: BLE001
        return None


async def sampler(w: World, out: dict, stop: asyncio.Event):
    tick = os.sysconf("SC_CLK_TCK")
    cpu0 = proc_cpu_ticks(w.pid) if w.pid else 0
    t_prev = time.monotonic()
    gen0 = time.process_time()
    rss_max, qmax, lagmax, lags, cpu_samples = 0.0, 0, 0.0, [], []
    act: dict = {}  # spec 0122: pg_stat_activity of the harness' database, sampled once a second (state|wait|event: backend-samples)
    xact0 = psql_scalar(w.pg, "select xact_commit + xact_rollback from pg_stat_database where datname = current_database()") if w.pg else None
    nsamp = 0
    sched0 = sched_ns(w.pid) if w.pid else (0, 0)
    pgdb = w.pg.rsplit("/", 1)[-1] if w.pg else ""
    pgcpu0 = pg_cpu_ticks(pgdb) if w.pg else 0
    last_cpu = cpu0
    th0 = thread_ticks(w.pid) if w.pid else {}
    t_start = time.monotonic()
    sub = 0
    while not stop.is_set():
        t = time.monotonic()
        await asyncio.sleep(1.0)
        lag = time.monotonic() - t - 1.0
        lags.append(lag)
        now = time.monotonic()
        if w.pid:
            c = proc_cpu_ticks(w.pid)
            cpu_samples.append((c - last_cpu) / tick / (now - t_prev) * 100.0)
            last_cpu = c
            rss_max = max(rss_max, proc_rss_mb(w.pid))
        t_prev = now
        sub += 1
        if w.pg:
            try:
                o = subprocess.run(["psql", w.pg, "-tAc", "select st || '|' || wt || '|' || we || '|' || n from (select coalesce(state,'-') st, "
                                    "coalesce(wait_event_type,'-') wt, coalesce(wait_event,'-') we, count(*) n from pg_stat_activity "
                                    "where datname = current_database() and pid <> pg_backend_pid() and backend_type = 'client backend' group by 1, 2, 3) t"],
                                   capture_output=True, text=True, timeout=10).stdout.splitlines()
                nsamp += 1
                for line in o:
                    st, wt, we, n = line.rsplit("|", 3)
                    if st != "idle":
                        act[f"{st}|{wt}|{we}"] = act.get(f"{st}|{wt}|{we}", 0) + int(n)
            except Exception:  # noqa: BLE001
                pass
        if w.pg and sub % 2 == 0:
            q = psql_scalar(w.pg, "select count(*) from jobs where state in ('queued','leased') and coalesce(kind,'') not like 'pack_refresh%'")
            if q and q.isdigit():
                qmax = max(qmax, int(q))
    elapsed = time.monotonic() - t_prev
    if w.pid:
        # CPU per thread over the level: how many threads did real work (more than one core?)
        th1 = thread_ticks(w.pid)
        span = time.monotonic() - t_start
        per = sorted(((th1[t] - th0.get(t, 0)) / tick / span * 100.0 for t in th1), reverse=True)
        out["threads_total"] = len(th1)
        out["threads_over_10pct"] = sum(1 for x in per if x > 10)
        out["threads_over_50pct"] = sum(1 for x in per if x > 50)
        out["top_threads_pct"] = [round(x) for x in per[:8]]
    if w.pid:
        s1 = sched_ns(w.pid)
        out["server_sched"] = {"on_cpu_s": round((s1[0] - sched0[0]) / 1e9, 1), "runnable_waiting_s": round((s1[1] - sched0[1]) / 1e9, 1),
                               "threads_cpus_equiv": round((s1[0] - sched0[0]) / 1e9 / max(1e-9, time.monotonic() - t_start), 2)}
    if w.pg:
        out["pg_activity_samples"] = nsamp
        out["pg_cpu_pct"] = round((pg_cpu_ticks(pgdb) - pgcpu0) / tick / max(1e-9, time.monotonic() - t_start) * 100.0, 1)
        out["pg_activity"] = dict(sorted(act.items(), key=lambda kv: -kv[1])[:8])
        x1 = psql_scalar(w.pg, "select xact_commit + xact_rollback from pg_stat_database where datname = current_database()")
        if xact0 and x1 and xact0.isdigit() and x1.isdigit():
            out["pg_xacts"] = int(x1) - int(xact0)
    out["server_cpu_avg_pct"] = round(sum(cpu_samples) / len(cpu_samples), 1) if cpu_samples else None
    out["server_cpu_max_pct"] = round(max(cpu_samples), 1) if cpu_samples else None
    out["server_rss_max_mb"] = round(rss_max, 1)
    out["queue_depth_max"] = qmax if w.pg else None
    out["gen_cpu_s"] = round(time.process_time() - gen0, 1)
    out["loop_lag_p99_ms"] = round(pct(lags, 99) * 1000, 1) if lags else None
    out["loop_lag_max_ms"] = round(max(lags) * 1000, 1) if lags else None


class LagProbe:
    """Acknowledged to readable (spec 0112; the owner's target is 60 s). Takes every 4th
    acknowledged non-confidential chat save (at most 60 waiting at once) and polls a search for its
    token as its author once a second, from the moment of the acknowledgement. Runs during the load
    and, through `finish`, while the queue drains."""

    def __init__(self, w):
        self.w = w
        self.every, self.cap = 4, 60
        self.reset()

    def reset(self):
        self.pending: list = []
        self.lags: list = []
        self.n = 0
        self.offered = 0
        self.open = False
        self.task = None

    def offer(self, tok: str, who: int):
        if not self.open or os.environ.get("KO_LOAD_NO_PROBE"):  # spec 0159: KO_LOAD_NO_PROBE=1 takes no samples (the searches of the probe run in the server during a drain)
            return
        self.offered += 1
        if self.offered % self.every == 0 and len(self.pending) < self.cap:
            self.pending.append((tok, who, time.monotonic()))
            self.n += 1

    async def _poll_once(self):
        keep = []
        for tok, who, t in self.pending:
            try:
                r = await self.w.people[who].req("GET", f"/v1/search?q={tok}&limit=3", timeout=30)
                found = r.status == 200 and tok in r.text()
            except Exception:  # noqa: BLE001
                found = False
            if found:
                self.lags.append(time.monotonic() - t)
            else:
                keep.append((tok, who, t))
        self.pending = keep

    async def _loop(self):
        while self.open or self.pending:
            await asyncio.sleep(1.0)
            await self._poll_once()
            if not self.open and not self.keep_going:
                break

    def start(self):
        self.reset()
        self.open = True
        self.keep_going = True
        self.task = asyncio.create_task(self._loop())

    def stop_offering(self):
        self.open = False

    async def finish(self, timeout: float = 600.0) -> dict:
        """Waits for the sampled acknowledgements to become readable; reports lags in seconds."""
        self.open = False
        t = time.monotonic()
        while self.pending and time.monotonic() - t < timeout:
            await asyncio.sleep(1.0)
        self.keep_going = False
        if self.task:
            await asyncio.gather(self.task, return_exceptions=True)
        ls = sorted(self.lags)
        now = time.monotonic()
        waited = [now - t0 for _, _, t0 in self.pending]
        return {"sampled": self.n, "readable": len(ls), "never_readable": len(self.pending),
                "p50_s": round(pct(ls, 50), 1) if ls else None, "p95_s": round(pct(ls, 95), 1) if ls else None,
                "max_s": round(max(ls + waited), 1) if (ls or waited) else None,
                "over_60s": sum(1 for x in ls if x > 60) + sum(1 for x in waited if x > 60)}


# ----------------------------------------------------------------------------- level


async def pair_driver(w: World, stats: Stats, count: int, span: float, gap_max: float, seed: int) -> dict:
    """Spec 0153: `count` pairs of contradicting statements during `span` seconds. Half `a` of a pair is saved at its start time, half `b`
    `gap` seconds later (0.2 to `gap_max`, seeded), each by its own client (a person each), so that the two halves are two queued jobs
    that run apart (and, with more than one lane, at the same time). Returns the pairs and how many halves were acknowledged."""
    rng = random.Random(seed)
    pairs, tasks = [], []
    base = getattr(w, "pair_seq", 0)  # pair ids stay unique across the levels of one session
    w.pair_seq = base + count

    async def run_pair(i: int, t_a: float, gap: float):
        pid = f"cp{w.run}x{base + i}"
        a, b = Client(w, 700 + 2 * i, stats), Client(w, 701 + 2 * i, stats)
        await asyncio.sleep(t_a)
        ok_a = await a.write_pair_half(pid, 30)
        await asyncio.sleep(gap)
        ok_b = await b.write_pair_half(pid, 45)
        pairs.append({"pid": pid, "ok": bool(ok_a and ok_b), "gap": round(gap, 2)})

    for i in range(count):
        tasks.append(asyncio.create_task(run_pair(i, i * span / max(count, 1), rng.uniform(0.2, gap_max))))
    await asyncio.gather(*tasks, return_exceptions=True)
    return {"asked": count, "complete": sum(1 for p in pairs if p["ok"]), "pairs": sorted(p["pid"] for p in pairs if p["ok"])}


async def precreate(w: World, clients: int, per_client: int) -> dict:
    """Spec 0151: makes `per_client` captures (a chat ask each, 5 percent confidential) for each of clients 0..clients-1, outside the timed window."""
    t0 = time.monotonic()
    w.precap = {}
    st = Stats()
    cs = [Client(w, i, st) for i in range(clients)]
    rng = random.Random(4242)

    async def one(c):
        for _ in range(per_client):
            try:
                await c.precreate_one(confidential=(rng.random() < 0.05))
            except Exception:  # noqa: BLE001
                await asyncio.sleep(0.05)

    await asyncio.gather(*(one(c) for c in cs))
    return {"captures": sum(len(v) for v in w.precap.values()), "secs": round(time.monotonic() - t0, 1)}


async def erase_driver(w: World, after_s: float, who: int, clients: int) -> dict:
    """Spec 0181 step 4: an erasure `after_s` seconds into the level, by the admin token, while saves and a pack refresh run. KO_LOAD_ERASE_MODE:
    `source` (default): `DELETE /v1/sources/{id}` for two sources of writer `who`'s person: the oldest (a seeded source whose claims are cited by packs) and the newest (a save still waiting in the queue);
    `person`: `POST /v1/people/{id}/erase` (every source the person wrote). A 409 `head_moved` is asked again (the API does not retry a commit that lost the head), up to KO_LOAD_ERASE_TRIES
    times 0.25 s apart; the statuses are kept. Records the call times, statuses and the response's counts and purge object (ids and times, no text)."""
    await asyncio.sleep(after_s)
    idx = who % len(w.people)
    p = w.people[idx]
    mode = os.environ.get("KO_LOAD_ERASE_MODE", "source")
    toks = [a["tok"] for a in w.acked if a.get("who") == idx and not a.get("conf")]
    tries = int(os.environ.get("KO_LOAD_ERASE_TRIES", "40"))

    async def call(method: str, path: str) -> dict:
        t0 = time.time()
        m0 = time.monotonic()
        statuses = []
        r = None
        for _ in range(tries):
            r = await w.admin.req(method, path, {} if method == "POST" else None)
            statuses.append(r.status)
            if r.status != 409:
                break
            await asyncio.sleep(0.25)
        out = {"t_epoch": t0, "secs": round(time.monotonic() - m0, 3), "status": r.status, "attempts": len(statuses), "statuses": statuses}
        try:
            j = r.json()
            out["resp"] = {k: (len(v) if isinstance(v, list) else v) for k, v in j.items() if k not in ("person", "source")}
        except Exception:  # noqa: BLE001
            out["resp"] = None
        return out

    out = {"mode": mode, "person_idx": idx, "tokens_before": toks[:400], "n_tokens_before": len(toks)}
    if mode == "person":
        out.update(await call("POST", f"/v1/people/{p.id}/erase"))
        return out
    url = f"postgres://ko@127.0.0.1:{os.environ.get('KO_LOAD_PG_PORT', '55432')}/{os.environ['KO_LOAD_PG_DB']}"
    q = "select node_id from (select distinct on (node_id) node_id, seq from node_text where ty='Source' and props->>'author'='%s' order by node_id, seq desc) s order by seq %s limit 1"
    out["sources"] = []
    for label, order in (("oldest", "asc"), ("newest", "desc")):
        sid = psql_scalar(url, q % (p.id, order))
        if not sid:
            out["sources"].append({"which": label, "error": "no source found"})
            continue
        res = await call("DELETE", f"/v1/sources/{sid}")
        res.update({"which": label, "id": sid})
        out["sources"].append(res)
    out["t_epoch"] = out["sources"][0].get("t_epoch")
    out["status"] = [x.get("status") for x in out["sources"]]
    return out


async def run_level(w: World, workload: str, clients: int, secs: float, warm: float, pre: int = 0, pairs: int = 0, pair_gap: float = 6.0) -> dict:
    stats = Stats()
    BAD.clear()
    pre_info = None
    if workload in ("write_save", "save_and_ask"):
        pre_info = await precreate(w, clients if workload == "write_save" else int(os.environ.get("KO_LOAD_MIX_WRITERS", "8")), pre)
        _ps = float(os.environ.get("KO_LOAD_PRE_SETTLE", "0") or 0)  # spec 0169: wait after the captures are made, so the refreshes the captures' commits made due have run before the window
        if _ps > 0:
            await asyncio.sleep(_ps)
        _lat = float(os.environ.get("KO_LOAD_LATENCY_LIVE", "0") or 0)
        if _lat > 0:  # spec 0174: the captures were made with the stub at 0 s; wait for the queue to empty, then the stub answers in _lat s for the window
            _url = f"postgres://ko@127.0.0.1:{os.environ.get('KO_LOAD_PG_PORT', '55432')}/{os.environ['KO_LOAD_PG_DB']}"
            _t = time.monotonic()
            while time.monotonic() - _t < 300:
                _n = psql_scalar(_url, "select count(*) from jobs where state in ('queued','leased') and coalesce(kind,'') not like 'pack_refresh%'")
                if _n == "0":
                    break
                await asyncio.sleep(1)
            pre_info["idle_wait_s"] = round(time.monotonic() - _t, 1)
            await w.stub.request("POST", "/_config", {"latency": _lat})
    if workload == "chat_and_ask" and float(os.environ.get("KO_LOAD_LATENCY_LIVE", "0") or 0) > 0:  # spec 0177: the mixed row at 0.2 s: the stub answers in that time from the start of the window
        await w.stub.request("POST", "/_config", {"latency": float(os.environ["KO_LOAD_LATENCY_LIVE"])})
    cs = [Client(w, i, stats) for i in range(clients)]
    started_acks = len(w.acked)
    rss: dict = {}
    stop = asyncio.Event()
    load_before = os.getloadavg()[0]
    await w.stub.request("POST", "/_config", {"reset": True})
    if workload in ("write_chat", "write_save", "mix", "save_and_ask"):
        w.probe.start()
    else:
        w.probe.reset()
    # ramp: start the clients spread over the warm-up so 1,024 sockets do not open in one tick
    t0 = time.monotonic()
    until = t0 + warm + secs
    rngs = [random.Random(1000 + i) for i in range(clients)]
    sampler_task = None
    tasks = []
    for i, c in enumerate(cs):
        tasks.append(asyncio.create_task(client_loop(c, workload, until, rngs[i])))
    erase_task = asyncio.create_task(erase_driver(w, warm + float(os.environ["KO_LOAD_ERASE_AT"]), int(os.environ.get("KO_LOAD_ERASE_WHO", "3")), clients)) if os.environ.get("KO_LOAD_ERASE_AT") else None
    pair_task = asyncio.create_task(pair_driver(w, stats, pairs, max(1.0, warm + secs - pair_gap - 2), pair_gap, 4242)) if pairs else None
    await asyncio.sleep(warm)
    stats.recording = True
    t_rec = time.monotonic()
    cpu_gen0 = time.process_time()
    sampler_task = asyncio.create_task(sampler(w, rss, stop))
    await asyncio.sleep(max(0.0, until - time.monotonic()))
    stats.recording = False
    elapsed = time.monotonic() - t_rec
    stop.set()
    for t in tasks:
        t.cancel()
    await asyncio.gather(*tasks, return_exceptions=True)
    pair_info = await pair_task if pair_task else None
    erase_info = await erase_task if erase_task else None
    w.probe.stop_offering()
    await sampler_task
    st = json.loads((await w.stub.request("GET", "/_stats")).body)
    gen_cpu_pct = round((time.process_time() - cpu_gen0) / elapsed * 100.0, 1)
    ops = {}
    for kind in sorted(set(stats.lat) | {k for k, _ in stats.errs}):
        xs = stats.lat.get(kind, [])
        errs = {e: n for (k, e), n in stats.errs.items() if k == kind}
        ops[kind] = {"ok": len(xs), "per_s": round(len(xs) / elapsed, 2),
                     "p50": round(pct(xs, 50), 4), "p95": round(pct(xs, 95), 4), "p99": round(pct(xs, 99), 4),
                     "errors": errs}
    return {"workload": workload, "clients": clients, "secs": round(elapsed, 1), "ops": ops,
            "gen_cpu_pct": gen_cpu_pct, "loadavg_before": round(load_before, 1), "stub": st,
            "new_acked": len(w.acked) - started_acks, "work_values": dict(stats.work), "conns_opened": w.api.opened, "bad_body_samples": dict(BAD), **({"precreate": pre_info} if pre_info else {}), **({"pairs": pair_info} if pair_info else {}), **({"erase": erase_info} if erase_info else {}), **rss}


# ----------------------------------------------------------------------------- seeding / verification


async def seed(w: World, n: int, concurrency: int = 48, label: str = "", progress=None, step: int = 1000, budget_s: float | None = None, stop_when=None) -> dict:
    """Writes n knowledge records through chat + save (5 percent confidential), spread over people."""
    started = time.monotonic()
    stats = Stats()
    stats.recording = True
    done = 0
    cs = [Client(w, i, stats) for i in range(concurrency)]
    lock = asyncio.Lock()
    todo = n

    async def worker(c: Client):
        nonlocal todo, done
        while True:
            async with lock:
                if todo <= 0 or (budget_s is not None and time.monotonic() - started > budget_s) or (stop_when and stop_when()):
                    return
                todo -= 1
            try:
                await c.write_chat(confidential=(w.rng.random() < 0.05))
            except Exception:  # noqa: BLE001
                stats.errs[("seed", "exception")] += 1
            done += 1
            if progress and done % step == 0:
                progress(done, time.monotonic() - started, {f"{k}:{e}": v for (k, e), v in stats.errs.items()})

    await asyncio.gather(*(worker(c) for c in cs))
    n = done  # a budget can end the stage early: report what was written
    return {"seeded": n, "secs": round(time.monotonic() - started, 1),
            "per_s": round(n / (time.monotonic() - started), 1),
            "errors": {f"{k}:{e}": v for (k, e), v in stats.errs.items()}}


async def seed_interviews(w: World, n: int, concurrency: int = 4, replies: int = 30, progress=None, step: int = 1000) -> dict:
    """Seed path 2: records are written as replies of long interviews (see write_interview_long),
    `concurrency` people at a time (a person has at most one open interview)."""
    started = time.monotonic()
    stats = Stats()
    stats.recording = True
    base = len(w.acked)
    target = base + n
    cs = [Client(w, i, stats) for i in range(min(concurrency, len(w.people)))]
    last_report = [base]

    async def worker(c: Client):
        while len(w.acked) < target:
            try:
                await c.write_interview_long(replies)
            except Exception as ex:  # noqa: BLE001
                stats.errs[("seed", "exception:" + type(ex).__name__)] += 1
                await asyncio.sleep(0.2)
            if progress and len(w.acked) - last_report[0] >= step:
                last_report[0] = len(w.acked)
                progress(len(w.acked) - base, time.monotonic() - started,
                         {f"{k}:{e}": v for (k, e), v in stats.errs.items()})

    await asyncio.gather(*(worker(c) for c in cs))
    got = len(w.acked) - base
    return {"seeded": got, "secs": round(time.monotonic() - started, 1),
            "per_s": round(got / (time.monotonic() - started), 1),
            "errors": {f"{k}:{e}": v for (k, e), v in stats.errs.items()}}


async def ensure_ontology(w: World) -> str:
    """The tenant has no domain types at first and extraction skips entities of unknown types:
    propose one (the stub model returns a `Company` type) and merge it, as the evals do."""
    cur = (await w.admin.req("GET", "/v1/ontology")).json()["ontology"]
    if cur.get("types"):
        return "already has types"
    r = await w.admin.req("POST", "/v1/ontology/proposals", {"transcript": "We deal with companies.", "slug": "load"})
    if r.status >= 300:
        return f"proposal failed {r.status} {r.text()[:200]}"
    m = await w.admin.req("POST", f"/v1/branches/{r.json()['branch']}/merge", {})
    return f"merged {m.status}"


async def collect_ids(w: World, want: int = 400):
    ids = []
    p = w.admin
    for it in random.Random(5).sample(ITEMS, 40):
        r = await p.req("GET", f"/v1/search?q={it}&limit=20")
        if r.status == 200:
            ids += [n["id"] for n in r.json().get("nodes", [])]
        if len(ids) >= want:
            break
    w.node_ids = ids


async def wait_visible(w: World, timeout: float = 120.0) -> dict:
    """After the load stops: how long until the last acknowledged chat write is readable."""
    chat = [a for a in w.acked if a["kind"] == "chat" and not a.get("seen")]
    if not chat:
        return {"lag_s": 0.0}
    started = time.monotonic()
    last = chat[-200:]
    pending = list(last)
    while pending and time.monotonic() - started < timeout:
        nxt = []
        for a in pending:
            reader = w.admin if a["conf"] else w.people[a["who"]]
            r = await reader.req("GET", f"/v1/search?q={a['tok']}&limit=5")
            if not (r.status == 200 and a["tok"] in r.text()):
                nxt.append(a)
        pending = nxt
        if pending:
            await asyncio.sleep(0.5)
    return {"lag_s": round(time.monotonic() - started, 1), "still_missing_after_timeout": len(pending)}


async def verify(w: World, concurrency: int = 32, cap: int = 100000) -> dict:
    """Reads back every acknowledged write and checks what each other person may not see."""
    chat = [a for a in w.acked if a["kind"] == "chat" and not a.get("verified")]
    files = [a for a in w.acked if a["kind"] == "file" and not a.get("verified")]
    ivs = [a for a in w.acked if a["kind"] in ("interview", "bulk") and not a.get("verified")]
    fbs: dict = {}
    for a in w.acked:
        if a["kind"] == "feedback":
            fbs[a["turn"]] = a  # last acked rating per turn
    missing, leaks, checked = [], [], 0
    sem = asyncio.Semaphore(concurrency)
    t0 = time.monotonic()

    async def check_chat(a):
        nonlocal checked
        async with sem:
            # Members hold no clearance for `confidential`: not even its author reads it back.
            # The reader that must find every acknowledged claim is the author (open) or the
            # admin (confidential).
            reader = w.admin if a["conf"] else w.people[a["who"]]
            r = await reader.req("GET", f"/v1/search?q={a['tok']}&limit=5")
            ok = r.status == 200 and a["tok"] in r.text()
            checked += 1
            if not ok:
                # allow for the queue: look again once
                await asyncio.sleep(1.0)
                r = await reader.req("GET", f"/v1/search?q={a['tok']}&limit=5")
                ok = r.status == 200 and a["tok"] in r.text()
            if not ok:
                missing.append(("chat" + (" (confidential, read as admin)" if a["conf"] else ""), a["tok"]))
                return
            a["verified"] = True
            # a second person: non-confidential must be readable, confidential must not
            other = w.people[(a["who"] + 1) % len(w.people)]
            if other is w.people[a["who"]]:
                return
            r2 = await other.req("GET", f"/v1/search?q={a['tok']}&limit=5")
            seen = r2.status == 200 and a["tok"] in r2.text()
            if a["conf"] and seen:
                leaks.append(("confidential visible to a member", a["tok"]))
            if not a["conf"] and not seen:
                missing.append(("not visible to a second person", a["tok"]))

    async def check_file(a):
        async with sem:
            r = await w.people[a["who"]].req("GET", f"/v1/files/{a['id']}")
            if r.status != 200:
                missing.append(("file", a["tok"]))
            other = w.people[(a["who"] + 1) % len(w.people)]
            if other is not w.people[a["who"]]:
                r2 = await other.req("GET", f"/v1/files/{a['id']}")
                if r2.status == 200:
                    leaks.append(("personal file readable by another person", a["tok"]))

    async def check_iv(a):
        async with sem:
            r = await w.people[a["who"]].req("GET", f"/v1/search?q={a['tok']}&limit=5")
            if not (r.status == 200 and a["tok"] in r.text()):
                await asyncio.sleep(1.0)
                r = await w.people[a["who"]].req("GET", f"/v1/search?q={a['tok']}&limit=5")
            if not (r.status == 200 and a["tok"] in r.text()):
                missing.append(("interview", a["tok"]))
            else:
                a["verified"] = True

    async def check_fb(a):
        async with sem:
            r = await w.people[a["who"]].req("GET", f"/v1/threads/{a['thread']}")
            if r.status != 200 or f'"rating":"{a["rating"]}"' not in r.text().replace(" ", ""):
                missing.append(("feedback", a["tok"]))
            other = w.people[(a["who"] + 1) % len(w.people)]
            if other is not w.people[a["who"]]:
                r2 = await other.req("GET", f"/v1/threads/{a['thread']}")
                if r2.status == 200:
                    leaks.append(("private thread readable by another person", a["thread"]))

    jobs = [check_chat(a) for a in chat[:cap]] + [check_file(a) for a in files] + \
           [check_iv(a) for a in ivs] + [check_fb(a) for a in fbs.values()]
    await asyncio.gather(*jobs)
    # confidential items must not appear in a broad listing by someone else either
    conf = {a["tok"]: a["who"] for a in w.acked if a["kind"] == "chat" and a["conf"]}
    broad_leaks = 0
    for pi in random.Random(3).sample(range(len(w.people)), min(5, len(w.people))):
        for q in ("Marker", "recorded", "team"):
            r = await w.people[pi].req("GET", f"/v1/search?q={q}&limit=200")
            body = r.text()
            for tok, owner in conf.items():
                if owner != pi % len(w.people) and tok in body:
                    broad_leaks += 1
                    leaks.append(("confidential in a broad search", tok))
    return {"acked_chat": len(chat), "acked_files": len(files), "acked_interviews": len(ivs),
            "feedback_turns": len(fbs), "confidential_acked": len(conf), "missing": len(missing),
            "missing_examples": missing[:5], "leaks": len(leaks), "leak_examples": leaks[:5],
            "secs": round(time.monotonic() - t0, 1)}


async def ledger_check(w: World) -> dict:
    r = await w.admin.req("GET", "/v1/ledger?limit=500")
    if r.status != 200:
        return {"status": r.status}
    j = r.json()
    commits = j.get("commits", [])
    ids = [c.get("id") for c in commits]
    return {"status": 200, "commits_returned": len(commits), "distinct_ids": len(set(ids)),
            "sample_keys": sorted(commits[0].keys()) if commits else []}


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--stub-port", type=int, default=39410)
    ap.add_argument("--token", default=os.environ.get("KO_DEV_TOKEN"))
    ap.add_argument("--workload", default="search", choices=sorted(WORKLOADS))
    ap.add_argument("--clients", type=int, default=8)
    ap.add_argument("--secs", type=float, default=20)
    ap.add_argument("--warm", type=float, default=5)
    ap.add_argument("--people", type=int, default=32)
    ap.add_argument("--seed", type=int, default=200)
    a = ap.parse_args()

    async def go():
        w = World("127.0.0.1", a.port, a.stub_port, a.clients, a.token, None, None)
        print("ontology", await ensure_ontology(w))
        print("sign in", await w.sign_in_all(a.people))
        print("seed", await seed(w, a.seed))
        await collect_ids(w)
        res = await run_level(w, a.workload, a.clients, a.secs, a.warm)
        print(json.dumps(res, indent=1))
        print(json.dumps(await verify(w), indent=1))

    asyncio.run(go())


if __name__ == "__main__":
    main()
