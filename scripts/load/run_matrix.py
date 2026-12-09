#!/usr/bin/env python3
"""Runs a plan of sessions against ko-server / ko-server-omnigraph (spec 0091).

A session = one server process (fresh data directory, fresh database `ko_w95` when Postgres is
used), the stub model + OIDC provider, N people signed in, a workspace seeded with S records,
then a list of levels (workload, clients, model latency, seconds). After every level that wrote,
every acknowledged write is read back. Results are appended to a JSON-lines file.

    python3 run_matrix.py --plan plan.json --out results.jsonl

plan.json: {"sessions": [{"label": "...", "server": "/path/binary", "kind": "mem"|"omni",
  "pg": true|false, "seed": 1000, "people": 64, "env": {"KO_MODEL_MAX_CONCURRENCY": "32"},
  "levels": [{"workload": "search", "clients": 8, "latency": 0, "secs": 25}, ...]}]}

Spec 0095: ports 39500-39599, database ko_w95 on Postgres 55432, data under
/var/tmp/ko-load95/run.<label> (removed after each session), server and stub logs kept under
/var/tmp/ko-load95/logs/. Override with KO_LOAD_* environment variables.

Spec 0112 defaults: database ko_w112, root /var/tmp/ko-load112. A session with `"storage": "s3"` and
kind "omni" starts its own Garage container (`w112-garage`, ports 39501-39503, fresh data per session)
and runs ko-server-omnigraph with KO_GRAPH_ROOT on its bucket (KO_S3_ALLOW_UNCONDITIONAL_POINTER=1,
one server process; Garage ignores conditional writes). Level kinds added: `restart` (stop the
server with SIGTERM, start it on the same data, time to first healthz, first search, first ask),
`snapshot` (bucket objects and bytes, server RSS, load, free disk). Seed events carry the same
numbers. Free disk under 8 GB or server RSS over `max_rss_mb` (default 8192) for three samples
stops the session.
Spec 0122 (defaults now: ports 39610 stub, 39611 server, 39612 second server; database ko_w122; root
/var/tmp/ko-load122; the older plans need the KO_LOAD_* variables): a session with kind "pgstore" runs
`ko-server` with KO_STORE=postgres (graphs, registry, queue and sessions in one database; the vault master
key is kept in `master.key` as for "omni"). Level kinds added: `second_server` ({"on": true|false}: a second
process on the same database, port 39612), `branch_ops` (an ontology proposal, its diff and its merge,
timed), `sql` (timed statements through psql, `{tenant}` is the tenant id), `snapshot` also reports the size
of the database and of its biggest relations. A workload level with `"split": true` sends every second person
to the second server. The seeding stage stops when the database passes `KO_LOAD_MAX_DB_GB` (8).
Spec 0124: a level with `"profile_drain": N` also takes N stack samples while the queue drains after the load
(`profile_drain` in the record). A `settle` level waits `secs` and reports the transaction rate of the idle database
(`idle_xacts_per_s`), so that the `pg_xacts` of the next write level is not mixed with requests the previous level dropped. Same harness, ports 39700-39799 through the KO_LOAD_* variables (`plans124.py`).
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
API_PORT = int(os.environ.get("KO_LOAD_API_PORT", 39611))
API2_PORT = int(os.environ.get("KO_LOAD_API2_PORT", 39612))  # spec 0122: the second server process
STUB_PORT = int(os.environ.get("KO_LOAD_STUB_PORT", 39610))
PG_PORT = int(os.environ.get("KO_LOAD_PG_PORT", 55432))
PG_DB = os.environ.get("KO_LOAD_PG_DB", "ko_w122")
PG_URL = f"postgres://ko@127.0.0.1:{PG_PORT}/{PG_DB}"
ROOT = os.environ.get("KO_LOAD_ROOT", "/var/tmp/ko-load122")
GARAGE_BASE = int(os.environ.get("KO_LOAD_GARAGE_BASE", 39600))
GARAGE_IMAGE = "dxflrs/garage:v1.0.1"
GARAGE_NAME = "w112-garage"
LOGS = f"{ROOT}/logs"
MIN_FREE_GB = 8.0  # spec 0112: stop when free disk is under 8 GB for three samples
MAX_DB_GB = float(os.environ.get("KO_LOAD_MAX_DB_GB", 8.0))  # spec 0122: stop seeding when the database is over this
ANSI = re.compile(r"\x1b\[[0-9;]*m")


def free_gb() -> float:
    st = os.statvfs("/")
    return st.f_bavail * st.f_frsize / 1e9


def sh(*a, check=True):
    return subprocess.run(a, capture_output=True, text=True, check=check)


def psql_one(url: str, sql: str) -> str:
    return subprocess.run(["psql", url, "-tAc", sql], capture_output=True, text=True, timeout=30).stdout.strip()


def reset_db():
    base = f"postgres://ko@127.0.0.1:{PG_PORT}/postgres"
    sh("psql", base, "-c", f"DROP DATABASE IF EXISTS {PG_DB} WITH (FORCE)")
    sh("psql", base, "-c", f"CREATE DATABASE {PG_DB}")


def pair_readout(pids: list) -> dict:
    """Spec 0153: what conflict detection found for the harness' pairs of contradicting statements (`loadgen.pair_driver`). Reads the latest version
    of every Claim and Conflict node from the database. Per pair: how many Claim nodes (expected 2), how many open or other Conflict nodes name both of
    its claims (expected 1). Also the conflicts that name anything else, and the exact sorted list of pair ids that are not exactly right."""
    sql = ("WITH latest AS (SELECT DISTINCT ON (v.node_id) v.node_id, v.ty, v.deleted, t.props FROM node_versions v JOIN node_text t "
           "ON t.tenant = v.tenant AND t.node_id = v.node_id AND t.seq = v.seq WHERE v.ty IN ('Claim','Conflict') ORDER BY v.node_id, v.seq DESC) "
           "SELECT ty || '|' || node_id || '|' || props::text FROM latest WHERE NOT deleted AND (ty = 'Conflict' OR props->>'statement' LIKE 'Record cp%')")
    out = subprocess.run(["psql", PG_URL, "-tA", "-c", sql], capture_output=True, text=True, timeout=300).stdout
    claim_pid: dict = {}
    conflicts: list = []
    for line in out.splitlines():
        ty, nid, props = line.split("|", 2)
        try:
            pr = json.loads(props)
        except ValueError:
            continue
        if ty == "Claim":
            m = re.search(r"Record (cp[0-9a-f]+x\d+)n(\d+)", pr.get("statement", ""))
            if m:
                claim_pid.setdefault(m.group(1), []).append(nid)
        else:
            conflicts.append((pr.get("claims") or [], pr.get("status")))
    per: dict = {}
    other = 0
    statuses: dict = {}
    for claims, status in conflicts:
        statuses[str(status)] = statuses.get(str(status), 0) + 1
        hit = {pid for pid, ids in claim_pid.items() if ids and set(ids) <= set(claims)}
        pairs_named = {pid for pid, ids in claim_pid.items() if set(ids) & set(claims)}
        if not hit and not pairs_named:
            other += 1
            continue
        for pid in pairs_named:
            per.setdefault(pid, []).append(len(claims))
    wrong = []
    for pid in pids:
        ids = claim_pid.get(pid, [])
        cs = per.get(pid, [])
        if len(ids) != 2 or len(cs) != 1 or cs[0] != 2:
            wrong.append({"pid": pid, "claim_nodes": len(ids), "conflicts_naming": len(cs), "sizes": cs})
    # duplicates: claims with one statement more than once, and entities of the pairs (one per pair expected: two means the two halves created one each)
    q2 = ("WITH latest AS (SELECT DISTINCT ON (v.node_id) v.node_id, v.ty, v.deleted, t.props FROM node_versions v JOIN node_text t "
          "ON t.tenant = v.tenant AND t.node_id = v.node_id AND t.seq = v.seq WHERE v.ty IN ('Claim','Company') ORDER BY v.node_id, v.seq DESC) "
          "SELECT 'claims_marker=' || count(*) FILTER (WHERE ty = 'Claim' AND props->>'statement' LIKE 'Marker W%') || ' distinct_statements=' || "
          "count(DISTINCT props->>'statement') FILTER (WHERE ty = 'Claim' AND props->>'statement' LIKE 'Marker W%') || ' claims_all=' || count(*) FILTER (WHERE ty = 'Claim') || "
          "' pair_entities=' || count(*) FILTER (WHERE ty = 'Company' AND lower(props->>'name') LIKE 'cp%') || ' pair_entity_names=' || "
          "count(DISTINCT lower(props->>'name')) FILTER (WHERE ty = 'Company' AND lower(props->>'name') LIKE 'cp%') FROM latest WHERE NOT deleted")
    dup = subprocess.run(["psql", PG_URL, "-tA", "-c", q2], capture_output=True, text=True, timeout=300).stdout.strip()
    return {"duplicates": dup, "pairs": len(pids), "claim_nodes_total": sum(len(v) for v in claim_pid.values()), "conflict_nodes_total": len(conflicts),
            "conflict_status": statuses, "conflicts_naming_no_pair": other,
            "pairs_exactly_one_conflict_of_two": len(pids) - len(wrong), "pairs_wrong": wrong[:20], "pairs_wrong_n": len(wrong)}


def db_stats(counts: bool = False) -> dict:
    """Size of the database, and of its relations grouped by table (partitions of `node_text` summed;
    table, TOAST and indexes together), in MB (spec 0122). `counts` adds exact row counts."""
    out: dict = {}
    try:
        out["db_mb"] = round(int(psql_one(PG_URL, "select pg_database_size(current_database())")) / 1048576)
        rows = psql_one(PG_URL, "select c.relname || '|' || pg_total_relation_size(c.oid) from pg_class c "
                                "where c.relkind in ('r','p') and c.relnamespace = 'public'::regnamespace").splitlines()
        rel: dict = {}
        for r in rows:
            name, _, size = r.partition("|")
            name = "node_text(partitions)" if name.startswith("node_text_") else name
            rel[name] = rel.get(name, 0) + int(size)
        out["relations_mb"] = {k: round(v / 1048576, 1) for k, v in sorted(rel.items(), key=lambda kv: -kv[1])[:10]}
        if counts:
            out["rows"] = {t: int(psql_one(PG_URL, f"select count(*) from {t}") or 0) for t in ("commits", "node_versions", "edge_versions")}
            out["rows"]["node_text"] = int(psql_one(PG_URL, "select count(*) from node_text") or 0)
            out["rows"]["jobs"] = int(psql_one(PG_URL, "select count(*) from jobs") or 0)
    except Exception as e:  # noqa: BLE001
        out["db_stats_error"] = type(e).__name__
    return out


_DBG = [0.0, 0.0]


def db_gb_cached(every: float = 15.0) -> float:
    """Database size in GB, asked at most every `every` seconds (the seeding guard calls it per record)."""
    if time.monotonic() - _DBG[0] > every:
        try:
            _DBG[1] = int(psql_one(PG_URL, "select pg_database_size(current_database())")) / 1e9
        except Exception:  # noqa: BLE001
            pass
        _DBG[0] = time.monotonic()
    return _DBG[1]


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
        if "job dead-lettered" in line:
            c["job_dead_lettered_logged"] = c.get("job_dead_lettered_logged", 0) + 1
        elif "job failed" in line:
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


class Garage:
    """A private Garage (S3 API) in Docker for one session; fresh data per session (spec 0112)."""

    def __init__(self, workdir: str, log: str = "warn"):
        self.log = log  # "info" logs one line per request (for `s3mark`/`s3since`)
        self.dir = workdir
        self.s3, self.rpc, self.admin = GARAGE_BASE + 1, GARAGE_BASE + 2, GARAGE_BASE + 3
        self.bucket, self.prefix, self.region = "ko-graphs", "graphs", "garage"
        self.ak = self.sk = ""
        self.probe = ""

    def g(self, *a, check=True):
        return subprocess.run(["docker", "exec", GARAGE_NAME, "/garage", "-c", "/etc/garage.toml", *a],
                              capture_output=True, text=True, check=check)

    def start(self):
        sh("docker", "rm", "-f", GARAGE_NAME, check=False)
        for d in ("meta", "data"):
            os.makedirs(f"{self.dir}/{d}", exist_ok=True)
        open(f"{self.dir}/garage.toml", "w").write(
            f'metadata_dir = "/meta"\ndata_dir = "/data"\ndb_engine = "sqlite"\nreplication_factor = 1\n'
            f'rpc_bind_addr = "127.0.0.1:{self.rpc}"\nrpc_public_addr = "127.0.0.1:{self.rpc}"\n'
            f'rpc_secret = "{secrets.token_hex(32)}"\n\n[s3_api]\ns3_region = "{self.region}"\n'
            f'api_bind_addr = "127.0.0.1:{self.s3}"\n\n[admin]\napi_bind_addr = "127.0.0.1:{self.admin}"\n'
            f'admin_token = "{secrets.token_hex(16)}"\n')
        sh("docker", "run", "-d", "--name", GARAGE_NAME, "--network", "host", "-e", f"RUST_LOG=garage_api={self.log}",
           "-v", f"{self.dir}/garage.toml:/etc/garage.toml:ro", "-v", f"{self.dir}/meta:/meta",
           "-v", f"{self.dir}/data:/data", GARAGE_IMAGE, "/garage", "-c", "/etc/garage.toml", "server")
        for _ in range(60):
            if self.g("status", check=False).returncode == 0:
                break
            time.sleep(1)
        node = self.g("node", "id").stdout.splitlines()[0].split("@")[0]
        self.g("layout", "assign", "-z", "dc1", "-c", "1G", node)
        self.g("layout", "apply", "--version", "1")
        out = self.g("key", "create", "ko-key").stdout
        self.ak = next(l.split()[-1] for l in out.splitlines() if "Key ID" in l)
        self.sk = next(l.split()[-1] for l in out.splitlines() if "Secret key" in l)
        self.g("bucket", "create", self.bucket)
        self.g("bucket", "allow", "--read", "--write", "--owner", self.bucket, "--key", "ko-key")
        # does it enforce conditional writes? (it does not on v1.0.1: that is why the server needs
        # KO_S3_ALLOW_UNCONDITIONAL_POINTER=1 for the purge) -- record the probe's words, not keys
        env = dict(os.environ, S3_ENDPOINT=f"http://127.0.0.1:{self.s3}", S3_REGION=self.region,
                   S3_BUCKET=self.bucket, S3_ACCESS_KEY=self.ak, S3_SECRET_KEY=self.sk, NO_PROXY="127.0.0.1")
        p = subprocess.run([sys.executable, "-I", os.path.join(HERE, "..", "real", "s3_scan.py"), "probe"],
                           capture_output=True, text=True, env=env, timeout=120)
        self.probe = (p.stdout + p.stderr)[-600:]

    def server_env(self) -> dict:
        return {"AWS_ENDPOINT_URL": f"http://127.0.0.1:{self.s3}", "AWS_REGION": self.region,
                "AWS_ACCESS_KEY_ID": self.ak, "AWS_SECRET_ACCESS_KEY": self.sk, "AWS_ALLOW_HTTP": "true",
                "KO_GRAPH_ROOT": f"s3://{self.bucket}/{self.prefix}", "KO_S3_ALLOW_UNCONDITIONAL_POINTER": "1"}

    def stats(self) -> dict:
        """Objects and bytes of the bucket (Garage's own count) and the size of its data directory."""
        out = {}
        r = self.g("bucket", "info", self.bucket, check=False).stdout
        for line in r.splitlines():
            l = line.strip()
            if l.startswith("Size:"):
                m = re.search(r"\((\d[\d ,]*) B\)", l)
                if m:
                    out["bucket_bytes"] = int(re.sub(r"\D", "", m.group(1)))
            elif l.startswith("Objects:"):
                out["bucket_objects"] = int(l.split()[-1])
        du = sh("du", "-sm", self.dir, check=False).stdout.split()
        out["garage_dir_mb"] = int(du[0]) if du else None
        return out

    def s3cli(self, *a) -> str:
        env = dict(os.environ, S3_ENDPOINT=f"http://127.0.0.1:{self.s3}", S3_REGION=self.region, S3_BUCKET=self.bucket,
                   S3_ACCESS_KEY=self.ak, S3_SECRET_KEY=self.sk, NO_PROXY="127.0.0.1")
        p = subprocess.run([sys.executable, "-I", os.path.join(HERE, "..", "real", "s3_scan.py"), *a],
                           capture_output=True, text=True, env=env, timeout=900)
        return p.stdout

    def deep(self) -> dict:
        """Graph commits as the engine counts them: the objects under `__manifest/_versions/` of the
        tenant's graph (one per graph commit on any branch, compaction commits included). Lists only
        that prefix (a listing of the whole bucket takes minutes at 100,000 objects); the tenant's
        directory name is its id, read from the control database."""
        try:
            tid = psql_one(PG_URL, "select id from tenants limit 1")
            base = f"{self.prefix}/{tid}/graph.omni/"
            n = int(self.s3cli("count", "--prefix", base + "__manifest/_versions/").strip() or 0)
            return {"engine_commits_main_manifest_versions": n}
        except Exception as e:  # noqa: BLE001
            return {"deep_error": type(e).__name__}

    def log_lines(self) -> list:
        out = subprocess.run(["docker", "logs", GARAGE_NAME], capture_output=True, text=True)
        return ANSI.sub("", out.stdout + out.stderr).splitlines()

    def since(self, mark: int) -> dict:
        """Requests the server made since `mark` (needs garage_log "info"): by method, and by the
        kind of object (ids and numbers folded), counts only."""
        by_method: dict = {}
        by_kind: dict = {}
        for line in self.log_lines()[mark:]:
            m = re.search(r"\d+\.\d+\.\d+\.\d+:\d+ (GET|HEAD|PUT|POST|DELETE) /" + self.bucket + r"/(\S*)", line)
            if not m:
                continue
            meth, path = m.group(1), m.group(2).split("?")[0]
            by_method[meth] = by_method.get(meth, 0) + 1
            parts = [re.sub(r"[0-9a-f]{8,}|\d+", "N", p) for p in path.split("/")]
            kind = f"{meth} " + "/".join(parts[2:][-3:]) if len(parts) > 2 else f"{meth} {path}"
            by_kind[kind] = by_kind.get(kind, 0) + 1
        top = dict(sorted(by_kind.items(), key=lambda kv: -kv[1])[:14])
        return {"requests": sum(by_method.values()), "by_method": by_method, "top_kinds": top}

    def stop(self):
        sh("docker", "rm", "-f", GARAGE_NAME, check=False)


class Pid:
    """A process this harness did not start in this run (spec 0112 `attach`): same calls as Popen."""

    def __init__(self, pid: int):
        self.pid = pid

    def _alive(self) -> bool:
        try:
            with open(f"/proc/{self.pid}/stat") as f:
                return f.read().rsplit(")", 1)[1].split()[0] != "Z"
        except OSError:
            return False

    def poll(self):
        return None if self._alive() else 0

    def send_signal(self, sig):
        os.kill(self.pid, sig)

    def kill(self):
        os.kill(self.pid, signal.SIGKILL)

    def wait(self, timeout=None):
        t = time.monotonic()
        while self._alive():
            if timeout is not None and time.monotonic() - t > timeout:
                raise subprocess.TimeoutExpired(str(self.pid), timeout)
            time.sleep(0.2)
        return 0


def environ_of(pid: int) -> dict:
    """The environment of a running process (for `attach`; values are never printed)."""
    raw = open(f"/proc/{pid}/environ", "rb").read().split(b"\0")
    return dict(x.decode().split("=", 1) for x in raw if b"=" in x)


class Srv:
    """The server process, restartable. Delegates to the current Popen."""

    def __init__(self, binary, env, cwd, logp):
        self.binary, self.env, self.cwd, self.logp = binary, env, cwd, logp
        self.p = None
        self.starts = 0

    def start(self):
        self.p = subprocess.Popen([self.binary], env=self.env, stdout=open(self.logp, "a"),
                                  stderr=subprocess.STDOUT, cwd=self.cwd)
        self.starts += 1
        return self.p

    @property
    def pid(self):
        return self.p.pid

    def poll(self):
        return self.p.poll()

    def kill(self):
        self.p.kill()

    def send_signal(self, sig):
        self.p.send_signal(sig)

    def wait(self, timeout=None):
        return self.p.wait(timeout=timeout)


async def watchdog(srv, limit_mb: float, emit, main_task):
    """Stops the session when the server's memory passes the limit (the machine is shared)."""
    low = 0
    while srv.poll() is None:
        await asyncio.sleep(1)
        rss = loadgen.proc_rss_mb(srv.pid)
        low = low + 1 if free_gb() < MIN_FREE_GB else 0
        if low >= 3:  # three samples in a row
            emit({"event": "disk_limit_exceeded", "free_gb": round(free_gb(), 1)})
            srv.kill()
            main_task.cancel()
            return
        if rss > limit_mb:
            emit({"event": "rss_limit_exceeded", "rss_mb": round(rss), "limit_mb": limit_mb})
            srv.kill()
            main_task.cancel()
            return


async def session(plan: dict, out_path: str):
    label = plan["label"]
    data = f"{ROOT}/run.{label}"
    os.makedirs(LOGS, exist_ok=True)
    # "attach": {"server_pid": N, "stub_pid": M, "already": K} continues a session whose harness process
    # was killed without cleanup (server, stub and Garage still running on `data`): the server's own
    # environment gives the token and the S3 key; K records are already stored and verified.
    attach = plan.get("attach")
    penv = None
    if attach and attach.get("server_pid"):
        penv = environ_of(attach["server_pid"])
        token = penv["KO_DEV_TOKEN"]
    elif attach:  # the server is gone (it was killed): start a new one on the same data
        token = "load-" + secrets.token_hex(12)
    else:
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
    garage = None
    if plan["kind"] in ("omni", "pgstore"):
        # the vault's master key is kept in a file under the data directory (mode 0600) so that an
        # `attach` that starts a new server on kept data uses the same key (a different key makes every
        # read fail with "decryption failed": seen once, see the spike)
        keyfile = f"{data}/master.key"
        if os.path.exists(keyfile):
            mkey = open(keyfile).read().strip()
        else:
            mkey = base64.b64encode(secrets.token_bytes(32)).decode()
            os.makedirs(data, exist_ok=True)
            fd = os.open(keyfile, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "w") as f:
                f.write(mkey)
        env.update(KO_VAULT_DIR=f"{data}/vault", KO_MASTER_KEY=mkey)
        if plan["kind"] == "omni":
            env["KO_DATA_DIR"] = f"{data}/data"
        if plan["kind"] == "pgstore":
            env["KO_STORE"] = "postgres"
        if plan.get("storage") == "s3":
            garage = Garage(f"{data}/garage", plan.get("garage_log", "warn"))
            if attach and penv:
                garage.ak, garage.sk = penv["AWS_ACCESS_KEY_ID"], penv["AWS_SECRET_ACCESS_KEY"]
                env = dict(penv)
            elif attach:
                info = garage.g("key", "info", "ko-key", "--show-secret").stdout
                garage.ak = next(l.split()[-1] for l in info.splitlines() if "Key ID" in l)
                garage.sk = next(l.split()[-1] for l in info.splitlines() if "Secret key" in l)
                env.update(garage.server_env())
            else:
                garage.start()
                env.update(garage.server_env())
    if plan.get("pg"):
        if not attach:
            reset_db()
        env["KO_DATABASE_URL"] = PG_URL
    env.update(plan.get("env", {}))
    binary = plan["server"]  # already a private copy under ROOT, so a rebuild changes nothing
    logp = f"{LOGS}/{label}.server.log"
    if attach:
        if attach.get("stub_pid"):
            stub = Pid(attach["stub_pid"])
        else:
            stub = subprocess.Popen([sys.executable, "-I", os.path.join(HERE, "stub.py"), "--port", str(STUB_PORT)],
                                    stdout=open(f"{LOGS}/{label}.stub.log", "a"), stderr=subprocess.STDOUT)
            await asyncio.sleep(1.5)
        srv = Srv(binary, env, data, logp)
        if attach.get("server_pid"):
            srv.p = Pid(attach["server_pid"])
        else:
            srv.start()
    else:
        stub = subprocess.Popen([sys.executable, "-I", os.path.join(HERE, "stub.py"), "--port", str(STUB_PORT)],
                                stdout=open(f"{LOGS}/{label}.stub.log", "w"), stderr=subprocess.STDOUT)
        await asyncio.sleep(1.5)
        open(logp, "w").close()
        srv = Srv(binary, env, data, logp)
        srv.start()
    res = open(out_path, "a")

    def emit(rec):
        rec.update({"session": label, "server_kind": plan["kind"], "pg": bool(plan.get("pg")),
                    "build": plan.get("build", "?"), "t": time.strftime("%H:%M:%S")})
        res.write(json.dumps(rec) + "\n")
        res.flush()
        print(json.dumps(rec)[:400], flush=True)

    srv2: list = []  # spec 0122: the second ko-server process on the same database (`second_server` level)
    try:
        wd = asyncio.create_task(watchdog(srv, plan.get("max_rss_mb", 8192), emit, asyncio.current_task()))
        w = loadgen.World("127.0.0.1", API_PORT, STUB_PORT, max(l.get("clients", 1) for l in plan["levels"]), token,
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
        if garage:
            emit({"event": "garage", "image": GARAGE_IMAGE, "conditional_write_probe": garage.probe,
                  "unconditional_pointer": True, **garage.stats()})
        emit({"event": "start", "storage": plan.get("storage", "memory" if plan["kind"] == "mem" else "disk"),
              "env_set": {k: v for k, v in plan.get("env", {}).items()}, "server_binary_sha": sh("sha256sum", binary).stdout.split()[0][:16], "cpus": os.cpu_count(), "free_gb": round(free_gb(), 1),
              "loadavg": os.getloadavg()[0], "rss_mb": round(loadgen.proc_rss_mb(srv.pid), 1)})
        await w.stub.request("POST", "/_config", {"latency": 0})
        emit({"event": "ontology", "r": await loadgen.ensure_ontology(w)})
        secs = await w.sign_in_all(plan.get("people", 64))
        emit({"event": "sign_in", "people": len(w.people), "secs": round(secs, 1),
              "per_person_ms": round(secs / len(w.people) * 1000, 1)})
        off = os.path.getsize(logp) if attach and os.path.exists(logp) else 0
        base_seeded = attach.get("already", 0) if attach else 0
        total_seeded = base_seeded
        marks: dict = {}

        async def grow(to: int, conc: int, mode: str = "chat", every: int = 0, budget_s: float | None = None):
            """Seeds up to `to` records through the public chat + save path, reporting memory
            and rate every `step` records, then waits for the queue and reads back."""
            nonlocal total_seeded, off
            n = to - total_seeded
            if n <= 0:
                return
            step = every or max(250, min(5000, n // 10))

            def progress(done, secs, errs):
                emit({"event": "seed_progress", "records": total_seeded + done, "secs": round(secs, 1),
                      "rss_mb": round(loadgen.proc_rss_mb(srv.pid), 1), "free_gb": round(free_gb(), 1),
                      "loadavg": os.getloadavg()[0], "errors": errs, "queue": pg_jobs(), "cpu_s": cpu_s(),
                      **({"db_mb": db_stats()["db_mb"]} if plan["kind"] == "pgstore" else {}),
                      **(garage.stats() if garage and (done % (step * 5) == 0) else {})})

            if mode == "interview":
                s = await loadgen.seed_interviews(w, n, concurrency=conc, progress=progress, step=step)
                n = s["seeded"]
            else:
                s = await loadgen.seed(w, n, concurrency=conc, progress=progress, step=step, budget_s=budget_s,
                                       stop_when=lambda: free_gb() < MIN_FREE_GB + 0.5 or loadgen.proc_rss_mb(srv.pid) > plan.get("max_rss_mb", 8192) * 0.9
                                       or (plan["kind"] == "pgstore" and db_gb_cached() > MAX_DB_GB))
                n = s["seeded"]
            total_seeded = base_seeded + sum(1 for a in w.acked if a["kind"] in ("chat", "interview"))
            t_q = time.monotonic()
            idle = await wait_idle(plan.get("seed_drain", 900))
            vis = await loadgen.wait_visible(w, timeout=60)
            lc, off = log_counts(logp, off)
            v = await loadgen.verify(w)
            emit({"event": "seed", "target": to, "mode": mode, "concurrency": conc, **s, "queue_drain_s": round(time.monotonic() - t_q, 1),
                  "queue_idle": idle, "jobs": pg_jobs(), "visible": vis, "verify": v, "log": lc,
                  "rss_mb": round(loadgen.proc_rss_mb(srv.pid), 1), "free_gb": round(free_gb(), 1),
                  "loadavg": os.getloadavg()[0], "cpu_s": cpu_s(), **(garage.stats() if garage else {}), **(garage.deep() if garage else {}),
                  **(db_stats() if plan["kind"] == "pgstore" else {})})

        def pg_jobs():
            if not plan.get("pg"):
                return None
            out = loadgen.psql_scalar(PG_URL, "select string_agg(state || '=' || n, ',') from (select state, count(*) n from jobs group by 1 order by 1) t")
            return out

        def cpu_s():
            return round(loadgen.proc_cpu_ticks(srv.pid) / os.sysconf("SC_CLK_TCK"), 1)

        async def wait_idle(limit: float):
            """Waits until nothing is queued or leased (Postgres sessions only). Returns when the
            queue first had nothing queued (`queued0_s`: the work itself is done; only leases of
            requests the client dropped may remain) and when it was fully idle (`idle_s`), or None
            for a session without Postgres."""
            if not plan.get("pg"):
                # No job table to ask: wait until the stub model has seen no new call for 8 s.
                t = time.monotonic()
                last, still = None, time.monotonic()
                while time.monotonic() - t < limit:
                    st = json.loads((await w.stub.request("GET", "/_stats")).body)
                    n = sum(st.get("calls", {}).values())
                    if n != last:
                        last, still = n, time.monotonic()
                    elif time.monotonic() - still > 8:
                        return {"idle": True, "idle_s": round(time.monotonic() - t - 8, 1), "by": "no model call for 8 s"}
                    await asyncio.sleep(1)
                return {"idle": False, "by": "no model call for 8 s"}
            t = time.monotonic()
            out: dict = {"idle": False, "t_from": time.strftime("%H:%M:%S")}  # spec 0151: wall-clock marks to cut pg_activity samples
            trace: list = []
            out["trace"] = trace  # spec 0153: (seconds since the wait began, queued, leased) every 5th poll
            polls = 0
            # spec 0166: with the pack refresh on a delay (spec 0164) a job held until its time counts as queued, so `queued0_s` and `idle_s` are the moment the last pack
            # refresh is done. `claims_s` is the first moment nothing but pack refreshes is queued or leased: every ingest and Remember job is done (the claims are stored).
            c0 = (time.monotonic(), loadgen.proc_cpu_ticks(srv.pid), loadgen.pg_cpu_ticks(PG_DB))
            while time.monotonic() - t < limit:
                q = loadgen.psql_scalar(PG_URL, "select coalesce(sum((state='queued')::int),0) || ',' || coalesce(sum((state='leased')::int),0) || ',' || coalesce(sum((state='queued' and payload::text not like '{\"PackRefresh\"%')::int),0) || ',' || coalesce(sum((state='leased' and payload::text not like '{\"PackRefresh\"%')::int),0) || ',' || coalesce(sum((state='queued' and payload::text like '{\"PackRefresh\"%')::int),0) from jobs")
                if q and q.count(",") == 4:
                    queued, leased, q_other, l_other, q_refresh = (int(x) for x in q.split(","))
                    polls += 1
                    if polls % 5 == 1:
                        trace.append((round(time.monotonic() - t), queued, leased, q_other, l_other, q_refresh))
                    if q_other == 0 and l_other == 0 and "claims_s" not in out:
                        out["claims_s"] = round(time.monotonic() - t, 1)
                        out["t_claims"] = time.strftime("%H:%M:%S")
                        out["claims_epoch"] = time.time()
                        _tk = os.sysconf("SC_CLK_TCK")
                        out["cpu_at_claims"] = {"wall_s": round(time.monotonic() - c0[0], 1), "server_s": round((loadgen.proc_cpu_ticks(srv.pid) - c0[1]) / _tk, 1),
                                                "pg_s": round((loadgen.pg_cpu_ticks(PG_DB) - c0[2]) / _tk, 1), "refresh_jobs_held_then": q_refresh}
                    if queued == 0 and "queued0_s" not in out:
                        out["queued0_s"] = round(time.monotonic() - t, 1)
                        out["t_queued0"] = time.strftime("%H:%M:%S")
                        out["leased_at_queued0"] = leased
                    if os.environ.get("KO_LOAD_STOP_AT_CLAIMS") and "claims_s" in out:  # spec 0169: a control row with the pack refresh held for an hour: done when every ingest and Remember job is
                        out["idle"] = True
                        out["idle_s"] = None
                        out["stopped_at_claims"] = True
                        return out
                    if queued == 0 and leased == 0:
                        out["idle"] = True
                        out["idle_s"] = round(time.monotonic() - t, 1)
                        out["t_idle"] = time.strftime("%H:%M:%S")
                        out["idle_epoch"] = time.time()
                        return out
                await asyncio.sleep(1)
            return out

        def second_env() -> dict:
            e2 = dict(env)
            e2.update(KO_BIND=f"127.0.0.1:{API2_PORT}", KO_PUBLIC_URL=f"http://127.0.0.1:{API2_PORT}")
            if os.environ.get("KO_SECOND_INDEX_DIR"):  # spec 0177: the text index takes a lock; a second process needs its own directory
                os.makedirs(os.environ["KO_SECOND_INDEX_DIR"], exist_ok=True)
                e2["KO_INDEX_DIR"] = os.environ["KO_SECOND_INDEX_DIR"]
            return e2

        async def second_server(on: bool) -> dict:
            if not on:
                out = {"stopped": bool(srv2)}
                if srv2:
                    t = time.monotonic()
                    srv2[0].send_signal(signal.SIGTERM)
                    try:
                        await asyncio.to_thread(srv2[0].wait, 120)
                    except Exception:  # noqa: BLE001
                        srv2[0].kill()
                    out["stop_s"] = round(time.monotonic() - t, 1)
                    srv2.clear()
                    w.api2 = None
                    for pr in w.people:  # everybody back on the first process
                        pr.client = w.api
                return out
            s2 = Srv(binary, second_env(), data, f"{LOGS}/{label}.server2.log")
            t0 = time.monotonic()
            s2.start()
            srv2.append(s2)
            api2 = loadgen.aio.Client("127.0.0.1", API2_PORT, limit=max(l.get("clients", 1) for l in plan["levels"]) + 320)
            for _ in range(240):
                try:
                    r = await api2.request("GET", "/healthz", timeout=3)
                    if r.status == 200:
                        w.api2 = api2
                        return {"started": True, "healthz_s": round(time.monotonic() - t0, 2), "pid2": s2.pid,
                                "rss_mb": round(loadgen.proc_rss_mb(s2.pid), 1)}
                except Exception:  # noqa: BLE001
                    pass
                await asyncio.sleep(0.5)
            return {"started": False}

        async def branch_ops(lv: dict) -> dict:
            """Times an ontology proposal (makes a branch), the branch list, the diff and the merge, as admin
            (spec 0122: diff and merge at size). The stub proposes the same type every time, so only the first
            proposal changes the ontology; the later ones show the cost of the operations on an unchanged diff."""
            out: dict = {"seed": total_seeded, "rounds": []}
            for i in range(lv.get("rounds", 1)):
                rd: dict = {}
                t = time.monotonic()
                r = await w.admin.req("POST", "/v1/ontology/proposals", {"transcript": f"We deal with companies {i}.", "slug": f"b{w.run}x{i}"}, timeout=600)
                rd["propose_s"], rd["propose_status"] = round(time.monotonic() - t, 2), r.status
                if r.status >= 300:
                    rd["body"] = r.text()[:200]
                    out["rounds"].append(rd)
                    continue
                br = r.json().get("branch")
                t = time.monotonic()
                r = await w.admin.req("GET", "/v1/branches", timeout=600)
                rd["list_branches_s"], rd["list_branches_status"] = round(time.monotonic() - t, 2), r.status
                t = time.monotonic()
                r = await w.admin.req("GET", f"/v1/branches/{br}/diff", timeout=600)
                rd["diff_s"], rd["diff_status"] = round(time.monotonic() - t, 2), r.status
                t = time.monotonic()
                r = await w.admin.req("POST", f"/v1/branches/{br}/merge", {}, timeout=600)
                rd["merge_s"], rd["merge_status"] = round(time.monotonic() - t, 2), r.status
                if r.status >= 300:
                    rd["merge_body"] = r.text()[:200]
                out["rounds"].append(rd)
            return out

        async def ask_delay(lv: dict) -> dict:
            """Spec 0166: an ask while the pack refresh is held (ADR 0018). A person saves a fact about a company the tenant already has a pack for, then asks for it at once and every
            half second; the record says when the answer first has the new claim, whether a `PackRefresh` was still queued then, the answer's citations, and the same ask after the refresh."""
            import secrets as _sec
            who = w.people[0]
            cases = []
            for n in range(lv.get("cases", 3)):
                tok = "adly" + _sec.token_hex(4)
                item = loadgen.ITEMS[5 + 7 * n]
                case: dict = {"tok": tok, "item": item}
                r = await who.req("POST", "/v1/threads", {"title": "ask-delay"})
                thread = r.json()["id"]
                msg = f"FACT Marker {tok} was recorded by the {item} team at the {loadgen.SITES[n % 6]}."
                r = await who.req("POST", f"/v1/threads/{thread}/ask", {"message": msg}, timeout=120)
                cap = next((d for nme, d in loadgen.sse_events(r.text()) if nme == "capture"), None)
                if not cap:
                    case["error"] = "no capture"
                    cases.append(case)
                    continue
                r = await who.req("POST", f"/v1/captures/{cap['id']}/save", {"confidential": False}, timeout=120)
                t_save = time.time()
                case["save_status"], case["save_work"] = r.status, (r.json().get("work") if r.status == 200 else None)
                q = f"Which team recorded Marker {tok}?"

                async def one():
                    t1 = time.time()
                    r_ = await who.req("POST", "/v1/ask", {"question": q}, timeout=120)
                    evs = loadgen.sse_events(r_.text())
                    ans = next((d for nme, d in evs if nme == "answer"), None)
                    un = next((d for nme, d in evs if nme == "unanswered"), None)
                    txt = json.dumps(ans) if ans else ""
                    held = loadgen.psql_scalar(PG_URL, "select count(*) from jobs where state = 'queued' and payload::text like '{\"PackRefresh\"%'")
                    other = loadgen.psql_scalar(PG_URL, "select count(*) from jobs where payload::text not like '{\"PackRefresh\"%'")
                    return {"at_s": round(t1 - t_save, 2), "took_s": round(time.time() - t1, 2), "has_claim": tok in txt, "answered": bool(ans), "unanswered": bool(un),
                            "pack_refresh_queued": held, "other_jobs": other, "answer": txt[:1400] if tok in txt else None}
                first = await one()
                case["first_ask"] = first
                found = first if first["has_claim"] else None
                polls = 0
                while not found and time.time() - t_save < 120:
                    await asyncio.sleep(0.5)
                    polls += 1
                    res = await one()
                    if res["has_claim"]:
                        found = res
                case["first_with_claim"] = found
                case["polls"] = polls
                # the refresh: wait until no PackRefresh is left, then ask again
                t_w = time.time()
                while time.time() - t_w < 120:
                    left = loadgen.psql_scalar(PG_URL, "select count(*) from jobs where payload::text like '{\"PackRefresh\"%'")
                    if left == "0":
                        break
                    await asyncio.sleep(1)
                case["refresh_done_after_save_s"] = round(time.time() - t_save, 1)
                case["after_refresh"] = await one()
                cases.append(case)
            return {"cases": cases}

        async def sql_level(lv: dict) -> dict:
            """Timed statements through psql (for EXPLAIN of the store's own queries at the size reached);
            `{tenant}` is replaced by the tenant id; the output is cut to `keep` characters."""
            tid = psql_one(PG_URL, "select id from tenants limit 1")
            subj = {}  # spec 0133: `{subject}` and `{subject_top}` (a Claim's `subject` value: an arbitrary one, the most claimed one), picked outside the timing
            if any("{subject" in st["sql"] for st in lv["statements"]):
                base = f"select props->>'subject' from node_text where tenant = '{tid}'::uuid and props ? 'subject' "
                subj["{subject}"] = psql_one(PG_URL, base + "limit 1")
                subj["{subject_top}"] = psql_one(PG_URL, base + "group by 1 order by count(*) desc limit 1")
            if any("{lines}" in st["sql"] for st in lv["statements"]):  # spec 0151: the lineage of `main` (the server's $3 and $4) as array literals
                subj["{lines}"] = psql_one(PG_URL, f"select lin_lines::text from branches where tenant = '{tid}'::uuid and name = 'main'")
                subj["{maxs}"] = psql_one(PG_URL, f"select lin_max::text from branches where tenant = '{tid}'::uuid and name = 'main'")
            res = []
            for st in lv["statements"]:
                q = st["sql"].replace("{tenant_simple}", (tid or "").replace("-", "")).replace("{tenant}", tid)
                for k_, v_ in subj.items():
                    q = q.replace(k_, v_ or "")
                t = time.monotonic()
                p = subprocess.run(["psql", PG_URL, "-tAc", q], capture_output=True, text=True, timeout=lv.get("timeout", 600))
                res.append({"name": st.get("name"), "secs": round(time.monotonic() - t, 3), "out": (p.stdout + p.stderr)[-lv.get("keep", 1800):]})
            return {"seed": total_seeded, "results": res}

        async def restart(lv: dict) -> dict:
            """Stops the server (SIGTERM, as an orchestrator would), starts it on the same data and
            times: the first healthz, the first search and the first ask as a signed-in person."""
            rss_before = round(loadgen.proc_rss_mb(srv.pid), 1)
            w.api.idle.clear()
            t = time.monotonic()
            srv.send_signal(signal.SIGTERM)
            try:
                await asyncio.to_thread(srv.wait, 120)
                graceful = True
            except Exception:  # noqa: BLE001
                srv.kill()
                graceful = False
            stop_s = time.monotonic() - t
            await asyncio.sleep(lv.get("pause", 1))
            t0 = time.monotonic()
            srv.start()
            w.pid = srv.pid
            t_health = None
            for _ in range(2400):
                try:
                    r = await w.api.request("GET", "/healthz", timeout=3)
                    if r.status == 200:
                        t_health = time.monotonic() - t0
                        break
                except Exception:  # noqa: BLE001
                    pass
                await asyncio.sleep(0.25)
            out = {"stop_s": round(stop_s, 1), "graceful": graceful, "rss_before_mb": rss_before,
                   "seed": total_seeded, "healthz_s": round(t_health, 2) if t_health is not None else None}
            if t_health is None:
                return out
            # people hold cookie sessions in Postgres: they survive; the stub issuer is unchanged
            who = w.people[0]
            for name, method, path, body in (("first_search", "GET", f"/v1/search?q={loadgen.ITEMS[3]}&limit=20", None),
                                             ("first_ask", "POST", "/v1/ask", {"question": f"Where is {loadgen.ITEMS[7]} stored?"}),
                                             ("second_search", "GET", f"/v1/search?q={loadgen.ITEMS[9]}&limit=20", None)):
                t1 = time.monotonic()
                try:
                    r = await who.req(method, path, body, timeout=300) if body is not None else await who.req(method, path, timeout=300)
                    out[name + "_s"] = round(time.monotonic() - t1, 2)
                    out[name + "_status"] = r.status
                except Exception as e:  # noqa: BLE001
                    out[name + "_s"] = round(time.monotonic() - t1, 2)
                    out[name + "_error"] = type(e).__name__
            out["since_start_to_first_answer_s"] = round(time.monotonic() - t0, 2)
            out["rss_after_mb"] = round(loadgen.proc_rss_mb(srv.pid), 1)
            out["loadavg"] = os.getloadavg()[0]
            return out

        async def run_one_level(lv):
            nonlocal off
            await w.stub.request("POST", "/_config", {"latency": lv.get("latency", 0)})
            before = len(w.acked)
            prof = None
            if lv.get("profile"):
                prof = subprocess.Popen([sys.executable, "-I", os.path.join(HERE, "prof.py"), str(srv.pid), str(lv["profile"])],
                                        stdout=subprocess.PIPE, text=True)
            split = bool(lv.get("split")) and srv2 and w.api2 is not None
            if split:  # every second person talks to the second process (cookie sessions are in Postgres)
                for i, pr in enumerate(w.people):
                    if i % 2 == 1:
                        pr.client = w.api2
            cpu_a = (cpu_s(), loadgen.proc_cpu_ticks(srv2[0].pid) / os.sysconf("SC_CLK_TCK") if srv2 else None)
            pausefile = os.environ.get("KO_LOAD_PAUSE_FILE")  # spec 0153: the prototype worker takes no job while this file exists (`"pause": true` on a level)
            if lv.get("pause") and pausefile:
                open(pausefile, "w").close()
            sec_task = None
            if lv.get("second_at") is not None:  # spec 0177: a second server process starts (and runs `migrate`) this many seconds into the level
                async def _second_later(t=float(lv["second_at"])):
                    await asyncio.sleep(t)
                    t_start = time.time()
                    r = await second_server(True)
                    r["t_start_epoch"] = t_start
                    return r
                sec_task = asyncio.create_task(_second_later())
            rec = await loadgen.run_level(w, lv["workload"], lv["clients"], lv.get("secs", 25), lv.get("warm", 5), pre=lv.get("pre", 0), pairs=lv.get("pairs", 0), pair_gap=lv.get("pair_gap", 6.0))
            if sec_task:
                rec["second_start"] = await sec_task
            rec["t_load_end"] = time.strftime("%H:%M:%S")  # spec 0151
            rec["t_load_end_epoch"] = time.time()  # spec 0169
            w.t_load_end = rec["t_load_end_epoch"]  # spec 0171: a later "settle" level can wait until a number of seconds after the load
            with open(out_path + ".acks.jsonl", "a") as _af:  # spec 0169: every acknowledged save of the level (token, capture id, epoch time)
                for _a in w.acked[before:]:
                    _af.write(json.dumps({k: _a.get(k) for k in ("kind", "tok", "cid", "t", "conf")}) + "\n")
            rec["model_latency_s"] = lv.get("latency", 0)
            if srv2:
                rec["cpu_s_delta"] = {"server1": round(cpu_s() - cpu_a[0], 1), "server2": round(loadgen.proc_cpu_ticks(srv2[0].pid) / os.sysconf("SC_CLK_TCK") - (cpu_a[1] or 0.0), 1)}
                rec["rss2_mb"] = round(loadgen.proc_rss_mb(srv2[0].pid), 1)
            rec["split"] = split
            if prof:
                rec["profile"] = (await asyncio.to_thread(prof.communicate, None, 120))[0]
            lc, off = log_counts(logp, off)
            rec["log"] = lc
            rec["event"] = "level"
            rec["seed"] = total_seeded
            rec["jobs_after_load"] = pg_jobs()
            if lv.get("pause") and pausefile:  # the backlog is counted first, then the worker is let go
                rec["backlog_by_kind"] = loadgen.psql_scalar(PG_URL, "select string_agg(k || '=' || n, ',') from (select split_part(payload::text, '\"', 2) k, count(*) n from jobs group by 1 order by 1) t")
                rec["t_unpause"] = time.strftime("%H:%M:%S")
                os.remove(pausefile)
            if lv.get("no_wait"):  # for restart-under-load tests: the level ends with its jobs still queued
                emit(rec)
                await w.stub.request("POST", "/_config", {"latency": 0})
                return
            if len(w.acked) > before:
                dprof = None
                if lv.get("profile_drain"):  # spec 0124: stack samples of the server while the worker drains the queue
                    dprof = subprocess.Popen([sys.executable, "-I", os.path.join(HERE, "prof.py"), str(srv.pid), str(lv["profile_drain"])],
                                             stdout=subprocess.PIPE, text=True)
                _d0 = (time.monotonic(), loadgen.proc_cpu_ticks(srv.pid), loadgen.pg_cpu_ticks(PG_DB))
                rec["queue_wait"] = await wait_idle(lv.get("drain", 600))
                _tk = os.sysconf("SC_CLK_TCK")  # spec 0153: CPU of the server and of Postgres (its backends and writers) over the drain alone
                rec["drain_cpu"] = {"wall_s": round(time.monotonic() - _d0[0], 1), "server_s": round((loadgen.proc_cpu_ticks(srv.pid) - _d0[1]) / _tk, 1),
                                    "pg_s": round((loadgen.pg_cpu_ticks(PG_DB) - _d0[2]) / _tk, 1)}
                if lv.get("pairs"):
                    rec["pair_readout"] = pair_readout(rec.get("pairs", {}).get("pairs", []))
                if dprof:
                    rec["profile_drain"] = (await asyncio.to_thread(dprof.communicate, None, 180))[0]
                rec["ack_to_readable"] = await w.probe.finish(60)
                rec["jobs_after_wait"] = pg_jobs()
                rec["visible"] = await loadgen.wait_visible(w, timeout=30)
                rec["verify"] = await loadgen.verify(w)
                lc2, off = log_counts(logp, off)
                rec["log_after"] = lc2
            emit(rec)
            await w.stub.request("POST", "/_config", {"latency": 0})

        await grow(plan["seed"], plan.get("seed_concurrency", 8))
        await loadgen.collect_ids(w)
        for lv in plan["levels"]:
            if free_gb() < MIN_FREE_GB:
                emit({"event": "stopped_low_disk", "free_gb": round(free_gb(), 1)})
                break
            kind = lv["workload"]
            try:
                if kind == "seed":  # grow the workspace to lv["to"] records (or until lv["budget_s"] is spent)
                    await grow(lv["to"], lv.get("concurrency", 8), lv.get("mode", "chat"), lv.get("every", 0), lv.get("budget_s"))
                    await loadgen.collect_ids(w)
                elif kind == "snapshot":
                    emit({"event": "snapshot", "seed": total_seeded, "rss_mb": round(loadgen.proc_rss_mb(srv.pid), 1),
                          "loadavg": os.getloadavg()[0], "free_gb": round(free_gb(), 1), "cpu_s": cpu_s(),
                          "jobs": pg_jobs(), **(garage.stats() if garage else {}), **(garage.deep() if garage and lv.get("deep") else {}),
                          **(db_stats(counts=bool(lv.get("deep"))) if plan["kind"] == "pgstore" else {}),
                          "rss2_mb": round(loadgen.proc_rss_mb(srv2[0].pid), 1) if srv2 else None})
                elif kind == "s3mark":
                    marks["s3"] = len(garage.log_lines())
                elif kind == "s3since":
                    emit({"event": "s3since", "label": lv.get("label"), "seed": total_seeded, **garage.since(marks.get("s3", 0))})
                elif kind == "verify":  # wait for the queue, read every acknowledged write back, check the ledger route
                    q = await wait_idle(lv.get("drain", 900))
                    v = await loadgen.verify(w)
                    lc, off = log_counts(logp, off)
                    emit({"event": "verify", "queue_wait": q, "verify": v, "log": lc, "jobs": pg_jobs(),
                          "ledger": await loadgen.ledger_check(w)})
                elif kind == "restart":
                    emit({"event": "restart", **(await restart(lv))})
                elif kind == "settle":  # spec 0124: wait until requests the clients dropped have finished, report the idle transaction rate
                    xq = "select xact_commit + xact_rollback from pg_stat_database where datname = current_database()"
                    await asyncio.sleep(max(0.0, lv.get("secs", 30) - 10))
                    if lv.get("after_load_s") and getattr(w, "t_load_end", None):  # spec 0171: until this many seconds after the writers stopped
                        await asyncio.sleep(max(0.0, w.t_load_end + lv["after_load_s"] - 10 - time.time()))
                    a0, t0 = loadgen.psql_scalar(PG_URL, xq), time.monotonic()
                    await asyncio.sleep(10)
                    a1 = loadgen.psql_scalar(PG_URL, xq)
                    rate = round((int(a1) - int(a0)) / (time.monotonic() - t0), 1) if a0 and a1 and a0.isdigit() and a1.isdigit() else None
                    emit({"event": "settle", "seed": total_seeded, "idle_xacts_per_s": rate, "loadavg": os.getloadavg()[0], "jobs": pg_jobs(),
                          "rss_mb": round(loadgen.proc_rss_mb(srv.pid), 1)})
                elif kind == "second_server":
                    emit({"event": "second_server", "on": lv.get("on", True), **(await second_server(lv.get("on", True)))})
                elif kind == "branch_ops":
                    emit({"event": "branch_ops", **(await branch_ops(lv))})
                elif kind == "sql":
                    emit({"event": "sql", "label": lv.get("label"), **(await sql_level(lv))})
                elif kind == "ask_delay":  # spec 0166
                    emit({"event": "ask_delay", **(await ask_delay(lv))})
                else:
                    await run_one_level(lv)
            except asyncio.CancelledError:
                raise
            except Exception as e:  # noqa: BLE001  (one failing level must not end a long session)
                emit({"event": "level_error", "workload": kind, "error": f"{type(e).__name__}: {str(e)[:300]}"})
        emit({"event": "ledger", **(await loadgen.ledger_check(w))})
        emit({"event": "end", "rss_mb": round(loadgen.proc_rss_mb(srv.pid), 1),
              "data_mb": round(int(sh("du", "-sm", data).stdout.split()[0]), 1), **(garage.stats() if garage else {})})
    finally:
        for p in (*srv2, srv, stub):
            try:
                p.send_signal(signal.SIGTERM)
                p.wait(timeout=15)
            except Exception:  # noqa: BLE001
                p.kill()
        if not plan.get("keep_data"):  # keep_data: the harness died or a guard fired; clean up by hand (or `attach`)
            if garage:
                garage.stop()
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
