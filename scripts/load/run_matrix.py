#!/usr/bin/env python3
"""Runs a plan of sessions against ko-server / ko-server-omnigraph (spec 0091).

A session = one server process (fresh data directory, fresh database `ko_w91` when Postgres is
used), the stub model + OIDC provider, N people signed in, a workspace seeded with S records,
then a list of levels (workload, clients, model latency, seconds). After every level that wrote,
every acknowledged write is read back. Results are appended to a JSON-lines file.

    python3 run_matrix.py --plan plan.json --out results.jsonl

plan.json: {"sessions": [{"label": "...", "server": "/path/binary", "kind": "mem"|"omni",
  "pg": true|false, "seed": 1000, "people": 64, "env": {"KO_MODEL_MAX_CONCURRENCY": "32"},
  "levels": [{"workload": "search", "clients": 8, "latency": 0, "secs": 25}, ...]}]}

Ports 39400-39499 only. Data under /var/tmp/ko-load.*, removed after each session.
Kills only the processes it started, by pid. Never prints tokens or keys.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import json
import os
import re
import secrets
import shutil
import signal
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import loadgen  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
API_PORT, STUB_PORT, PG_PORT = 39411, 39410, 39450
PG_URL = f"postgres://ko@127.0.0.1:{PG_PORT}/ko_w91"
ANSI = re.compile(r"\x1b\[[0-9;]*m")


def free_gb() -> float:
    st = os.statvfs("/")
    return st.f_bavail * st.f_frsize / 1e9


def sh(*a, check=True):
    return subprocess.run(a, capture_output=True, text=True, check=check)


def reset_db():
    base = f"postgres://ko@127.0.0.1:{PG_PORT}/postgres"
    sh("psql", base, "-c", "DROP DATABASE IF EXISTS ko_w91 WITH (FORCE)")
    sh("psql", base, "-c", "CREATE DATABASE ko_w91")


def log_counts(path: str, offset: int):
    """Counts of warnings in the server log since `offset`, by kind (never content)."""
    try:
        with open(path, "rb") as f:
            f.seek(offset)
            text = f.read().decode("utf-8", "replace")
            new = f.tell()
    except OSError:
        return {}, offset
    c: dict = {}
    for line in text.splitlines():
        line = ANSI.sub("", line)
        if "job failed" in line:
            m = re.search(r"attempts=(\d+)", line)
            kind = "head_moved" if "head moved" in line else "other"
            c[f"job_failed_{kind}"] = c.get(f"job_failed_{kind}", 0) + 1
            if m and int(m.group(1)) >= 2:
                c["job_dead_lettered"] = c.get("job_dead_lettered", 0) + 1
        elif "extraction item skipped" in line:
            c["extraction_item_skipped"] = c.get("extraction_item_skipped", 0) + 1
        elif "WARN" in line or "ERROR" in line:
            tag = re.sub(r"[0-9a-f]{8}-[0-9a-f-]{27}|[0-9a-f]{64}|\d+", "N", line.split("WARN")[-1] if "WARN" in line else line)[:90]
            c[tag] = c.get(tag, 0) + 1
    return c, new


async def watchdog(srv, limit_mb: float, emit, main_task):
    """Stops the session when the server's memory passes the limit (the machine is shared)."""
    while srv.poll() is None:
        await asyncio.sleep(1)
        rss = loadgen.proc_rss_mb(srv.pid)
        if rss > limit_mb:
            emit({"event": "rss_limit_exceeded", "rss_mb": round(rss), "limit_mb": limit_mb})
            srv.kill()
            main_task.cancel()
            return


async def session(plan: dict, out_path: str):
    label = plan["label"]
    data = f"/var/tmp/ko-load.{label}"
    shutil.rmtree(data, ignore_errors=True)
    os.makedirs(data)
    token = "load-" + secrets.token_hex(12)
    env = {
        "PATH": os.environ["PATH"], "KO_BIND": f"127.0.0.1:{API_PORT}", "KO_DEV_TOKEN": token,
        "KO_PROVIDER": "openai", "KO_MODEL": "stub-model", "OPENAI_API_KEY": "placeholder",
        "KO_OPENAI_BASE_URL": f"http://127.0.0.1:{STUB_PORT}",
        "KO_INSECURE_COOKIES": "1", "KO_OIDC_ISSUER": f"http://127.0.0.1:{STUB_PORT}/oidc",
        "KO_OIDC_CLIENT_ID": "load-client", "KO_OIDC_CLIENT_SECRET": "load-client-secret-not-a-credential",
        "KO_PUBLIC_URL": f"http://127.0.0.1:{API_PORT}", "NO_PROXY": "127.0.0.1", "no_proxy": "127.0.0.1",
        "RUST_LOG": "warn",
    }
    if plan["kind"] == "omni":
        env.update(KO_DATA_DIR=f"{data}/data", KO_VAULT_DIR=f"{data}/vault",
                   KO_MASTER_KEY=base64.b64encode(secrets.token_bytes(32)).decode())
    if plan.get("pg"):
        reset_db()
        env["KO_DATABASE_URL"] = PG_URL
    env.update(plan.get("env", {}))
    binary = f"{data}/server"
    shutil.copy(plan["server"], binary)
    stub = subprocess.Popen([sys.executable, "-I", os.path.join(HERE, "stub.py"), "--port", str(STUB_PORT)],
                            stdout=open(f"{data}/stub.log", "w"), stderr=subprocess.STDOUT)
    await asyncio.sleep(1.5)
    logp = f"{data}/server.log"
    srv = subprocess.Popen([binary], env=env, stdout=open(logp, "w"), stderr=subprocess.STDOUT, cwd=data)
    res = open(out_path, "a")

    def emit(rec):
        rec.update({"session": label, "server_kind": plan["kind"], "pg": bool(plan.get("pg")),
                    "build": plan.get("build", "?"), "t": time.strftime("%H:%M:%S")})
        res.write(json.dumps(rec) + "\n")
        res.flush()
        print(json.dumps(rec)[:400], flush=True)

    try:
        wd = asyncio.create_task(watchdog(srv, plan.get("max_rss_mb", 6500), emit, asyncio.current_task()))
        w = loadgen.World("127.0.0.1", API_PORT, STUB_PORT, max(l["clients"] for l in plan["levels"]), token,
                          PG_URL if plan.get("pg") else None, srv.pid)
        for _ in range(120):
            try:
                r = await w.api.request("GET", "/healthz", timeout=3)
                if r.status == 200:
                    break
            except Exception:  # noqa: BLE001
                pass
            await asyncio.sleep(0.5)
        else:
            emit({"event": "server_did_not_start"})
            return
        emit({"event": "start", "cpus": os.cpu_count(), "free_gb": round(free_gb(), 1),
              "loadavg": os.getloadavg()[0], "rss_mb": round(loadgen.proc_rss_mb(srv.pid), 1)})
        await w.stub.request("POST", "/_config", {"latency": 0})
        emit({"event": "ontology", "r": await loadgen.ensure_ontology(w)})
        secs = await w.sign_in_all(plan.get("people", 64))
        emit({"event": "sign_in", "people": len(w.people), "secs": round(secs, 1),
              "per_person_ms": round(secs / len(w.people) * 1000, 1)})
        off = 0
        s = await loadgen.seed(w, plan["seed"], concurrency=plan.get("seed_concurrency", 2))
        vis = await loadgen.wait_visible(w, timeout=60)
        lc, off = log_counts(logp, off)
        v = await loadgen.verify(w)
        emit({"event": "seed", **s, "visible": vis, "verify": v, "log": lc,
              "rss_mb": round(loadgen.proc_rss_mb(srv.pid), 1), "free_gb": round(free_gb(), 1)})
        await loadgen.collect_ids(w)
        for lv in plan["levels"]:
            if free_gb() < 9:
                emit({"event": "stopped_low_disk", "free_gb": round(free_gb(), 1)})
                break
            await w.stub.request("POST", "/_config", {"latency": lv.get("latency", 0)})
            before = len(w.acked)
            rec = await loadgen.run_level(w, lv["workload"], lv["clients"], lv.get("secs", 25), lv.get("warm", 5))
            rec["model_latency_s"] = lv.get("latency", 0)
            lc, off = log_counts(logp, off)
            rec["log"] = lc
            rec["event"] = "level"
            rec["seed"] = plan["seed"]
            if len(w.acked) > before:
                await asyncio.sleep(1)
                rec["visible"] = await loadgen.wait_visible(w, timeout=30)
                rec["verify"] = await loadgen.verify(w)
                lc2, off = log_counts(logp, off)
                rec["log_after"] = lc2
            emit(rec)
            await w.stub.request("POST", "/_config", {"latency": 0})
        emit({"event": "ledger", **(await loadgen.ledger_check(w))})
        emit({"event": "end", "rss_mb": round(loadgen.proc_rss_mb(srv.pid), 1),
              "data_mb": round(int(sh("du", "-sm", data).stdout.split()[0]), 1)})
    finally:
        for p in (srv, stub):
            try:
                p.send_signal(signal.SIGTERM)
                p.wait(timeout=15)
            except Exception:  # noqa: BLE001
                p.kill()
        shutil.rmtree(data, ignore_errors=True)
        res.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--plan", required=True)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    plan = json.load(open(a.plan))
    for s in plan["sessions"]:
        print("== session", s["label"], flush=True)
        try:
            asyncio.run(session(s, a.out))
        except BaseException as e:  # noqa: BLE001  (a cancelled session must not stop the plan)
            print("session ended:", type(e).__name__, flush=True)


if __name__ == "__main__":
    main()
