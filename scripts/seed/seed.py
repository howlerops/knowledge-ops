#!/usr/bin/env python3
"""Seeds a running ko-server with a fictional B2B SaaS company, Acme Inc. (spec 0184).

Python 3 standard library only. Everything goes through the server's public HTTP API with one
bearer token (the dev token), read only from the environment variable KO_SEED_TOKEN. The token
is never printed, logged or written to a file. The content is under scripts/seed/acme/.

    KO_SEED_TOKEN=... python3 scripts/seed/seed.py --url http://127.0.0.1:8080
    python3 scripts/seed/seed.py --dry-run                     # what would be sent, no server needed
    KO_SEED_TOKEN=... python3 scripts/seed/seed.py --url ... --sample          # the small real-model part
    KO_SEED_TOKEN=... python3 scripts/seed/seed.py --url ... --only saves --limit 10

Groups, in the order they run: people, ontology, files, saves, threads, questions, interviews,
memories, resolve, report. See docs/SEED.md for what each creates, what it costs and what could
not be seeded through the API.

Safe to run twice: what was created is recorded in a state file (--state, by default under the
system temp directory, never in the repository) and, where the API allows, recognised on the
server too (an upload of the same bytes to the same place is a duplicate; users and groups
answer 409; threads, interviews, memories and branches are found by title, topic, text or name).
"""

from __future__ import annotations

import argparse
import hashlib
import http.client
import json
import os
import re
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from contextlib import contextmanager
from pathlib import Path

HERE = Path(__file__).resolve().parent
DATA = HERE / "acme"
REPO = HERE.parent.parent

GROUPS = ["people", "ontology", "files", "saves", "threads", "questions", "interviews", "memories", "resolve", "report"]
MODEL_GROUPS = {"ontology", "files", "saves", "threads", "questions", "interviews"}
RETRY_STATUS = {409, 429, 500, 502, 503, 504}
RETRY_STREAM_CODES = {"unavailable", "busy", "rate_limited", "timeout", "internal", "model_unavailable", "overloaded"}
SCIM_TYPE = "application/scim+json"
FACT_PREFIX = "FACT "
LOOPBACK = {"127.0.0.1", "localhost", "::1"}


# ------------------------------------------------------------------------------ output

T0 = time.monotonic()


def log(msg: str) -> None:
    print(f"[{time.monotonic() - T0:7.1f}s] {msg}", flush=True)


def short(text: str, n: int = 90) -> str:
    text = " ".join(text.split())
    return text if len(text) <= n else text[: n - 1] + "…"


def sha(*parts: object) -> str:
    h = hashlib.sha1()
    for p in parts:
        h.update(p if isinstance(p, bytes) else str(p).encode())
        h.update(b"\0")
    return h.hexdigest()[:16]


# ------------------------------------------------------------------------------ stats and state


class Stats:
    def __init__(self) -> None:
        self.requests = 0
        self.retries = 0
        self.failures = 0  # requests that failed for good
        self.created: dict[str, int] = {}
        self.existing: dict[str, int] = {}
        self.failed: dict[str, int] = {}
        self.notes: list[str] = []
        self.errors: list[str] = []

    def made(self, kind: str, n: int = 1) -> None:
        self.created[kind] = self.created.get(kind, 0) + n

    def had(self, kind: str, n: int = 1) -> None:
        self.existing[kind] = self.existing.get(kind, 0) + n

    def fail(self, kind: str, why: str) -> None:
        self.failed[kind] = self.failed.get(kind, 0) + 1
        if len(self.errors) < 40:
            self.errors.append(f"{kind}: {short(why, 200)}")

    def note(self, msg: str) -> None:
        if msg not in self.notes:
            self.notes.append(msg)
        log(f"note: {msg}")


class State:
    """What this script created, kept in a JSON file outside the repository."""

    def __init__(self, path: Path | None) -> None:
        self.path = path
        self.data: dict = {"version": 1, "done": {}, "memory_restore": False}
        if path is not None and path.exists():
            try:
                self.data = json.loads(path.read_text())
                self.data.setdefault("done", {})
            except (OSError, ValueError):
                log(f"state file {path} is not readable; starting without it")

    def get(self, key: str):
        return self.data["done"].get(key)

    def put(self, key: str, value) -> None:
        self.data["done"][key] = value
        self.flush()

    def flush(self) -> None:
        if self.path is None:
            return
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text(json.dumps(self.data, indent=0))
        os.replace(tmp, self.path)


# ------------------------------------------------------------------------------ http


class Pacer:
    """At most `rate` paced requests a second (each save costs model calls on the server)."""

    def __init__(self, rate: float) -> None:
        self.gap = 1.0 / rate if rate > 0 else 0.0
        self.last = 0.0

    def wait(self) -> None:
        now = time.monotonic()
        due = self.last + self.gap
        if now < due:
            time.sleep(due - now)
        self.last = time.monotonic()


def sse_events(text: str) -> list[tuple[str, dict]]:
    out = []
    for block in re.split(r"\r?\n\r?\n", text):
        name, data = "message", []
        for line in block.splitlines():
            if line.startswith("event:"):
                name = line[6:].strip()
            elif line.startswith("data:"):
                data.append(line[5:].lstrip())
        if data:
            try:
                out.append((name, json.loads("\n".join(data))))
            except ValueError:
                out.append((name, {"raw": "\n".join(data)}))
    return out


class Client:
    def __init__(self, url: str, token: str | None, stats: Stats, dry: bool, verbose: bool) -> None:
        self.base = url.rstrip("/")
        self.token = token
        self.stats = stats
        self.dry = dry
        self.verbose = verbose
        host = urllib.parse.urlparse(self.base).hostname or ""
        handlers = [urllib.request.ProxyHandler({})] if host in LOOPBACK else []
        self.opener = urllib.request.build_opener(*handlers)
        self.dry_n = 0

    # one attempt; returns (status, body bytes, headers)
    def _once(self, method: str, path: str, data: bytes | None, headers: dict, timeout: float):
        req = urllib.request.Request(self.base + path, data=data, method=method, headers=headers)
        try:
            with self.opener.open(req, timeout=timeout) as r:
                return r.status, r.read(), r.headers
        except urllib.error.HTTPError as e:
            try:
                body = e.read()
            except Exception:  # noqa: BLE001
                body = b""
            return e.code, body, e.headers
        except (urllib.error.URLError, http.client.HTTPException, TimeoutError, ConnectionError, OSError) as e:
            return 0, str(e).encode(), {}

    def request(self, method: str, path: str, body=None, *, raw: bytes | None = None, ctype: str | None = None,
                token: str | None = None, retry409: bool = True, timeout: float = 600.0, kind: str = "",
                tries: int = 6, ok=(200, 201, 202, 204), dry_status: int = 200):
        """Sends one request with retries on 409/429/5xx and network errors. Returns (status, parsed body)."""
        if self.dry:
            self.dry_n += 1
            self.stats.requests += 1
            what = short(json.dumps(body)) if body is not None else (f"<{len(raw)} bytes>" if raw else "")
            print(f"  DRY {method} {path} {what}", flush=True)
            return dry_status, {"id": f"dry-{self.dry_n}", "status": "dry", "token": "dry", "branch": "ontology/dry"}
        headers = {"X-Requested-With": "ko", "Accept": "application/json"}
        tok = token if token is not None else self.token
        if tok:
            headers["Authorization"] = f"Bearer {tok}"
        if raw is not None:
            data = raw
            headers["Content-Type"] = ctype or "application/octet-stream"
        elif body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = ctype or "application/json"
        else:
            data = None
        delay = 1.0
        status, payload, hdrs = 0, b"", {}
        for attempt in range(tries):
            self.stats.requests += 1
            status, payload, hdrs = self._once(method, path, data, headers, timeout)
            retryable = status == 0 or (status in RETRY_STATUS and not (status == 409 and not retry409))
            if status in ok or not retryable or attempt == tries - 1:
                break
            self.stats.retries += 1
            wait = delay
            try:
                wait = max(wait, min(float(hdrs.get("Retry-After", 0)), 60.0))
            except (TypeError, ValueError):
                pass
            log(f"retry {method} {path.split('?')[0]} after {status or 'network error'} in {wait:.0f}s")
            time.sleep(wait)
            delay = min(delay * 2, 30.0)
        parsed: object = None
        if payload:
            try:
                parsed = json.loads(payload)
            except ValueError:
                parsed = payload.decode("utf-8", "replace")
        if status not in ok:
            self.stats.failures += 1
            msg = parsed.get("error") if isinstance(parsed, dict) else parsed
            code = parsed.get("code") if isinstance(parsed, dict) else ""
            self.stats.errors.append(f"{kind or method} {path.split('?')[0]} -> HTTP {status} {code} {short(str(msg), 160)}")
            del self.stats.errors[40:]
        return status, parsed

    def stream(self, path: str, body: dict, kind: str):
        """POST that answers with server-sent events. Returns (status, [(event, data)]); retries a stream that ends in a transient error."""
        if self.dry:
            self.dry_n += 1
            self.stats.requests += 1
            print(f"  DRY POST {path} {short(json.dumps(body))}", flush=True)
            n = self.dry_n
            return 200, [("answer", {"text": "dry", "citations": [{"claim": f"dry-claim-{n}"}]}),
                         ("turn", {"id": f"dry-turn-{n}"}), ("capture", {"id": f"dry-cap-{n}"})]
        events: list[tuple[str, dict]] = []
        status = 0
        for attempt in range(4):
            status, parsed = self.request("POST", path, body, kind=kind, timeout=600.0, ok=(200,))
            if status != 200:
                return status, []
            events = sse_events(parsed if isinstance(parsed, str) else json.dumps(parsed))
            err = next((d for n, d in events if n == "error"), None)
            if err and str(err.get("code", "")) in RETRY_STREAM_CODES and attempt < 3:
                self.stats.retries += 1
                log(f"retry {path.split('?')[0]} after stream error {err.get('code')}")
                time.sleep(2.0 * (attempt + 1))
                continue
            break
        return status, events


# ------------------------------------------------------------------------------ data


def read_json(name: str):
    return json.loads((DATA / name).read_text())


def parse_saves() -> list[dict]:
    """saves.md: `## title` starts a thread, `- [tags] text` is one save."""
    out, title = [], None
    for line in (DATA / "saves.md").read_text().splitlines():
        if line.startswith("## "):
            title = line[3:].strip()
        elif line.startswith("- ") and title:
            text, tags = line[2:].strip(), set()
            m = re.match(r"\[([a-z, ]+)\]\s*(.*)$", text)
            if m:
                tags = {t.strip() for t in m.group(1).split(",")}
                text = m.group(2)
            out.append({"thread": title, "text": text, "sample": "sample" in tags, "confidential": "confidential" in tags})
    return out


def multipart(fields: dict[str, str], name: str, content: bytes, mime: str) -> tuple[bytes, str]:
    boundary = "----acmeseed" + uuid.uuid4().hex
    parts = []
    for k, v in fields.items():
        parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode())
    parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="{name}"\r\n'
                 f"Content-Type: {mime}\r\n\r\n".encode() + content + b"\r\n")
    parts.append(f"--{boundary}--\r\n".encode())
    return b"".join(parts), f"multipart/form-data; boundary={boundary}"


# ------------------------------------------------------------------------------ the run


class Run:
    def __init__(self, args, client: Client, state: State, stats: Stats) -> None:
        self.a, self.c, self.s, self.st = args, client, state, stats
        self.pacer = Pacer(0.0 if args.dry_run else args.rate)
        self.group_ids: dict[str, str] = {}  # team name -> team id (SCIM group id)
        self.person_ids: dict[str, str] = {}  # display name -> person id found through /v1/people
        self._teams: dict[str, str] | None = None
        self.prefix = FACT_PREFIX if args.fact_prefix else ""
        self._load_groups_from_state()

    # -- helpers
    def limited(self, items: list) -> list:
        return items[: self.a.limit] if self.a.limit else items

    def wait_idle(self, why: str, timeout: float = 600.0, stable: float = 12.0) -> None:
        """Waits until the server's queue has nothing unfinished (jobs held back for a later time are given `stable` seconds)."""
        if self.c.dry:
            return
        t0, last, same_since = time.monotonic(), None, time.monotonic()
        while time.monotonic() - t0 < timeout:
            status, body = self.c.request("GET", "/v1/admin/queue", kind="queue", tries=2)
            if status != 200 or not isinstance(body, dict):
                self.st.note("the queue status is not readable with this token; not waiting for the server's jobs")
                return
            n = int(body.get("unfinished", 0))
            if n == 0:
                log(f"queue idle after {why} ({time.monotonic() - t0:.0f}s)")
                if int(body.get("dead", 0)):
                    self.st.note(f"{body.get('dead')} dead job(s) in the queue ({body.get('dead_kinds')})")
                return
            if n != last:
                last, same_since = n, time.monotonic()
            elif time.monotonic() - same_since > stable:
                log(f"queue still holds {n} job(s) that are not moving (probably held back until later); going on")
                return
            time.sleep(2.0)
        self.st.note(f"the queue did not become idle within {timeout:.0f}s after {why}")

    @contextmanager
    def memory_paused(self):
        """Personal memory makes a model call per chat turn and would fill the Memory screen with
        chatter; it is switched off while the model groups run and put back as it was."""
        if self.c.dry:
            yield
            return
        status, body = self.c.request("GET", "/v1/memory/settings", kind="memory", tries=2)
        was = bool(body.get("enabled")) if status == 200 and isinstance(body, dict) else None
        if was:
            self.c.request("PUT", "/v1/memory/settings", {"enabled": False}, kind="memory")
            self.s.data["memory_restore"] = True
            self.s.flush()
            log("personal memory switched off while seeding (restored at the end)")
        try:
            yield
        finally:
            if was:
                self.c.request("PUT", "/v1/memory/settings", {"enabled": True}, kind="memory")
                self.s.data["memory_restore"] = False
                self.s.flush()
                log("personal memory switched on again")

    def ensure_thread(self, title: str) -> str | None:
        key = f"thread:{title}"
        got = self.s.get(key)
        if got:
            return got
        if not self.c.dry:
            status, body = self.c.request("GET", "/v1/threads", kind="thread", tries=2)
            if status == 200 and isinstance(body, dict):
                for t in body.get("threads", []):
                    if t.get("title") == title and t.get("role") == "owner":
                        self.s.put(key, t["id"])
                        return t["id"]
        status, body = self.c.request("POST", "/v1/threads", {"title": title}, kind="thread", dry_status=201)
        if status != 201 and not self.c.dry:
            self.st.fail("thread", f"create '{title}' -> {status}")
            return None
        tid = body["id"]
        self.s.put(key, tid)
        self.st.made("threads")
        return tid

    def server_turn_list(self, tid: str) -> list[str]:
        status, body = self.c.request("GET", f"/v1/threads/{tid}", kind="thread", tries=2)
        if status == 200 and isinstance(body, dict):
            return [t.get("message", "") for t in body.get("turns", []) if not t.get("hidden")]
        return []

    def server_turns(self, tid: str) -> set[str]:
        """Messages already in a thread on the server (to recognise saves when the state file is gone)."""
        status, body = self.c.request("GET", f"/v1/threads/{tid}", kind="thread", tries=2)
        if status == 200 and isinstance(body, dict):
            return {t.get("message", "") for t in body.get("turns", []) if not t.get("hidden")}
        return set()

    # -- people (SCIM)
    def people(self) -> None:
        data = read_json("people.json")["people"]
        teams: dict[str, list[str]] = {}
        for p in data:
            teams.setdefault(p["team"], []).append(p["name"])
        have_state = all(self.s.get(f"person:{p['email']}") for p in data) and all(self.s.get(f"group:{t}") for t in teams)
        if have_state:
            for t in teams:
                self.group_ids[t] = self.s.get(f"group:{t}")
            self.st.had("people", len(data))
            self.st.had("teams", len(teams))
            return
        status, body = self.c.request("GET", "/v1/settings/scim", kind="scim", tries=2)
        if self.c.dry:
            body = {"configured": False}
        if status in (501, 404) or (status == 200 and not isinstance(body, dict)):
            self.st.note("people and teams not created: the server has no sign-in configured, so it has no SCIM")
            return
        if status != 200:
            self.st.note(f"people and teams not created: GET /v1/settings/scim answered {status} (the token needs an admin)")
            return
        if body.get("configured") and not self.a.scim_rotate and not self.c.dry:
            self.st.note("people and teams not created: this tenant already has a SCIM token, and replacing it would "
                         "break the identity provider that uses it (use --scim-rotate to do it anyway)")
            self._load_groups_from_state()
            return
        status, body = self.c.request("PUT", "/v1/settings/scim/token", None, kind="scim")
        scim_token = body.get("token") if isinstance(body, dict) else None
        if status != 200 or not scim_token:
            self.st.note(f"people and teams not created: could not issue a SCIM token ({status})")
            return
        try:
            ids: dict[str, str] = {}
            for p in data:
                key = f"person:{p['email']}"
                pid = self.s.get(key)
                if pid:
                    ids[p["name"]] = pid
                    self.st.had("people")
                    continue
                st, b = self.c.request("POST", "/scim/v2/Users", {
                    "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                    "userName": p["email"], "displayName": p["name"], "active": True,
                    "externalId": "acme-seed:" + p["email"],
                }, ctype=SCIM_TYPE, token=scim_token, retry409=False, kind="person", ok=(200, 201, 409), dry_status=201)
                if st == 409:
                    pid = self._scim_find("Users", f'userName eq "{p["email"]}"', scim_token)
                    self.st.had("people")
                elif st == 201 and isinstance(b, dict):
                    pid = b["id"]
                    self.st.made("people")
                else:
                    self.st.fail("person", f"{p['email']} -> {st}")
                    continue
                if pid:
                    ids[p["name"]] = pid
                    self.s.put(key, pid)
            admin = self._scim_admin(scim_token)
            for team, names in teams.items():
                key = f"group:{team}"
                gid = self.s.get(key)
                if gid:
                    self.group_ids[team] = gid
                    self.st.had("teams")
                    continue
                members = [{"value": ids[n]} for n in names if n in ids]
                if admin:  # the token's own person joins every team, so that it may put files into team places
                    members.append({"value": admin})
                st, b = self.c.request("POST", "/scim/v2/Groups", {
                    "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
                    "displayName": team, "members": members, "externalId": "acme-seed:" + team,
                }, ctype=SCIM_TYPE, token=scim_token, retry409=False, kind="team", ok=(200, 201, 409), dry_status=201)
                if st == 409:
                    gid = self._scim_find("Groups", f'displayName eq "{team}"', scim_token)
                    self.st.had("teams")
                elif st == 201 and isinstance(b, dict):
                    gid = b["id"]
                    self.st.made("teams")
                else:
                    self.st.fail("team", f"{team} -> {st}")
                    continue
                if gid:
                    self.group_ids[team] = gid
                    self.s.put(key, gid)
        finally:
            st, _ = self.c.request("DELETE", "/v1/settings/scim/token", kind="scim", ok=(200, 204))
            if st in (200, 204):
                log("the temporary SCIM token was removed again")
            else:
                self.st.note("the temporary SCIM token could not be removed; remove it in the settings")

    def _load_groups_from_state(self) -> None:
        for k, v in self.s.data["done"].items():
            if k.startswith("group:"):
                self.group_ids[k[6:]] = v

    def _scim_admin(self, token: str) -> str | None:
        """The directory entry of the token's own person (the dev admin is in it)."""
        if self.c.dry:
            return None
        st, me = self.c.request("GET", "/v1/me", kind="me", tries=2)
        st2, b = self.c.request("GET", "/scim/v2/Users?count=200", token=token, kind="scim", tries=2)
        if st == 200 and st2 == 200 and isinstance(me, dict) and isinstance(b, dict):
            mine = me.get("person")
            if any(r.get("id") == mine for r in b.get("Resources", [])):
                return mine
        self.st.note("the token's own person is not in the directory, so it cannot be put into the teams")
        return None

    def team_id(self, name: str) -> str | None:
        """The id of the team the token's person is in, by name (teams exist once a group has members)."""
        if self.c.dry:
            return "dry"
        if self._teams is None:
            st, me = self.c.request("GET", "/v1/me", kind="me", tries=2)
            self._teams = {t["name"]: t["id"] for t in (me.get("teams") or [])} if st == 200 and isinstance(me, dict) else {}
        return self._teams.get(name)

    def _scim_find(self, kind: str, flt: str, token: str) -> str | None:
        st, b = self.c.request("GET", f"/scim/v2/{kind}?filter=" + urllib.parse.quote(flt), token=token, kind="scim", tries=2)
        if st == 200 and isinstance(b, dict) and b.get("Resources"):
            return b["Resources"][0]["id"]
        return None

    # -- ontology
    def ontology(self) -> None:
        plans = [("acme-finance-goals", "ontology/goals-interview.md", True),
                 ("acme-support-and-incidents", "ontology/support-and-incidents.md", False)]
        known: set[str] = set()
        if not self.c.dry:
            st, b = self.c.request("GET", "/v1/branches", kind="ontology", tries=2)
            if st == 200 and isinstance(b, dict):
                known = {x.get("name", "") for x in b.get("branches", [])}
            elif st in (403, 404):
                self.st.note("ontology proposals skipped: the branch list needs a reviewer role")
                return
        for slug, path, merge in self.limited(plans):
            key = f"ontology:{slug}"
            if self.s.get(key) or f"ontology/{slug}" in known:
                self.st.had("ontology proposals")
                continue
            self.pacer.wait()
            transcript = (DATA / path).read_text()
            st, b = self.c.request("POST", "/v1/ontology/proposals", {"transcript": transcript, "slug": slug}, kind="ontology", timeout=240, dry_status=201)
            if st != 201 or not isinstance(b, dict):
                self.st.fail("ontology", f"{slug} -> {st}")
                continue
            branch = b.get("branch", f"ontology/{slug}")
            self.st.made("ontology proposals")
            log(f"ontology proposal {branch}: {short(str(b.get('rationale', '')), 100)}")
            if merge:
                st, m = self.c.request("POST", f"/v1/branches/{urllib.parse.quote(branch, safe='/')}/merge", {}, kind="ontology", timeout=240)
                if st == 200:
                    self.st.made("ontology merges")
                else:
                    self.st.fail("ontology", f"merge {branch} -> {st}")
            self.s.put(key, branch)
        self.wait_idle("ontology")

    # -- files
    def files(self) -> None:
        items = read_json("files.json")["files"]
        if self.a.sample:
            items = [f for f in items if f["sample"]]
        for f in self.limited(items):
            data = (DATA / f["path"]).read_bytes()
            placement = f["placement"]
            kind_of = placement.split(":")[0]
            if placement.startswith("team:"):
                team = placement[5:]
                gid = self.team_id(team)
                if not gid:
                    self.st.note(f"the token's person is not in a team '{team}' (people and teams not created, or not joined): "
                                 "its team files go to the company instead")
                    placement = "company"
                    kind_of = "company"
                else:
                    placement = f"team:{gid}"
            key = f"file:{sha(f['path'], f['placement'], data)}"
            if self.s.get(key):
                self.st.had("files")
                continue
            self.pacer.wait()
            name = Path(f["path"]).name
            mime = "text/csv" if name.endswith(".csv") else "text/markdown"
            fields = {"placement": placement}
            if f.get("labels"):
                fields["labels"] = ",".join(f["labels"])
            body, ctype = multipart(fields, name, data, mime)
            st, b = self.c.request("POST", "/v1/files", raw=body, ctype=ctype, kind="file", timeout=600, ok=(200, 201), dry_status=201)
            if st not in (200, 201) or not isinstance(b, dict):
                self.st.fail("file", f"{name} -> {st}")
                continue
            kind = f"files ({kind_of})"
            if b.get("duplicate"):
                self.st.had("files")
            else:
                self.st.made("files")
                self.st.made(kind)
            fid = b.get("id") or (b.get("item") or {}).get("id")
            self.s.put(key, fid or "ok")
            log(f"file {name} -> {placement.split(':')[0]} ({b.get('extraction', '')}, work {b.get('work')})")
            # a personal file stays private; a team or company file is read into claims by a job
        self.wait_idle("files")

    # -- saves
    def saves(self) -> None:
        saves = parse_saves()
        if self.a.sample:
            saves = [s for s in saves if s["sample"]]
        saves = self.limited(saves)
        by_thread: dict[str, list[dict]] = {}
        for s in saves:
            by_thread.setdefault(s["thread"], []).append(s)
        for title, items in by_thread.items():
            pending = [s for s in items if not self.s.get(f"save:{sha(s['text'])}")]
            self.st.had("saves", len(items) - len(pending))
            if not pending:
                continue
            tid = self.ensure_thread(title)
            if not tid:
                continue
            on_server = self.server_turns(tid) if not self.c.dry and len(pending) == len(items) else set()
            for s in pending:
                key = f"save:{sha(s['text'])}"
                message = self.prefix + s["text"]
                if message in on_server:
                    self.s.put(key, {"status": "on_server"})
                    self.st.had("saves")
                    continue
                self.pacer.wait()
                st, events = self.c.stream(f"/v1/threads/{tid}/ask", {"message": message}, kind="save")
                cap = next((d for n, d in events if n == "capture"), None)
                err = next((d for n, d in events if n == "error"), None)
                if st != 200 or err:
                    self.st.fail("save", f"ask {short(s['text'], 50)} -> {st} {err or ''}")
                    continue
                if not cap:
                    # the model took it for a question; remembered so that a second run does not ask again
                    self.s.put(key, {"status": "not_captured"})
                    self.st.made("saves not captured (the model did not take it as a statement)")
                    log(f"not captured: {short(s['text'], 70)}")
                    continue
                self.pacer.wait()
                st, b = self.c.request("POST", f"/v1/captures/{cap['id']}/save", {"confidential": s["confidential"]}, kind="save")
                if st != 200:
                    self.st.fail("save", f"save capture -> {st}")
                    continue
                self.s.put(key, {"status": "saved", "capture": cap["id"]})
                self.st.made("saves" + (" (confidential)" if s["confidential"] else ""))
                log(f"saved [{title.split(': ', 1)[-1]}] {short(s['text'], 70)} (work {b.get('work') if isinstance(b, dict) else '?'})")
        self.wait_idle("saves")

    # -- chat threads with follow-up questions
    def threads(self) -> None:
        defs = read_json("threads.json")["threads"]
        if self.a.sample:
            defs = [t for t in defs if t.get("sample")]
        for d in self.limited(defs):
            title = d["title"]
            turns = d["turns"][: d["sample_turns"]] if self.a.sample and d.get("sample_turns") else d["turns"]
            tid = self.ensure_thread(title)
            if not tid:
                continue
            on_server = set() if self.c.dry else self.server_turns(tid)
            turn_ids: dict[int, dict] = {}
            for i, q in enumerate(turns):
                key = f"turn:{sha(title, i, q)}"
                done = self.s.get(key)
                if done:
                    turn_ids[i] = done
                    self.st.had("chat turns")
                    continue
                if q in on_server:
                    self.s.put(key, {"turn": None, "citations": []})
                    self.st.had("chat turns")
                    continue
                self.pacer.wait()
                st, events = self.c.stream(f"/v1/threads/{tid}/ask", {"message": q}, kind="chat")
                err = next((x for n, x in events if n == "error"), None)
                turn = next((x for n, x in events if n == "turn"), None)
                if st != 200 or err or not turn:
                    self.st.fail("chat", f"{short(q, 50)} -> {st} {err or ''}")
                    continue
                ans = next((x for n, x in events if n == "answer"), None)
                unanswered = next((x for n, x in events if n == "unanswered"), None)
                cap = next((x for n, x in events if n == "capture"), None)
                if cap:  # a question taken for a statement must not become a fact
                    self.c.request("POST", f"/v1/captures/{cap['id']}/dismiss", {}, kind="chat")
                rec = {"turn": turn["id"], "answered": bool(ans),
                       "citations": [c.get("claim") for c in (ans or {}).get("citations", [])][:6]}
                self.s.put(key, rec)
                turn_ids[i] = rec
                self.st.made("chat turns (answered)" if ans else "chat turns (unanswered)")
                log(f"chat [{title.split(': ', 1)[-1]}] {short(q, 60)} -> "
                    f"{'answer, ' + str(len(rec['citations'])) + ' citations' if ans else 'unanswered' if unanswered else 'no answer'}")
            for idx, (rating, comment) in {int(k): v for k, v in d.get("rate", {}).items()}.items():
                rec = turn_ids.get(idx)
                key = f"rate:{sha(title, idx)}"
                if not rec or not rec.get("turn") or self.s.get(key) or idx >= len(turns):
                    continue
                body = {"rating": rating}
                if comment:
                    body["comment"] = comment
                st, _ = self.c.request("PUT", f"/v1/turns/{rec['turn']}/rating", body, kind="rating")
                if st == 200:
                    self.s.put(key, True)
                    self.st.made("ratings")
            for corr in d.get("correct", []):
                rec = turn_ids.get(corr["turn"])
                key = f"correct:{sha(title, corr['turn'], corr['correction'])}"
                if not rec or not rec.get("turn") or self.s.get(key) or corr["turn"] >= len(turns):
                    continue
                if not rec.get("citations"):
                    self.st.note(f"correction skipped in '{short(title, 40)}': the answer cited no claim to correct")
                    continue
                self.pacer.wait()
                st, _ = self.c.request("POST", f"/v1/turns/{rec['turn']}/corrections",
                                       {"claim": rec["citations"][0], "correction": corr["correction"], "confidential": False}, kind="correction", dry_status=201)
                if st == 201:
                    self.s.put(key, True)
                    self.st.made("corrections")
            for sh in d.get("share", []):
                key = f"share:{sha(title, sh['person'])}"
                if self.s.get(key):
                    self.st.had("thread shares")
                    continue
                pid = self.find_person(sh["person"])
                if not pid:
                    self.st.note(f"thread not shared with {sh['person']}: no such person on the server")
                    continue
                st, _ = self.c.request("PUT", f"/v1/threads/{tid}/people/{pid}", {"role": sh["role"]}, kind="share", ok=(200, 204))
                if st in (200, 204):
                    self.s.put(key, True)
                    self.st.made("thread shares")
        self.wait_idle("threads")

    def find_person(self, name: str) -> str | None:
        if self.c.dry:
            return "dry-person"
        if name not in self.person_ids:
            st, b = self.c.request("GET", "/v1/people?q=" + urllib.parse.quote(name), kind="people", tries=2)
            hit = None
            if st == 200 and isinstance(b, dict):
                hit = next((p["id"] for p in b.get("people", []) if p.get("display_name") == name), None)
            self.person_ids[name] = hit
        return self.person_ids[name]

    # -- open questions
    def questions(self) -> None:
        items = read_json("questions.json")["questions"]
        if self.a.sample:
            items = [dict(q, times=1) for q in items[:2]]
        items = self.limited(items)
        title = "Acme seed: questions nobody has answered"
        tid = None
        on_server: list[str] = []
        for q in items:
            for k in range(q["times"]):
                key = f"question:{sha(q['text'], k)}"
                if self.s.get(key):
                    self.st.had("open question asks")
                    continue
                if tid is None:
                    tid = self.ensure_thread(title)
                    if not tid:
                        return
                    if not self.c.dry:
                        on_server = self.server_turn_list(tid)
                if on_server.count(q["text"]) > k:  # recognised on the server (the state file is gone)
                    self.s.put(key, {"answered": None})
                    self.st.had("open question asks")
                    continue
                self.pacer.wait()
                st, events = self.c.stream(f"/v1/threads/{tid}/ask", {"message": q["text"]}, kind="question")
                err = next((x for n, x in events if n == "error"), None)
                if st != 200 or err:
                    self.st.fail("question", f"{short(q['text'], 50)} -> {st} {err or ''}")
                    continue
                cap = next((x for n, x in events if n == "capture"), None)
                if cap:
                    self.c.request("POST", f"/v1/captures/{cap['id']}/dismiss", {}, kind="question")
                answered = any(n == "answer" for n, _ in events)
                self.s.put(key, {"answered": answered})
                self.st.made("open question asks (answered anyway)" if answered else "open question asks (unanswered)")
                log(f"asked [{k + 1}/{q['times']}] {short(q['text'], 70)} -> {'ANSWERED' if answered else 'unanswered'}")
        self.wait_idle("questions")

    # -- interviews
    def interviews(self) -> None:
        defs = read_json("interviews.json")["interviews"]
        known: dict[str, str] = {}
        if not self.c.dry:
            st, b = self.c.request("GET", "/v1/interviews", kind="interview", tries=2)
            if st == 200 and isinstance(b, dict):
                known = {r.get("topic", "").strip().lower(): r.get("id", "") for r in b.get("interviews", [])}
        for d in self.limited(defs):
            key = f"interview:{sha(d['topic'])}"
            rec = self.s.get(key) or {}
            if not rec and d["topic"].strip().lower() in known:
                self.st.had("interviews")
                self.s.put(key, {"id": known[d["topic"].strip().lower()], "replies": len(d["replies"]), "completed": True})
                continue
            if rec.get("completed"):
                self.st.had("interviews")
                continue
            if not rec.get("id"):
                self.pacer.wait()
                st, b = self.c.request("POST", "/v1/interviews", {"topic": d["topic"], "language": "en"}, kind="interview", dry_status=201)
                if st != 201 or not isinstance(b, dict):
                    self.st.fail("interview", f"create -> {st}")
                    continue
                rec = {"id": b["id"], "started": False, "replies": 0, "completed": False}
                self.s.put(key, rec)
            iid = rec["id"]
            if not rec.get("started"):
                self.pacer.wait()
                st, _ = self.c.request("POST", f"/v1/interviews/{iid}/start", {"consent": True}, kind="interview", timeout=240)
                if st != 200:
                    self.st.fail("interview", f"start -> {st}")
                    continue
                rec["started"] = True
                self.s.put(key, rec)
            ok = True
            for i, text in enumerate(d["replies"]):
                if i < rec.get("replies", 0):
                    continue
                self.pacer.wait()
                st, b = self.c.request("POST", f"/v1/interviews/{iid}/reply?wait=25",
                                       {"text": text, "language": "en", "confidential": False}, kind="interview", timeout=120, ok=(200, 202))
                if st not in (200, 202):
                    self.st.fail("interview", f"reply {i + 1} -> {st}")
                    ok = False
                    break
                self.poll_interview(iid, st)
                rec["replies"] = i + 1
                self.s.put(key, rec)
                self.st.made("interview replies")
            if not ok:
                continue
            self.pacer.wait()
            st, b = self.c.request("POST", f"/v1/interviews/{iid}/complete?wait=25", {}, kind="interview", timeout=120, ok=(200, 202, 409))
            if st == 409:
                # An earlier run asked for this and stopped before it could record it: the
                # server refuses a second "complete". Done if the interview says so.
                gs, gb = self.c.request("GET", f"/v1/interviews/{iid}", kind="interview", tries=2)
                status = str(gb.get("status", "")).lower() if gs == 200 and isinstance(gb, dict) else ""
                if status not in ("completed", "complete", "done", "completing"):
                    self.st.fail("interview", f"complete -> 409 (status {status or 'unknown'})")
                    continue
            elif st not in (200, 202):
                self.st.fail("interview", f"complete -> {st}")
                continue
            self.poll_interview(iid, st)
            rec["completed"] = True
            self.s.put(key, rec)
            self.st.made("interviews")
            log(f"interview done: {short(d['topic'], 70)} ({len(d['replies'])} replies)")
        self.wait_idle("interviews")

    def poll_interview(self, iid: str, status: int) -> None:
        if status == 200 or self.c.dry:
            return
        for _ in range(12):
            st, b = self.c.request("GET", f"/v1/interviews/{iid}?wait=25", kind="interview", timeout=60, tries=2)
            if st == 200 and not (isinstance(b, dict) and (b.get("work") or {}).get("state") in ("queued", "running")):
                return

    # -- memories
    def memories(self) -> None:
        items = read_json("memories.json")["memories"]
        have: set[str] = set()
        if not self.c.dry:
            st, b = self.c.request("GET", "/v1/memory", kind="memory", tries=2)
            if st == 200 and isinstance(b, dict):
                have = {m.get("text", "") for m in b.get("memories", [])}
        for m in self.limited(items):
            if m["text"] in have or self.s.get(f"memory:{sha(m['text'])}"):
                self.st.had("memories")
                continue
            st, _ = self.c.request("POST", "/v1/memory", {"kind": m["kind"], "text": m["text"]}, kind="memory", ok=(200, 201), dry_status=201)
            if st in (200, 201):
                self.s.put(f"memory:{sha(m['text'])}", True)
                self.st.made("memories")

    # -- resolve a few of the planted conflicts, so the closed list has something in it
    def resolve(self) -> None:
        rules = read_json("expected.json").get("resolve", [])
        if self.c.dry:
            return
        st, b = self.c.request("GET", "/v1/conflicts", kind="conflict", tries=2)
        if st != 200 or not isinstance(b, dict):
            return
        for rule in self.limited(rules):
            key = f"resolve:{rule['id']}"
            if self.s.get(key):
                self.st.had("conflicts resolved")
                continue
            hit = match_conflict(b.get("conflicts", []), rule["a"], rule["b"])
            if not hit:
                self.st.note(f"{rule['id']} ({rule['title']}) was not detected as an open conflict, so it is not resolved")
                continue
            conflict, side_a, side_b = hit
            winner = side_a if rule["winner"] == "a" else side_b
            st, _ = self.c.request("POST", f"/v1/conflicts/{conflict['id']}/resolve", {"winner": winner["id"], "note": rule["note"]}, kind="conflict")
            if st == 200:
                self.s.put(key, True)
                self.st.made("conflicts resolved")

    # -- what the server holds now, and which planted contradictions it found
    def report(self) -> None:
        if self.c.dry:
            return
        exp = read_json("expected.json")["expected"]
        out: dict[str, list] = {}
        for label, path in (("open", "/v1/conflicts"), ("closed", "/v1/conflicts?include=closed")):
            st, b = self.c.request("GET", path, kind="report", tries=2)
            out[label] = b.get("conflicts", []) if st == 200 and isinstance(b, dict) else []
        log(f"server: {len(out['open'])} open and {len(out['closed'])} closed conflicts")
        found = 0
        for e in exp:
            where = None
            for label in ("open", "closed"):
                if match_conflict(out[label], e["a"], e["b"]):
                    where = label
                    break
            found += bool(where)
            print(f"  {e['id']} {'detected (' + where + ')' if where else 'not detected':22} {e['title']}", flush=True)
        self.st.made("planted contradictions detected", found)
        self.st.made("planted contradictions not detected", len(exp) - found)
        for label, path, key in (("open questions", "/v1/questions", "questions"), ("files", "/v1/files?limit=200", "items"),
                                 ("threads", "/v1/threads", "threads")):
            st, b = self.c.request("GET", path, kind="report", tries=2)
            if st == 200 and isinstance(b, dict):
                log(f"server: {len(b.get(key, []))} {label}" + (" (first page)" if key == "items" else ""))


def match_conflict(conflicts: list, terms_a: list[str], terms_b: list[str]):
    """The first conflict with one claim that contains every term of A and another that contains every term of B."""
    def has(claim: dict, terms: list[str]) -> bool:
        s = str(claim.get("statement") or claim.get("text") or "").lower()
        return all(t.lower() in s for t in terms)
    for c in conflicts:
        claims = c.get("claims") or []
        for x in claims:
            for y in claims:
                if x is not y and has(x, terms_a) and has(y, terms_b):
                    return c, x, y
    return None


# ------------------------------------------------------------------------------ main


def summary(stats: Stats, run: Run, took: float, dry: bool) -> int:
    print("\n==== summary" + (" (dry run: nothing was sent)" if dry else "") + " ====")
    for title, d in (("created", stats.created), ("already there (nothing added)", stats.existing), ("failed", stats.failed)):
        print(f"{title}:")
        if not d:
            print("  none")
        for k in sorted(d):
            print(f"  {d[k]:5d}  {k}")
    for n in stats.notes:
        print(f"note: {n}")
    for e in stats.errors:
        print(f"error: {e}")
    print(f"requests: {stats.requests}, retried: {stats.retries}, failed for good: {stats.failures}")
    print(f"time: {took:.0f} s")
    return 1 if (stats.failures or stats.failed) else 0


def main() -> int:
    ap = argparse.ArgumentParser(description="Seed a running ko-server with the fictional company Acme Inc.")
    ap.add_argument("--url", default="http://127.0.0.1:8080", help="the server's base URL (default %(default)s)")
    ap.add_argument("--only", help="comma-separated groups to run: " + ", ".join(GROUPS))
    ap.add_argument("--skip", help="comma-separated groups to leave out")
    ap.add_argument("--limit", type=int, default=0, help="at most N items in each group that runs (saves, files, threads, questions, interviews, memories)")
    ap.add_argument("--sample", action="store_true", help="the small part meant for a real model: the items marked sample (18 saves, 4 files, 1 chat thread, 2 questions)")
    ap.add_argument("--rate", type=float, default=1.0, help="model-costing requests a second, saves and asks and uploads (default %(default)s)")
    ap.add_argument("--state", help="state file (default: under the system temp directory; never in the repository)")
    ap.add_argument("--dry-run", action="store_true", help="print what would be sent; no server and no token needed")
    ap.add_argument("--fact-prefix", action="store_true", help="start each save with 'FACT ' (only the load harness's stub model needs it, to take a message as a statement)")
    ap.add_argument("--scim-rotate", action="store_true", help="issue the temporary SCIM token even if the tenant already has one (this breaks an identity provider that uses it)")
    ap.add_argument("--yes", action="store_true", help="confirm that the server is not on this machine (seeding writes real data and spends model usage)")
    ap.add_argument("-v", "--verbose", action="store_true")
    args = ap.parse_args()
    if args.rate <= 0:
        ap.error("--rate must be positive")
    only = [g.strip() for g in args.only.split(",")] if args.only else list(GROUPS)
    skip = {g.strip() for g in args.skip.split(",")} if args.skip else set()
    bad = [g for g in only + sorted(skip) if g not in GROUPS]
    if bad:
        ap.error("unknown group: " + ", ".join(bad))
    if args.sample and not args.only:
        only = ["people", "files", "saves", "threads", "questions", "resolve", "report"]
    groups = [g for g in GROUPS if g in only and g not in skip]

    token = os.environ.get("KO_SEED_TOKEN", "").strip() or None
    if not token and not args.dry_run:
        print("KO_SEED_TOKEN is not set. The token is read only from that environment variable.", file=sys.stderr)
        return 2
    host = urllib.parse.urlparse(args.url).hostname or ""
    if not args.dry_run and host not in LOOPBACK and not args.yes:
        print(f"{host} is not on this machine. Seeding writes real data there and spends model usage; add --yes to go on.", file=sys.stderr)
        return 2

    state_path = None
    if not args.dry_run:
        state_path = Path(args.state) if args.state else Path(tempfile.gettempdir()) / f"ko-seed-{sha(args.url.rstrip('/'))}.json"
        state_path = state_path.resolve()
        try:
            state_path.relative_to(REPO)
            print("the state file must not be inside the repository", file=sys.stderr)
            return 2
        except ValueError:
            pass
    stats = Stats()
    state = State(state_path)
    client = Client(args.url, token, stats, args.dry_run, args.verbose)
    run = Run(args, client, state, stats)

    log(f"target {args.url}{' (dry run)' if args.dry_run else ''}; groups: {', '.join(groups)}"
        + (f"; limit {args.limit}" if args.limit else "") + ("; sample" if args.sample else "") + f"; rate {args.rate}/s")
    if not args.dry_run:
        st, me = client.request("GET", "/v1/me", kind="me", tries=3)
        if st != 200 or not isinstance(me, dict):
            print(f"cannot sign in with KO_SEED_TOKEN (HTTP {st}). Is the server up and is the token its dev token?", file=sys.stderr)
            return 2
        log(f"signed in to tenant '{(me.get('tenant') or {}).get('slug')}' as {me.get('display_name')} (roles {me.get('roles')}, can {me.get('can')})")
        if "admin" not in (me.get("can") or []):
            stats.note("the token's person is not an admin: SCIM, the queue and ontology merges may be refused")
        if state.data.get("memory_restore"):
            client.request("PUT", "/v1/memory/settings", {"enabled": True}, kind="memory")
            state.data["memory_restore"] = False
            state.flush()
            log("personal memory switched on again (an earlier run stopped before it could)")
    t0 = time.monotonic()
    pre = [g for g in groups if g == "people"]
    mid = [g for g in groups if g in MODEL_GROUPS]
    post = [g for g in groups if g in ("memories", "resolve", "report")]
    try:
        for g in pre:
            log(f"--- {g}")
            getattr(run, g)()
        if mid:
            # the groups that cost model calls run with personal memory off
            with run.memory_paused():
                for g in mid:
                    log(f"--- {g}")
                    getattr(run, g)()
        for g in post:
            log(f"--- {g}")
            getattr(run, g)()
    except KeyboardInterrupt:
        log("interrupted; what was done is in the state file, a second run goes on from there")
    return summary(stats, run, time.monotonic() - t0, args.dry_run)


if __name__ == "__main__":
    sys.exit(main())
