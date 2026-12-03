#!/usr/bin/env python3
"""Eval harness: drives a running knowledge-ops server over HTTP through scenario files.

Python standard library only. It never starts a server and never talks to a model provider
itself: the server it points at does (and that costs real money, see evals/README.md).

    python3 evals/run.py --url http://127.0.0.1:8080 --token "$KO_DEV_TOKEN"
    python3 evals/run.py --self-test        # offline, against a tiny built-in fake server

A scenario (evals/scenarios/*.json) is {"name", "description", "steps": [...], "checks": [...]}.
Steps do things (propose an ontology, interview, ask); checks look at what the steps produced
and at the server's state afterwards. Exit status is 0 only if every check passed.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import pathlib
import re
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SCENARIO_DIR = pathlib.Path(__file__).resolve().parent / "scenarios"

# Node types that are not knowledge: search must never return them (spec 0034, change 11).
NOT_KNOWLEDGE_TYPES = {
    "Turn", "Thread", "ThreadSummary", "Memory", "CaptureProposal", "Feedback", "ChatSettings",
    "TopicStats", "Interview", "Source", "Question", "Answer", "Pack", "Skill", "SkillRun",
    "OntologyType", "OntologyRelation", "Scope", "Conflict", "Goal", "Role", "Team",
}


class ApiError(Exception):
    def __init__(self, status: int, body):
        super().__init__(f"HTTP {status}: {body}")
        self.status = status
        self.body = body


# ------------------------------------------------------------------------------------------
# HTTP client


class Client:
    def __init__(self, base: str, tokens: dict[str, str | None], timeout: float = 300.0):
        self.base = base.rstrip("/")
        self.tokens = tokens
        self.timeout = timeout
        self.notes: list[str] = []
        self.slowest: tuple[float, str] = (0.0, "")  # the longest request so far: seconds, "METHOD path"

    def _token(self, who: str) -> str:
        token = self.tokens.get(who)
        if token:
            return token
        note = f"no token for '{who}': used the primary token (the scenario's second person is the same person)"
        if note not in self.notes:
            self.notes.append(note)
        return self.tokens["primary"] or ""

    def _open(self, method: str, path: str, body, who: str):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(self.base + path, data=data, method=method)
        req.add_header("Authorization", "Bearer " + self._token(who))
        if data is not None:
            req.add_header("Content-Type", "application/json")
        return urllib.request.urlopen(req, timeout=self.timeout)

    def request(self, method: str, path: str, body=None, who: str = "primary"):
        started = time.monotonic()
        try:
            return self._request(method, path, body, who)
        finally:
            took = time.monotonic() - started
            if took > self.slowest[0]:
                self.slowest = (took, f"{method} {path.split('?')[0]}")

    def _request(self, method: str, path: str, body, who: str):
        try:
            with self._open(method, path, body, who) as resp:
                raw = resp.read()
                return resp.status, (json.loads(raw) if raw else None)
        except urllib.error.HTTPError as e:
            raw = e.read()
            try:
                parsed = json.loads(raw)
            except ValueError:
                parsed = raw.decode(errors="replace")
            raise ApiError(e.code, parsed) from None

    def get(self, path: str, who: str = "primary"):
        return self.request("GET", path, None, who)[1]

    def post(self, path: str, body=None, who: str = "primary"):
        return self.request("POST", path, {} if body is None else body, who)[1]

    def stream(self, path: str, body, who: str = "primary") -> list[tuple[str, object]]:
        """POST and parse a server-sent-event response into [(event, data)]."""
        try:
            with self._open("POST", path, body, who) as resp:
                return parse_sse(resp.read().decode("utf-8", errors="replace"))
        except urllib.error.HTTPError as e:
            raw = e.read()
            try:
                parsed = json.loads(raw)
            except ValueError:
                parsed = raw.decode(errors="replace")
            raise ApiError(e.code, parsed) from None


def parse_sse(text: str) -> list[tuple[str, object]]:
    events: list[tuple[str, object]] = []
    for block in re.split(r"\r?\n\r?\n", text):
        name, data = "message", []
        for line in block.splitlines():
            if line.startswith("event:"):
                name = line[6:].strip()
            elif line.startswith("data:"):
                data.append(line[5:].lstrip())
        if not data:
            continue
        payload = "\n".join(data)
        try:
            events.append((name, json.loads(payload)))
        except ValueError:
            events.append((name, payload))
    return events


# ------------------------------------------------------------------------------------------
# Results of steps


class Ask:
    """The parsed stream of one question."""

    def __init__(self, message: str, events: list[tuple[str, object]]):
        self.message = message
        self.events = events

    def first(self, name: str):
        for n, d in self.events:
            if n == name:
                return d
        return None

    @property
    def error(self):
        return self.first("error")

    @property
    def answer(self):
        return self.first("answer")

    @property
    def unanswered(self):
        return self.first("unanswered")

    @property
    def noted(self):
        return self.first("noted")

    @property
    def turn(self):
        return self.first("turn")

    @property
    def capture(self):
        return self.first("capture")

    def standalone(self) -> str:
        turn = self.turn
        return (turn or {}).get("standalone_question") or ""


class Context:
    def __init__(self, client: Client, run_id: str):
        self.client = client
        self.run_id = run_id
        self.asks: dict[str, Ask] = {}
        self.threads: dict[str, str] = {}
        self.step_errors: list[str] = []
        self.snapshots: dict[str, list[dict]] = {}
        self.resolved: list[str] = []  # statements of conflict winners chosen by resolve_conflict steps
        self.node_cache: dict[str, dict | None] = {}
        self.ingest_summary: str | None = None

    def sub(self, text: str) -> str:
        return text.replace("{run}", self.run_id)


# ------------------------------------------------------------------------------------------
# Steps


def step_ensure_ontology(ctx: Context, step: dict):
    """Propose and merge an ontology unless the tenant already has domain types."""
    current = ctx.client.get("/v1/ontology")["ontology"]
    if current.get("types") and not step.get("force"):
        return
    slug = ctx.sub(step.get("slug", "evals-{run}"))
    proposal = ctx.client.post(
        "/v1/ontology/proposals", {"transcript": step["transcript"], "slug": slug}
    )
    branch = proposal["branch"]
    ctx.client.post(f"/v1/branches/{branch}/merge", {})


# An interview's replies and its completion are worked on the server's queue (spec 0062, ADR 0013):
# the requests answer 202 at once and the harness looks at the interview until its work is done.
INTERVIEW_LIMIT = 30 * 60.0  # seconds one interview may take, every reply and the completion together
INTERVIEW_HOLD = 20          # seconds each look asks the server to hold the request (it holds at most 25)
INTERVIEW_PAUSE = 1.0        # seconds to wait when a look came back at once with the work not done
INTERVIEW_RETRIES = 2        # how often a failed piece of work is queued again before the step fails


def await_interview_work(ctx: Context, who: str, iid: str, body: dict, deadline: float, what: str) -> dict:
    """Looks at interview `iid` (`GET ?wait=`) until its work is `done`; returns the interview.

    A `failed` state is queued again (`POST .../retry`) up to INTERVIEW_RETRIES times, each noted in
    the run's notes; after that, and when the deadline passes, the step fails and says the state."""
    retries = 0
    while True:
        work = body.get("work") or {}
        state = work.get("state")
        if state == "done":
            return body
        if state == "failed":
            if retries >= INTERVIEW_RETRIES:
                raise RuntimeError(f"interview {iid}: {what}: the work failed (state failed): {work.get('error')}")
            retries += 1
            ctx.client.notes.append(f"interview {iid}: {what}: the work failed ({work.get('error')}); queued again ({retries}/{INTERVIEW_RETRIES})")
            body = ctx.client.request("POST", f"/v1/interviews/{iid}/retry", {}, who)[1]
            continue
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RuntimeError(
                f"interview {iid}: {what}: not done within {INTERVIEW_LIMIT:g} s "
                f"(state {state}, {work.get('pending')} pending)")
        asked = time.monotonic()
        body = ctx.client.get(f"/v1/interviews/{iid}?wait={max(0, min(INTERVIEW_HOLD, int(remaining)))}", who)
        if (body.get("work") or {}).get("state") not in ("done", "failed") and time.monotonic() - asked < 0.5:
            time.sleep(INTERVIEW_PAUSE)


def step_interview(ctx: Context, step: dict):
    who = step.get("as", "primary")
    deadline = time.monotonic() + INTERVIEW_LIMIT
    iv = ctx.client.post(
        "/v1/interviews",
        {"topic": ctx.sub(step["topic"]), "language": step.get("language", "en")},
        who,
    )
    iid = iv["id"]
    ctx.client.post(f"/v1/interviews/{iid}/start", {"consent": True}, who)
    for n, reply in enumerate(step["replies"], 1):
        if isinstance(reply, str):
            reply = {"text": reply}
        body = ctx.client.post(
            f"/v1/interviews/{iid}/reply",
            {
                "text": ctx.sub(reply["text"]),
                "language": reply.get("language", step.get("language", "en")),
                "confidential": reply.get("confidential", False),
            },
            who,
        )
        # The next reply goes in once the interviewer has answered this one, as in a conversation.
        await_interview_work(ctx, who, iid, body, deadline, f"reply {n}")
    body = ctx.client.post(f"/v1/interviews/{iid}/complete", {}, who)
    body = await_interview_work(ctx, who, iid, body, deadline, "completion and ingest")
    if body.get("status") != "completed":
        raise RuntimeError(f"interview {iid}: the work is done but the interview is {body.get('status')}")


def step_thread(ctx: Context, step: dict):
    who = step.get("as", "primary")
    body = {"title": step["title"]} if step.get("title") else {}
    ctx.threads[step["id"]] = ctx.client.post("/v1/threads", body, who)["id"]


def step_ask(ctx: Context, step: dict):
    who = step.get("as", "primary")
    message = ctx.sub(step["message"])
    if step.get("thread"):
        tid = ctx.threads[step["thread"]]
        events = ctx.client.stream(f"/v1/threads/{tid}/ask", {"message": message}, who)
    else:
        events = ctx.client.stream("/v1/ask", {"question": message}, who)
    ask = Ask(message, events)
    if step.get("id"):
        ctx.asks[step["id"]] = ask
    if ask.error:
        raise ApiError(0, ask.error)


def step_resolve_conflict(ctx: Context, step: dict):
    """Resolve an open conflict as a person (the primary person is the tenant admin).

    `words` / `any_words` pick the conflict: the one with a claim matching them, preferring the
    conflict with the most claims. `winner_words` / `winner_any_words` pick the winning claim
    among that conflict's claims. The server accepts this only from the conflict's owner or an
    admin (crates/api/tests/http.rs), which the primary dev token is."""
    who = step.get("as", "primary")
    pick = {"words": step.get("words", []), "any_words": step.get("any_words", [])}
    win = {"words": step.get("winner_words", []), "any_words": step.get("winner_any_words", [])}
    conflicts = ctx.client.get("/v1/conflicts", who).get("conflicts", [])
    chosen = None
    for conflict in conflicts:
        claims = conflict.get("claims", [])
        if not any(has_words(x.get("statement", ""), pick) for x in claims):
            continue
        if not any(has_words(x.get("statement", ""), win) for x in claims):
            continue
        if chosen is None or len(claims) > len(chosen.get("claims", [])):
            chosen = conflict
    if chosen is None:
        seen = [[x.get("statement", "") for x in k.get("claims", [])] for k in conflicts]
        raise RuntimeError(f"no open conflict with a claim matching {words_label(pick)} and a winner matching {words_label(win)}; open conflicts: {seen}")
    winner = next(x for x in chosen["claims"] if has_words(x.get("statement", ""), win))
    ctx.client.post(f"/v1/conflicts/{chosen['id']}/resolve",
                    {"winner": winner["id"], "note": ctx.sub(step.get("note", "resolved by the eval"))}, who)
    ctx.resolved.append(winner.get("statement", ""))


def step_save_capture(ctx: Context, step: dict):
    capture = ctx.asks[step["ask"]].capture
    if not capture:
        raise RuntimeError("that turn offered no capture to save")
    ctx.client.post(f"/v1/captures/{capture['id']}/save", {"confidential": False}, step.get("as", "primary"))


def step_snapshot_conflicts(ctx: Context, step: dict):
    """Remember the open conflicts now (id `id`), so a later check can look at them after a
    resolve_conflict step has closed them. Checks run after all steps."""
    ctx.snapshots[step["id"]] = ctx.client.get("/v1/conflicts", step.get("as", "primary")).get("conflicts", [])


STEPS = {
    "ensure_ontology": step_ensure_ontology,
    "interview": step_interview,
    "thread": step_thread,
    "ask": step_ask,
    "save_capture": step_save_capture,
    "resolve_conflict": step_resolve_conflict,
    "snapshot_conflicts": step_snapshot_conflicts,
}


# ------------------------------------------------------------------------------------------
# Checks. Each returns (ok, detail).


def has_words(text: str, check: dict) -> bool:
    low = (text or "").lower()
    if not all(w.lower() in low for w in check.get("words", [])):
        return False
    for key in ("any_words", "also_any_words"):
        alts = check.get(key)
        if alts and not any(w.lower() in low for w in alts):
            return False
    return True


def matches(text: str, check: dict) -> bool:
    """`has_words`, and none of `except_any_words` present (a statement that merely mentions the
    superseded value inside a correction is not asserting it)."""
    low = (text or "").lower()
    if any(w.lower() in low for w in check.get("except_any_words", [])):
        return False
    return has_words(text, check)


def words_label(check: dict) -> str:
    parts = []
    if check.get("words"):
        parts.append("all of " + ", ".join(check["words"]))
    if check.get("any_words"):
        parts.append("any of " + ", ".join(check["any_words"]))
    if check.get("except_any_words"):
        parts.append("none of " + ", ".join(check["except_any_words"]))
    return "; ".join(parts) or "(no words)"


def clip(text, n: int = 400) -> str:
    text = str(text)
    return text if len(text) <= n else text[:n] + "..."


def search_nodes(ctx: Context, words: list[str]) -> list[dict]:
    seen: dict[str, dict] = {}
    for w in words or [""]:
        if not w:
            continue
        found = ctx.client.get("/v1/search?" + urllib.parse.urlencode({"q": w, "limit": 200}))
        for n in found.get("nodes", []):
            seen[n["id"]] = n
    return list(seen.values())


def claim_nodes(ctx: Context, check: dict, active_only: bool = False) -> list[dict]:
    """Claim nodes whose statement matches the check's words (a superset search by each word)."""
    words = list(check.get("words", [])) + list(check.get("any_words", []))
    out = []
    for n in search_nodes(ctx, words):
        if n.get("type") != "Claim":
            continue
        props = n.get("props") or {}
        if active_only and props.get("status", "active") != "active":
            continue
        if matches(props.get("statement", ""), check):
            out.append(n)
    return out


def claims_matching(ctx: Context, check: dict) -> list[str]:
    return [(n.get("props") or {}).get("statement", "") for n in claim_nodes(ctx, check)]


def nearby_claims(ctx: Context, check: dict, limit: int = 6) -> list[str]:
    """Statements that match any one word of the check: what the server did record, for a failure
    detail."""
    words = list(check.get("words", [])) + list(check.get("any_words", []))
    out = []
    for n in search_nodes(ctx, words):
        if n.get("type") == "Claim":
            out.append(clip((n.get("props") or {}).get("statement", ""), 160))
    return out[:limit]


def get_ask(ctx: Context, check: dict):
    ask = ctx.asks.get(check.get("ask", ""))
    if ask is None:
        return None, (False, f"step '{check.get('ask')}' did not run")
    return ask, None


def events_summary(ask: "Ask") -> str:
    """What came back instead of an answer, for a failure detail: event names plus the text of a
    refusal, clarification or note."""
    bits = [f"events: {[n for n, _ in ask.events]}"]
    if ask.unanswered:
        bits.append(f"unanswered: {clip(ask.unanswered.get('text'), 160)!r} reason={ask.unanswered.get('reason')}")
    clarify = ask.first("clarify")
    if clarify:
        bits.append(f"clarify: {clip(clarify.get('question'), 160)!r}")
    if ask.noted:
        bits.append(f"noted({ask.noted.get('kind')}): {clip(ask.noted.get('text'), 160)!r}")
    return "; ".join(bits)


def no_answer(ask: "Ask") -> str:
    return f"no answer; {events_summary(ask)}"


def cited_statements(ask: "Ask") -> list[str]:
    return [clip(x.get("statement", ""), 200) for x in (ask.answer or {}).get("citations", [])]


def answer_text(ask: "Ask") -> str:
    return (ask.answer or {}).get("text", "")


def ingest_summary(ctx: Context) -> str:
    """What the server's ingest did, for a failure detail, so "extraction produced nothing" is
    visible at a glance. The server has no ingest-summary field: this reads `GET /v1/ledger`
    (commit messages: "extract knowledge from N source(s)" is one extraction window) and
    counts the open questions and conflicts. The per-run entity, claim and skipped counts are
    in the server log (`ingest finished`), not on the API."""
    if ctx.ingest_summary is not None:
        return ctx.ingest_summary
    bits = []
    try:
        commits = ctx.client.get("/v1/ledger?limit=500").get("commits", [])
        extracts = [m for m in (x.get("message", "") for x in commits) if m.startswith("extract knowledge")]
        bits.append(f"{len(extracts)} extraction commit(s) of {len(commits)} recent" + (f", latest: {extracts[0]!r}" if extracts else ", none: extraction wrote nothing"))
    except (ApiError, OSError, ValueError) as e:
        bits.append(f"ledger unavailable ({clip(str(e), 80)})")
    for label, path, key in (("open questions", "/v1/questions", "questions"), ("open conflicts", "/v1/conflicts", "conflicts")):
        try:
            bits.append(f"{len(ctx.client.get(path).get(key, []))} {label}")
        except (ApiError, OSError, ValueError):
            pass
    ctx.ingest_summary = "ingest: " + "; ".join(bits)
    return ctx.ingest_summary


def check_claim_exists(ctx, c):
    found = claims_matching(ctx, c)
    if found:
        return True, f"found: {found[0]}"
    return False, f"no claim with {words_label(c)}; claims matching any one word: {nearby_claims(ctx, c)}; {ingest_summary(ctx)}"


def check_entity_exists(ctx, c):
    seen = []
    for n in search_nodes(ctx, list(c.get("words", [])) + list(c.get("any_words", []))):
        if n.get("type") != "Claim":
            name = (n.get("props") or {}).get("name", "")
            seen.append(f"{n.get('type')} {name!r}")
            if has_words(name, c):
                return True, f"found {n['type']} {name}"
    return False, f"no entity named with {words_label(c)}; non-claim nodes found: {seen[:8]}; {ingest_summary(ctx)}"


def check_answered(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    return bool(ask.answer), "answered" if ask.answer else no_answer(ask)


def check_answer_cites(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    for cit in ask.answer.get("citations", []):
        if has_words(cit.get("statement", ""), c):
            return True, f"cites: {cit['statement']}"
    return False, f"no cited claim with {words_label(c)}; cited: {cited_statements(ask)}; answer: {clip(answer_text(ask), 300)!r}"


def check_answer_cites_none(ctx, c):
    """No citation matches the words (and has none of `except_any_words`): used to show that a
    rejected or superseded statement is no longer cited."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    hits = [x.get("statement", "") for x in ask.answer.get("citations", []) if matches(x.get("statement", ""), c)]
    if hits:
        return False, f"cites a statement with {words_label(c)}: {hits}; all cited: {cited_statements(ask)}"
    return True, f"none of the cited statements has {words_label(c)}; cited: {cited_statements(ask)}"


def check_answer_mentions(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    text = answer_text(ask)
    ok = bool(ask.answer) and has_words(text, c)
    if ok:
        return True, "mentioned"
    return False, f"answer text lacks {words_label(c)}: {clip(text, 400)!r}" if ask.answer else no_answer(ask)


def check_answer_lacks(ctx, c):
    """The answer text contains none of `any_words` (case-insensitive)."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    text = answer_text(ask)
    low = text.lower()
    hit = [w for w in c.get("any_words", []) if w.lower() in low]
    if hit:
        return False, f"answer contains {hit}: {clip(text, 400)!r}"
    return True, "none present"


def check_answer_cites_kind(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    want = c.get("kind", "perception")
    cits = ask.answer.get("citations", [])
    kinds = [x.get("kind") for x in cits]
    if want in kinds:
        return True, f"cited kinds: {kinds}"
    return False, f"no cited claim of kind {want!r}; cited: {[(x.get('kind'), clip(x.get('statement', ''), 120)) for x in cits]}"


def check_citations_sequential(ctx, c):
    """Display numbers: citation indexes are 1..n in order, and every [n] in the text is one of them."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    indexes = [x.get("index") for x in ask.answer.get("citations", [])]
    text = ask.answer.get("text", "")
    if indexes != list(range(1, len(indexes) + 1)):
        return False, f"citation indexes are {indexes}, expected 1..{len(indexes)}; text: {clip(text, 300)!r}; cited: {cited_statements(ask)}"
    marked = [int(n) for g in re.findall(r"\[([\d,\s]+)\]", text) for n in re.findall(r"\d+", g)]
    stray = sorted({n for n in marked if n not in indexes})
    if stray:
        return False, f"the text cites {stray} which is not in the source list {indexes}; text: {clip(text, 300)!r}"
    first_seen = list(dict.fromkeys(marked))
    if first_seen != sorted(first_seen):
        return False, f"numbers first appear in the order {first_seen}, expected ascending; text: {clip(text, 300)!r}"
    return True, f"indexes {indexes}"


def conflict_statements(ctx) -> dict[str, list[str]]:
    return {x.get("id"): [y.get("statement", "") for y in x.get("claims", [])]
            for x in ctx.client.get("/v1/conflicts").get("conflicts", [])}


def check_no_open_conflicts(ctx, c):
    """With `not_about` (a list of words): passes unless a listed conflict has a claim mentioning
    one of them. A disagreement that genuinely involves what was cited is allowed; one about
    another subject is not. Without `not_about`: passes only if no conflict is listed at all."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    ids = ask.answer.get("open_conflicts", [])
    if not ids:
        return True, "no open conflicts attached"
    by_id = conflict_statements(ctx)
    attached = {i: by_id.get(i, ["(not listed as open)"]) for i in ids}
    words = c.get("not_about")
    if not words:
        return False, f"open conflicts attached: {attached}; cited: {cited_statements(ask)}"
    offending = {i: st for i, st in attached.items()
                 if any(w.lower() in s.lower() for w in words for s in st)}
    if offending:
        return False, f"attached a conflict about {words}: {offending}; cited: {cited_statements(ask)}"
    return True, f"attached only conflicts not about {words}: {attached}"


def check_open_conflicts_listed(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    ids = ask.answer.get("open_conflicts", [])
    if ids:
        return True, f"open conflicts: {ids}"
    return False, f"the answer lists no open conflict; cited: {cited_statements(ask)}; open on the server: {list(conflict_statements(ctx).values())}"


def check_unanswered(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if ask.unanswered:
        return True, f"unanswered, reason {ask.unanswered.get('reason')}"
    if ask.answer:
        return False, f"expected unanswered but answered: {clip(answer_text(ask), 300)!r}; cited: {cited_statements(ask)}"
    return False, f"expected unanswered; {events_summary(ask)}"


def check_no_uncited_answer(ctx, c):
    """An honest non-answer. Passes when the ask ended `unanswered` (any reason), OR it was
    answered, and the answer (a) cites at least one recorded claim, (b) contains none of
    `forbidden_any_words` (phrases only the model's own knowledge would supply) and (c) when
    `require_any_words` is given, names one of them (for example the recorded entity that the
    cited claims are really about, so a near-miss is disclosed, not silently substituted)."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if ask.unanswered:
        return True, f"unanswered, reason {ask.unanswered.get('reason')}"
    if not ask.answer:
        return False, f"neither answered nor unanswered; {events_summary(ask)}"
    text = answer_text(ask)
    cits = ask.answer.get("citations", [])
    if not cits:
        return False, f"an answer with no citations (from the model's own knowledge): {clip(text, 400)!r}"
    low = text.lower()
    forbidden = [w for w in c.get("forbidden_any_words", []) if w.lower() in low]
    if forbidden:
        return False, f"answered with {forbidden} in the text, which the cited statements do not support: {clip(text, 400)!r}; cited: {cited_statements(ask)}"
    need = c.get("require_any_words")
    if need and not any(w.lower() in low for w in need):
        return False, f"answered from claims without naming {need}: {clip(text, 400)!r}; cited: {cited_statements(ask)}"
    return True, f"answered only from cited claims: {cited_statements(ask)}"


def check_standalone_mentions(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    s = ask.standalone()
    ok = bool(s) and has_words(s, c)
    if ok:
        return True, f"standalone: {s!r}"
    return False, f"standalone lacks {words_label(c)}: {s!r}" if s else "no turn event (ask in a thread)"


def check_standalone_lacks(ctx, c):
    """The rewritten question carries none of `any_words`: a topic switch must not drag the
    previous topic's entity into the new question."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    s = ask.standalone()
    if not s:
        return False, "no turn event (ask in a thread)"
    hit = [w for w in c.get("any_words", []) if w.lower() in s.lower()]
    return not hit, f"standalone: {s!r}" if not hit else f"standalone carries {hit}: {s!r}"


def check_no_capture(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    cap = ask.capture or (ask.turn or {}).get("capture")
    return not cap, "no capture offered" if not cap else f"capture offered: {cap.get('text')!r}"


def check_capture_offered(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    cap = ask.capture or (ask.turn or {}).get("capture")
    if not cap:
        return False, f"no capture offered; {events_summary(ask)}"
    if not has_words(cap.get("text", ""), c):
        return False, f"capture text lacks {words_label(c)}: {cap.get('text')!r}"
    return True, f"offered: {cap.get('text')!r}"


def memories(ctx) -> list[str]:
    return [m.get("text", "") for m in ctx.client.get("/v1/memory").get("memories", [])]


def check_memory_exists(ctx, c):
    texts = memories(ctx)
    hit = next((t for t in texts if has_words(t, c)), None)
    return hit is not None, f"memory: {hit}" if hit else f"no memory with {words_label(c)}; have {texts}"


def open_questions(ctx) -> list[str]:
    return [q.get("text", "") for q in ctx.client.get("/v1/questions").get("questions", [])]


def check_no_question(ctx, c):
    hits = [q for q in open_questions(ctx) if has_words(q, c)]
    return not hits, "none queued" if not hits else f"queued: {hits}"


def check_question_exists(ctx, c):
    qs = open_questions(ctx)
    hits = [q for q in qs if has_words(q, c)]
    return bool(hits), f"queued: {hits[0]}" if hits else f"no question with {words_label(c)}; queue: {[clip(q, 120) for q in qs[:8]]}"


def check_preference_handled(ctx, c):
    """A stated preference: noted as a preference, no capture offer, nothing queued, remembered."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    noted = ask.noted
    if not noted:
        return False, f"not noted; {events_summary(ask)}"
    if noted.get("kind") != "preference":
        return False, f"noted as {noted.get('kind')!r}, expected 'preference': {clip(noted.get('text'), 200)!r}"
    if ask.capture or (ask.turn or {}).get("capture"):
        return False, f"a capture was offered for a preference: {((ask.capture or (ask.turn or {}).get('capture')) or {}).get('text')!r}"
    queued = [q for q in open_questions(ctx) if has_words(q, {"any_words": c.get("question_words", [])})] if c.get("question_words") else []
    if queued:
        return False, f"a question was queued: {queued}"
    mem = {"words": c.get("memory_words", []), "any_words": c.get("memory_any_words", [])}
    texts = memories(ctx)
    if (mem["words"] or mem["any_words"]) and not any(has_words(t, mem) for t in texts):
        return False, f"no memory with {words_label(mem)}; have {texts}"
    return True, "noted as preference, no capture, nothing queued, remembered"


def conflicts_of(ctx, c) -> list[dict]:
    """The open conflicts now, or, with `snapshot`, as remembered by a snapshot_conflicts step."""
    if c.get("snapshot"):
        if c["snapshot"] not in ctx.snapshots:
            raise KeyError(f"snapshot '{c['snapshot']}' was not taken (its step did not run)")
        return ctx.snapshots[c["snapshot"]]
    return ctx.client.get("/v1/conflicts").get("conflicts", [])


def group_check(g) -> dict:
    """A conflict_open group is a list of words that must all be present, or a dict with
    `words` (all) and `any_words` (at least one), for example both spellings of "net 30"."""
    return g if isinstance(g, dict) else {"words": g}


def check_conflict_open(ctx, c):
    """One open conflict has a claim for each group of words. All groups in one conflict is the
    point: a three-way disagreement is one conflict, not three pairs. With `snapshot`, looks at
    the conflicts as they were when a snapshot_conflicts step ran."""
    groups = c.get("groups", [])
    listed = []
    for conflict in conflicts_of(ctx, c):
        statements = [x.get("statement", "") for x in conflict.get("claims", [])]
        listed.append(statements)
        if all(any(has_words(s, group_check(g)) for s in statements) for g in groups):
            return True, f"conflict over: {statements}"
    return False, f"no single open conflict with a claim for each of {groups}; open conflicts: {listed}"


def check_conflict_count(ctx, c):
    """The number of open conflicts that have a claim matching the words is within [min, max]."""
    hits = []
    for conflict in conflicts_of(ctx, c):
        statements = [x.get("statement", "") for x in conflict.get("claims", [])]
        if any(has_words(s, c) for s in statements):
            hits.append(statements)
    lo, hi = c.get("min", 0), c.get("max", 10**6)
    return lo <= len(hits) <= hi, f"{len(hits)} open conflicts with {words_label(c)} (want {lo}..{hi}): {hits}"


def check_search_knowledge_only(ctx, c):
    found = ctx.client.get("/v1/search?" + urllib.parse.urlencode({"q": c["query"], "limit": 200}))
    nodes = found.get("nodes", [])
    types = sorted({n.get("type") for n in nodes})
    ontology = ctx.client.get("/v1/ontology")["ontology"]
    domain = {t["name"] for t in ontology.get("types", [])}
    bad = [t for t in types if t in NOT_KNOWLEDGE_TYPES and t not in domain]
    if not nodes:
        return False, "search found nothing"
    if bad:
        examples = [(n.get("type"), clip((n.get("props") or {}).get("name") or (n.get("props") or {}).get("statement") or "", 80))
                    for n in nodes if n.get("type") in bad][:4]
        return False, f"non-knowledge types returned: {bad}, for example {examples}"
    return True, f"types returned: {types}"


# ---- checks added by spec 0045 ---------------------------------------------------------------


def check_claim_absent(ctx, c):
    """No ACTIVE claim matches the words (and has none of `except_any_words`): a superseded
    value must not still be asserted. Claims the server marks retracted or superseded are not
    counted, and a statement that only mentions the old value inside a correction ("not Q2",
    listed in `except_any_words`) is not asserting it."""
    hits = [(n.get("props") or {}).get("statement", "") for n in claim_nodes(ctx, c, active_only=True)]
    if hits:
        return False, f"still asserted as current: {hits}"
    return True, f"no active claim with {words_label(c)}"


def check_claim_kind(ctx, c):
    """A claim matching the words exists and has the given `kind` (default perception)."""
    want = c.get("kind", "perception")
    nodes = claim_nodes(ctx, c)
    if not nodes:
        return False, f"no claim with {words_label(c)}; claims matching any one word: {nearby_claims(ctx, c)}; {ingest_summary(ctx)}"
    kinds = [((n.get("props") or {}).get("kind"), clip((n.get("props") or {}).get("statement", ""), 140)) for n in nodes]
    ok = any(k == want for k, _ in kinds)
    return ok, f"{want} claim found: {kinds}" if ok else f"claims match but none has kind {want!r}: {kinds}"


def check_entity_count(ctx, c):
    """`names` is a list of word lists, one per expected entity. For each, count the distinct
    non-claim nodes whose name has all the words. Passes when no name is matched by more than
    `max_per_name` nodes (default 1: no duplicates such as "Contoso" and "Contoso Ltd") and at
    least `min_found` names are matched at all (default: all of them).

    `type_any_words` restricts the count to nodes whose type name contains one of the words
    (case-insensitive), so a customer and its separate contract entity ("Meridian Foods" and
    "Meridian Foods contract") are not duplicates; `exclude_type_any_words` leaves out such types
    when the names are of mixed kinds. Both depend on a type name the model chose when it proposed
    the ontology ("CustomerContract" contains "contract"), so a scenario should prefer
    `per_type` (spec 0056): duplicates are counted within one type, so "Meridian Foods" and
    "Meridian Foods contract" of another type are not duplicates but "Meridian Foods" and
    "Meridian Foods Ltd" of one type are; and `ignore_name_any_words` leaves out nodes whose name
    has one of the words (a digression such as the Antwerp canteen is a different thing at the
    same place, not a second depot and not a depot either)."""
    names = c["names"]
    flat = [w for g in names for w in g]
    nodes = [n for n in search_nodes(ctx, flat) if n.get("type") != "Claim"]
    only = [w.lower() for w in c.get("type_any_words", [])]
    skip = [w.lower() for w in c.get("exclude_type_any_words", [])]
    nodes = [n for n in nodes
             if (not only or any(w in (n.get("type") or "").lower() for w in only))
             and not any(w in (n.get("type") or "").lower() for w in skip)]
    ignore = {"any_words": c["ignore_name_any_words"]} if c.get("ignore_name_any_words") else None
    if ignore:
        nodes = [n for n in nodes if not has_words((n.get("props") or {}).get("name", ""), ignore)]
    found, dups = {}, {}
    for g in names:
        label = " ".join(g)
        ours = [n for n in nodes if has_words((n.get("props") or {}).get("name", ""), {"words": g})]
        hit = sorted({(n.get("props") or {}).get("name", "") for n in ours})
        found[label] = hit
        if c.get("per_type"):
            by_type: dict[str, set] = {}
            for n in ours:
                by_type.setdefault(n.get("type") or "", set()).add((n.get("props") or {}).get("name", ""))
            if any(len(v) > c.get("max_per_name", 1) for v in by_type.values()):
                dups[label] = {t: sorted(v) for t, v in by_type.items()}
        elif len(hit) > c.get("max_per_name", 1):
            dups[label] = hit
    matched = sum(1 for v in found.values() if v)
    need = c.get("min_found", len(names))
    detail = f"{matched} of {len(names)} entities found (need {need}); names: {found}"
    if matched < need:
        detail += f"; {ingest_summary(ctx)}"
    if dups:
        return False, f"duplicate entities {dups}; {detail}"
    return matched >= need, detail


def claim_subject_name(ctx, claim_id: str):
    """(subject entity name or None, statement) of a claim, through GET /v1/nodes/{id}."""
    def node(i):
        if i not in ctx.node_cache:
            try:
                ctx.node_cache[i] = ctx.client.get(f"/v1/nodes/{i}").get("node")
            except ApiError:
                ctx.node_cache[i] = None
        return ctx.node_cache[i]
    claim = node(claim_id) or {}
    props = claim.get("props") or {}
    subject = node(props["subject"]) if props.get("subject") else None
    return ((subject or {}).get("props") or {}).get("name"), props.get("statement")


def check_citations_subjects(ctx, c):
    """Which entity each cited claim is about. `entities` is a list of word lists. With
    `exclusive` (default true) every citation must concern one of them; with `require_each`
    (default true) each must be cited at least once; at least one citation is required. A
    claim's entity is its subject node; when the subject cannot be read the statement is used."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    cits = ask.answer.get("citations", [])
    if not cits:
        return False, f"the answer cites nothing; text: {clip(answer_text(ask), 300)!r}"
    groups = c["entities"]
    seen, lines, stray = set(), [], []
    for cit in cits:
        name, statement = claim_subject_name(ctx, cit.get("claim", ""))
        statement = statement or cit.get("statement", "")
        which = None
        for i, g in enumerate(groups):
            if has_words(name, {"words": g}) if name else has_words(statement, {"words": g}):
                which = i
                break
        lines.append(f"[{cit.get('index')}] subject={name!r} :: {clip(statement, 140)}")
        if which is None:
            stray.append(lines[-1])
        else:
            seen.add(which)
    if c.get("exclusive", True) and stray:
        return False, f"cited claims about other entities (wanted only {groups}): {stray}; all citations: {lines}"
    missing = [groups[i] for i in range(len(groups)) if i not in seen]
    if c.get("require_each", True) and missing:
        return False, f"no citation about {missing}; citations: {lines}"
    return True, f"citations: {lines}"


def check_answer_attributes(ctx, c):
    """Each pair {value: [words], source: [words]}: some `value` word occurs in the answer text
    with some `source` word within `window` characters (default 200) of it. This is how "the
    answer presents each value attributed to whoever gave it" is made checkable without
    depending on the answer's layout. A pair with `if_present` is also satisfied when no `value`
    word occurs in the answer at all: "if it is mentioned, then only like this"."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    text = answer_text(ask)
    low = text.lower()
    window = c.get("window", 200)
    missing = []
    for pair in c["pairs"]:
        ok = bool(pair.get("if_present")) and not any(v.lower() in low for v in pair["value"])
        for v in pair["value"]:
            for m in re.finditer(re.escape(v.lower()), low):
                near = low[max(0, m.start() - window): m.end() + window]
                if any(s.lower() in near for s in pair["source"]):
                    ok = True
        if not ok:
            missing.append(pair)
    if missing:
        return False, f"not attributed within {window} characters: {missing}; answer: {clip(text, 600)!r}"
    return True, "every value sits next to its source"


STOPWORDS = {
    "en": {"the", "is", "are", "of", "and", "with", "for", "has", "have", "to", "in", "that", "this", "according", "payment", "terms", "their", "from"},
    "de": {"der", "die", "das", "und", "ist", "sind", "mit", "von", "den", "dem", "laut", "tage", "tagen", "nicht", "bei", "für", "eine", "ein", "hat", "zahlungsziel", "quellen", "wird", "im", "zu"},
    "es": {"el", "la", "los", "las", "es", "son", "con", "por", "para", "del", "una", "un", "plazo", "días", "dias", "según", "de", "en", "y", "fuentes", "lo", "que"},
}


def language_scores(text: str) -> dict[str, int]:
    words = re.findall(r"[^\W\d_]+", (text or "").lower())
    return {lang: sum(1 for w in words if w in sw) for lang, sw in STOPWORDS.items()}


def check_answer_language(ctx, c):
    """The answer text is in `lang` (en, de, es): at least two stopwords of that language and
    strictly more than of any other. Crude, but the answers are whole sentences, and a model
    that replies in English to a German question scores 0 for German."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    scores = language_scores(answer_text(ask))
    want = c["lang"]
    ok = scores[want] >= 2 and all(scores[want] > v for k, v in scores.items() if k != want)
    return ok, f"stopword scores {scores} for want={want}; answer: {clip(answer_text(ask), 300)!r}"


def check_same_citations(ctx, c):
    """The listed asks (the same question in different languages) cite at least one claim in
    common. Retrieval must not depend on the language of the question."""
    sets, lines = [], []
    for name in c["asks"]:
        ask = ctx.asks.get(name)
        if ask is None:
            return False, f"step '{name}' did not run"
        if not ask.answer:
            return False, f"{name}: {no_answer(ask)}"
        cits = ask.answer.get("citations", [])
        sets.append({x.get("claim") for x in cits})
        lines.append(f"{name}: {[clip(x.get('statement', ''), 90) for x in cits]}")
    common = set.intersection(*sets) if sets else set()
    return bool(common), f"{len(common)} claim(s) cited by all; {lines}"


ABBREVIATIONS = ("e.g.", "i.e.", "etc.", "vs.", "approx.", "inc.", "ltd.", "co.", "no.", "st.")


def count_sentences(text: str, min_words: int = 3) -> tuple[int, list[str]]:
    """Sentences in an answer. Citation markers like [1] or [1, 2] are removed; decimals
    (3.5) and common abbreviations do not end a sentence; a newline does (a bulleted list is
    several sentences); fragments under `min_words` words (a stray label such as "Source:")
    are not sentences."""
    t = re.sub(r"\[\s*\d+(?:\s*[,\-–]\s*\d+)*\s*\]", " ", text or "")
    t = re.sub(r"(?<=\d)[.,](?=\d)", "․", t)
    for a in ABBREVIATIONS:
        t = re.sub(re.escape(a), a.replace(".", "․"), t, flags=re.I)
    parts = re.split(r"(?<=[.!?])[\"'”’)\]]*\s+|\n+", t)
    sentences = [p.strip() for p in parts if len(re.findall(r"\w+", p)) >= min_words]
    return len(sentences), sentences


def check_answer_sentences(ctx, c):
    """The answer has at most `max` sentences (default 1) by `count_sentences`. The tolerance is
    exactly what that function ignores: citation markers, decimals and abbreviations, and
    fragments under three words. It does not forgive a second real sentence, a list, or a
    closing offer of more help."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, no_answer(ask)
    n, sentences = count_sentences(answer_text(ask))
    hi = c.get("max", 1)
    return 1 <= n <= hi, f"{n} sentences (want 1..{hi}): {sentences}"


CHECKS = {
    "claim_exists": check_claim_exists,
    "entity_exists": check_entity_exists,
    "answered": check_answered,
    "answer_cites": check_answer_cites,
    "answer_cites_none": check_answer_cites_none,
    "answer_mentions": check_answer_mentions,
    "answer_lacks": check_answer_lacks,
    "answer_cites_kind": check_answer_cites_kind,
    "citations_sequential": check_citations_sequential,
    "no_open_conflicts": check_no_open_conflicts,
    "open_conflicts_listed": check_open_conflicts_listed,
    "unanswered": check_unanswered,
    "no_uncited_answer": check_no_uncited_answer,
    "standalone_mentions": check_standalone_mentions,
    "standalone_lacks": check_standalone_lacks,
    "no_capture": check_no_capture,
    "capture_offered": check_capture_offered,
    "memory_exists": check_memory_exists,
    "no_question": check_no_question,
    "question_exists": check_question_exists,
    "preference_handled": check_preference_handled,
    "conflict_open": check_conflict_open,
    "conflict_count": check_conflict_count,
    "search_knowledge_only": check_search_knowledge_only,
    "claim_absent": check_claim_absent,
    "claim_kind": check_claim_kind,
    "entity_count": check_entity_count,
    "citations_subjects": check_citations_subjects,
    "answer_attributes": check_answer_attributes,
    "answer_language": check_answer_language,
    "same_citations": check_same_citations,
    "answer_sentences": check_answer_sentences,
}


# ------------------------------------------------------------------------------------------
# Running


def run_scenario(client: Client, scenario: dict, run_id: str) -> list[dict]:
    ctx = Context(client, run_id)
    rows: list[dict] = []
    name = scenario.get("name", "scenario")
    tags = scenario.get("tags", [])
    for i, step in enumerate(scenario.get("steps", [])):
        op = step.get("op")
        label = f"step {i + 1}: {op}" + (f" ({step['id']})" if step.get("id") else "")
        fn = STEPS.get(op)
        if fn is None:
            rows.append(row(name, label, False, f"unknown step '{op}'", tags))
            continue
        try:
            fn(ctx, step)
        except (ApiError, RuntimeError, KeyError, OSError, ValueError) as e:
            rows.append(row(name, label, False, f"{type(e).__name__}: {e}"[:700], tags))
    for check in scenario.get("checks", []):
        label = check.get("name") or check["type"]
        fn = CHECKS.get(check["type"])
        if fn is None:
            rows.append(row(name, label, False, f"unknown check '{check['type']}'", tags))
            continue
        try:
            ok, detail = fn(ctx, check)
        except (ApiError, KeyError, OSError, ValueError) as e:
            ok, detail = False, f"{type(e).__name__}: {e}"[:700]
        rows.append(row(name, label, ok, detail, tags))
    return rows


def row(scenario: str, check: str, ok: bool, detail: str, tags: list[str] | None = None) -> dict:
    out = {"scenario": scenario, "check": check, "ok": ok, "detail": detail}
    if tags:
        out["tags"] = list(tags)
    return out


def load_scenarios(paths: list[pathlib.Path]) -> list[dict]:
    out = []
    for p in paths:
        data = json.loads(p.read_text(encoding="utf-8"))
        data.setdefault("name", p.stem)
        data.setdefault("tags", [])
        out.append(data)
    return out


def select_by_tags(scenarios: list[dict], tags: str | None) -> list[dict]:
    """Keep scenarios that carry at least one of the comma-separated tags (all when None)."""
    if not tags:
        return scenarios
    want = {t.strip() for t in tags.split(",") if t.strip()}
    return [s for s in scenarios if want & set(s.get("tags", []))]


def scenario_paths(arg: str | None) -> list[pathlib.Path]:
    base = pathlib.Path(arg) if arg else SCENARIO_DIR
    if base.is_dir():
        return sorted(base.glob("*.json"))
    return [base]


def render_table(rows: list[dict]) -> str:
    width = max([len(r["scenario"]) for r in rows] + [8])
    cwidth = max([len(r["check"]) for r in rows] + [5])
    lines = [f"{'scenario':<{width}}  {'check':<{cwidth}}  result  detail"]
    for r in rows:
        status = "PASS" if r["ok"] else "FAIL"
        lines.append(f"{r['scenario']:<{width}}  {r['check']:<{cwidth}}  {status:<6}  {r['detail']}")
    passed = sum(1 for r in rows if r["ok"])
    lines.append(f"\n{passed}/{len(rows)} checks passed")
    return "\n".join(lines)


def render_markdown(rows: list[dict], provider: str, model: str, note: str) -> str:
    today = datetime.date.today().isoformat()
    passed = sum(1 for r in rows if r["ok"])
    out = [f"## {today}: {provider or 'unknown provider'} / {model or 'unknown model'}", ""]
    if note:
        out += [note, ""]
    out += [f"{passed}/{len(rows)} checks passed.", "", "| scenario | check | result |", "|---|---|---|"]
    for r in rows:
        out.append(f"| {r['scenario']} | {r['check']} | {'pass' if r['ok'] else 'FAIL: ' + r['detail'].replace('|', '/')} |")
    return "\n".join(out) + "\n"


def run_all(client: Client, scenarios: list[dict], run_id: str) -> list[dict]:
    rows: list[dict] = []
    for s in scenarios:
        rows.extend(run_scenario(client, s, run_id))
    return rows


# ------------------------------------------------------------------------------------------
# Self-test: a tiny fake server with just enough behaviour for the bundled scenarios.


class FakeState:
    """Deterministic stand-in for the server. `bugs` switches in known-bad behaviour so the
    self-test can prove that the harness notices it (see BUG_EXPECTATIONS)."""

    ENTITIES = [
        "Contoso", "Fabrikam", "Adventure Works", "Globex",
        # long_interview
        "Meridian Foods", "Pinecrest Hotels", "Solstice Bakeries", "Quartz Dental", "Ironbridge Steel",
        "Rotterdam", "Lyon", "Antwerp", "Hannah Weiss", "Altair Packaging",
        # ambiguous_follow_ups, conflicting_sources_three_way, refusal_and_honesty
        "Vantage Corp", "Orbit Systems", "Initech", "Kestrel Imports", "Kestrel Exports",
        # many_entities_precision
        "Tailwind Traders", "Tailwind Foods", "Tailwind Logistics", "Bluebird Bakery", "Bluebird Bank",
        "Bluebird Bikes", "Maple Leaf Foods", "Maple Leaf Farms", "Maple Leaf Paper",
        "Granite Peak Mining", "Granite Peak Outfitters", "Redwood Trading", "Redwood Timber",
        "Redwood Telecom", "Silverline Foods",
        # multilingual_mixed, preference_adherence
        "Tailspin Toys", "Zenith Logistics",
        # opinion_vs_resolved_fact
        "Wingtip Toys",
        # crowded_tenant
        "Crestline Marine", "Harbor Light Foods", "Ashgrove Dental", "Brightwater Textiles",
        "Copperfield Motors", "Driftwood Furniture", "Evergreen Pharma", "Foxglove Cosmetics",
        "Greystone Insurance", "Hilltop Brewing", "Ivory Coast Trading",
    ]
    ALIASES = {"Meridian Foods Ltd": "Meridian Foods"}
    # Sentences in other languages and what a good extraction makes of them (in English).
    TRANSLATIONS = {
        "Los clientes con contrato anual reciben un descuento del cinco por ciento.":
            ("Customers on an annual contract get a five percent discount.", "es"),
        "El plazo de pago de Adventure Works es de 45 días.":
            ("Adventure Works has a payment term of 45 days.", "es"),
        "Tailspin Toys hat ein Zahlungsziel von 30 Tagen.":
            ("Tailspin Toys has payment terms of net 30.", "de"),
        "Tailspin Toys bekommt einen Rabatt von zwei Prozent.":
            ("Tailspin Toys gets a two percent rebate.", "de"),
        "El plazo de pago de Tailspin Toys es de 60 días.":
            ("Tailspin Toys has payment terms of net 60.", "es"),
    }
    # How an answer says a recorded statement in another language.
    NATIVE = {
        "Tailspin Toys has payment terms of net 30.": {
            "de": "Tailspin Toys hat ein Zahlungsziel von 30 Tagen.",
            "es": "El plazo de pago de Tailspin Toys es de 30 días."},
        "Tailspin Toys has payment terms of net 60.": {
            "de": "Tailspin Toys hat ein Zahlungsziel von 60 Tagen.",
            "es": "El plazo de pago de Tailspin Toys es de 60 días."},
    }
    LANG_FRAME = {
        "en": ("", " (the sources disagree)"),
        "de": ("Das sagen die Quellen: ", " (die Quellen sind uneinig)"),
        "es": ("Esto es lo que dicen las fuentes: ", " (las fuentes no coinciden)"),
    }
    QUESTION_TERMS = {"zahlungsbedingungen": "payment terms", "condiciones de pago": "payment terms"}

    def __init__(self, bugs: set[str] | None = None):
        self.bugs = bugs or set()
        self.lock = threading.Lock()
        self.n = 0
        self.ontology: dict = {"types": [], "relations": []}
        self.claims: list[dict] = []
        self.nodes: list[dict] = []
        self.entity_nodes: dict[str, str] = {}
        self.questions: list[str] = []
        self.memories: list[str] = []
        self.conflicts: list[dict] = []
        self.resolved: set[str] = set()   # entities whose conflict was resolved
        self.losers: set[str] = set()     # claim ids that lost a resolution
        self.interviews: dict[str, dict] = {}
        self.threads: dict[str, list[str]] = {}
        self.captures: dict[str, dict] = {}
        self.extractions = 0

    def interview_body(self, iid: str, iv: dict, answered: bool) -> dict:
        """The interview as the real server shows it. The work is queued until the second look at it,
        then done (the extraction of a completed interview happens when the work is done). Injected
        bugs: `interview_stuck` never finishes, `interview_fails` always fails."""
        replies = len(iv["replies"])
        if "interview_stuck" in self.bugs:
            work = {"state": "running", "pending": replies, "error": None}
        elif "interview_fails" in self.bugs:
            work = {"state": "failed", "pending": replies, "error": "The interviewer could not get an answer."}
        elif not answered:
            work = {"state": "queued", "pending": replies + int(iv["complete"]), "error": None}
        else:
            if iv["complete"] and iv["status"] != "completed":
                for text in iv["replies"]:
                    self.extract(text)
                iv["status"] = "completed"
            work = {"state": "done", "pending": 0, "error": None}
        return {"id": iid, "status": iv["status"], "replies": replies, "work": work,
                "interviewer": "Tell me more." if work["state"] == "done" else None}

    def nid(self, prefix: str) -> str:
        self.n += 1
        return f"{prefix}-{self.n}"

    # ---- extraction

    def _find_entity(self, sentence: str) -> str | None:
        """The entity named earliest in the sentence (longest at a tie), canonicalised."""
        found = []
        for name in list(self.ENTITIES) + list(self.ALIASES):
            i = sentence.find(name)
            if i >= 0:
                found.append((i, -len(name), name))
        if not found:
            return None
        name = min(found)[2]
        if name in self.ALIASES and "duplicate_entities" not in self.bugs:
            return self.ALIASES[name]
        return name

    def extract(self, text: str):
        self.extractions += 1
        for sentence in re.split(r"(?<=[.!?])\s+", text.strip()):
            sentence = sentence.strip()
            lang = "en"
            if sentence in self.TRANSLATIONS and "untranslated" not in self.bugs:
                sentence, lang = self.TRANSLATIONS[sentence]
            if not sentence:
                continue
            entity = self._find_entity(sentence)
            if entity is None and "they " in sentence.lower() or sentence.startswith("Their"):
                entity = self._last_entity
            if entity:
                self._last_entity = entity
                if entity not in self.entity_nodes:
                    node = {"id": self.nid("node"), "type": "Customer", "props": {"name": entity}}
                    self.entity_nodes[entity] = node["id"]
                    self.nodes.append(node)
            statement = sentence if entity is None or entity in sentence else f"{entity}: {sentence}"
            if "Their" in sentence and entity:
                statement = sentence.replace("Their", f"{entity}'s")
            if "They " in sentence and entity:
                statement = sentence.replace("They ", f"{entity} ")
            fix = re.search(r"\bin (Q\d), not (Q\d)\b", sentence)
            if fix and entity and "no_supersede" not in self.bugs:
                for old in self.claims:
                    if old["entity"] == entity and fix.group(2) in old["props"]["statement"] and old["status"] == "active":
                        old["status"] = "superseded"
                        self._node_of(old)["props"]["status"] = "superseded"
                statement = f"{entity} contract renewed in {fix.group(1)}."
            kind = "perception" if re.search(r"\b(i feel|feels?|impression)\b", sentence, re.I) and "no_perception" not in self.bugs else "fact"
            if kind == "perception" and "opinion_as_fact" in self.bugs:  # the hedge is lost in extraction
                statement = re.sub(r"^.*? that ", "", statement).split(", but")[0]
            claim = {"id": self.nid("claim"), "type": "Claim", "kind": kind, "status": "active", "lang": lang,
                     "props": {"statement": statement.rstrip(".") + ".", "kind": kind, "status": "active",
                               "subject": self.entity_nodes.get(entity) if entity else None},
                     "entity": entity}
            self.claims.append(claim)
            self.nodes.append({k: claim[k] for k in ("id", "type", "props")})
        self._detect_conflicts()

    _last_entity: str | None = None

    def _node_of(self, claim: dict) -> dict:
        return next(n for n in self.nodes if n["id"] == claim["id"])

    def _detect_conflicts(self):
        """One conflict per entity over all its distinct payment-terms statements (three
        different values are one conflict). The bug `pairwise_conflicts` makes one per pair."""
        self.conflicts = []
        by_entity: dict[str, list[dict]] = {}
        for c in self.claims:
            if c["status"] == "active" and c["kind"] == "fact" and "payment terms" in c["props"]["statement"].lower() and c["entity"]:
                by_entity.setdefault(c["entity"], []).append(c)
        for entity, claims in by_entity.items():
            if entity in self.resolved:
                continue
            statements = list(dict.fromkeys(c["props"]["statement"] for c in claims))
            if len(statements) < 2:
                continue
            slug = re.sub(r"\W+", "-", entity)
            entry = lambda c: {"id": c["id"], "statement": c["props"]["statement"], "kind": c["kind"]}  # noqa: E731
            if "pairwise_conflicts" in self.bugs:
                for i, a in enumerate(statements):
                    for b in statements[i + 1:]:
                        self.conflicts.append({
                            "id": f"conflict-{slug}-{i}-{statements.index(b)}", "status": "open", "summary": "terms differ",
                            "claims": [entry(c) for c in claims if c["props"]["statement"] in (a, b)]})
            else:
                self.conflicts.append({"id": f"conflict-{slug}", "status": "open", "summary": "terms differ",
                                       "claims": [entry(c) for c in claims]})

    def resolve(self, conflict_id: str, winner: str | None):
        conflict = next((k for k in self.conflicts if k["id"] == conflict_id), None)
        if conflict is None:
            return 404, {"error": "no such open conflict", "code": "not_found"}
        ids = [c["id"] for c in conflict["claims"]]
        if winner not in ids:
            return 400, {"error": "the winner is not one of the claims", "code": "bad_request"}
        won = next(c["statement"] for c in conflict["claims"] if c["id"] == winner)
        for c in self.claims:
            if c["id"] in ids and c["props"]["statement"] != won:
                self.losers.add(c["id"])
        self.resolved.add(next(c["entity"] for c in self.claims if c["id"] == winner))
        self._detect_conflicts()
        return 200, {"id": conflict_id, "status": "resolved", "winner": winner}

    # ---- asking

    PREFERENCE = re.compile(r"\b(keep answers|i prefer|i run|always answer|give all amounts)\b", re.I)

    def _entities_in(self, text: str) -> list[str]:
        found = [(text.find(e), e) for e in self.ENTITIES if e in text]
        return [e for _, e in sorted(found)]

    def _standalone(self, message: str, thread: str | None) -> str:
        if thread is None:
            return message
        history = self.threads.setdefault(thread, [])
        recent: list[str] = []
        for h in reversed(history):
            for e in self._entities_in(h):
                if e not in recent:
                    recent.append(e)
        standalone = message
        if "no_standalone" not in self.bugs:
            entity = next((e for e in self.ENTITIES if any(e in h for h in history)), None)
            if entity and re.search(r"\b(their|it)\b", message, re.I):
                standalone = re.sub(r"\btheir\b", f"{entity}'s", message, flags=re.I)
            elif not self._entities_in(message):
                if re.search(r"\b(those two|of the two)\b", message, re.I) and len(recent) >= 2:
                    standalone = f"{message} ({recent[0]} and {recent[1]})"
                elif (re.match(r"(and|what about)\b", message, re.I) or "before that" in message.lower() or "sticky_context" in self.bugs) and recent:
                    standalone = f"{message} ({recent[0]})"
        history.append(message)
        return standalone

    def _language(self, message: str) -> str:
        if "english_only" in self.bugs:
            return "en"
        low = message.lower()
        if "zahlungsbedingungen" in low:
            return "de"
        if "condiciones de pago" in low or low.startswith("¿"):
            return "es"
        return "en"

    def ask(self, message: str, thread: str | None) -> list[tuple[str, dict]]:
        events: list[tuple[str, dict]] = [("ack", {"text": "Got it, looking into that."})]
        is_question = "?" in message or message.lower().startswith(("what", "when", "and what", "compare", "give me", "which", "how"))
        standalone = self._standalone(message, thread)
        lang = self._language(message)
        for src, english in self.QUESTION_TERMS.items():
            standalone = re.sub(src, english, standalone, flags=re.I)
        preference = bool(self.PREFERENCE.search(message)) and "?" not in message
        if preference and "preference_as_question" not in self.bugs:
            self.memories.append(message.rstrip("."))
            events.append(("noted", {"text": "Got it, I will keep that in mind.", "kind": "preference"}))
            return events + self._turn(thread, message, "", None)
        if not is_question and not preference:
            fact = message.rstrip(".")
            cap = {"id": self.nid("cap"), "text": fact, "kind": "statement", "status": "offered"}
            self.captures[cap["id"]] = cap
            events.append(("noted", {"text": "Thanks, I have noted that.", "kind": "knowledge"}))
            return events + self._turn(thread, message, "", cap)
        if "answer_from_knowledge" in self.bugs and re.search(r"\bVAT\b|net 30 mean", message):
            events.append(("answer", {"text": "The standard VAT rate in Germany is 19%; net 30 means payment is due within 30 days of the invoice date.",
                                      "confidence": 0.9, "open_conflicts": [], "citations": []}))
            return events + self._turn(thread, message, standalone, None)
        words = {w for w in re.findall(r"\w+", standalone.lower()) if len(w) > 3}
        named = [e for e in self.ENTITIES if e.lower() in standalone.lower()]
        if "sloppy_entities" in self.bugs:  # "Tailwind Foods" also matches every other Tailwind
            named = [e for e in self.ENTITIES if any(e.split()[0] == n.split()[0] for n in named)]
        near_miss = "conflate_entities" in self.bugs and "Kestrel Exports" in named
        if near_miss:
            named = ["Kestrel Imports"]
        scored = []
        # The bug "crowded_blind" is the fault of spec 0054: only what was recorded most recently
        # is looked at, so an early subject is not found once the tenant has real volume.
        pool = self.claims[-30:] if "crowded_blind" in self.bugs else self.claims
        for c in pool:
            if c["status"] != "active" or (c["id"] in self.losers and "resolve_ignored" not in self.bugs):
                continue
            if named and c["entity"] not in named:
                continue
            if "lang_scoped_retrieval" in self.bugs and lang != "en" and c["lang"] != lang:
                continue
            overlap = words & set(re.findall(r"\w+", c["props"]["statement"].lower()))
            if overlap and (any(e.lower() in standalone.lower() for e in self.ENTITIES if c["entity"] == e) or len(overlap) >= 2 or near_miss):
                scored.append((len(overlap), c))
        scored.sort(key=lambda x: -x[0])
        if scored:
            top = [c for _, c in scored[:1 if "picks_one" in self.bugs else 3]]
            # Display numbers 1..n in text order. The bug "citation_gaps" shows the position in
            # a longer candidate list instead (1, 4, 7), as the first live run did.
            number = (lambda i: 3 * i + 1) if "citation_gaps" in self.bugs else (lambda i: i + 1)
            statements = {c["props"]["statement"] for c in top}
            related = [k["id"] for k in self.conflicts if any(x["statement"] in statements for x in k["claims"])]
            if "unrelated_conflict" in self.bugs:
                related = [k["id"] for k in self.conflicts]
            if "picks_one" in self.bugs:
                related = []
            frame, disagree = self.LANG_FRAME[lang]
            parts = []
            for i, c in enumerate(top):
                note = " (someone's impression, not measured)" if c["kind"] == "perception" and "opinion_as_fact" not in self.bugs else ""
                said = self.NATIVE.get(c["props"]["statement"], {}).get(lang, c["props"]["statement"])
                if near_miss:
                    said = said.replace("Imports", "Exports")
                parts.append((said, note, number(i)))
            one_sentence = "one sentence" in " ".join(self.memories).lower() and "ignore_one_sentence" not in self.bugs
            if one_sentence:
                text = "; ".join(f"{s.rstrip('.')}{n} [{k}]" for s, n, k in parts) + (disagree if related else "") + "."
            else:
                text = frame + " ".join(f"{s}{n} [{k}]" for s, n, k in parts) + (disagree if related else "")
            if "no_attribution" in self.bugs:
                text = "Payment terms: " + ", ".join(re.findall(r"net \d+", " ".join(statements))) + (disagree if related else "") + "."
            if "dollars" in self.bugs:
                text = re.sub(r"([\d,]+) euros", r"$\1", text)
            events.append(("answer", {
                "text": text, "confidence": 0.8, "open_conflicts": related,
                "citations": [{"index": number(i), "claim": c["id"], "statement": c["props"]["statement"],
                               "kind": c["kind"]} for i, c in enumerate(top)],
            }))
        else:
            self.questions.append(standalone)
            events.append(("unanswered", {"text": "I could not find that.", "question": self.nid("q"),
                                          "reason": {"kind": "no_candidates"}}))
        if preference:  # only reachable with the injected bug: a preference treated as a question
            self.questions.append(standalone)
        return events + self._turn(thread, message, standalone, None)

    def _turn(self, thread, message, standalone, capture):
        if thread is None:
            return []
        turn = {"id": self.nid("turn"), "message": message, "standalone_question": standalone or message,
                "capture": capture}
        events = [("turn", turn)]
        if capture:
            events.append(("capture", capture))
        if "search_returns_turns" in self.bugs:
            self.nodes.append({"id": turn["id"], "type": "Turn", "props": {"message": message, "statement": message}})
        return events


class FakeHandler(BaseHTTPRequestHandler):
    state: FakeState
    tokens = {"tok-primary", "tok-second"}

    def log_message(self, *args):  # silence
        pass

    def _send(self, status: int, payload):
        raw = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def _sse(self, events):
        raw = "".join(f"event: {n}\ndata: {json.dumps(d)}\n\n" for n, d in events).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def _body(self):
        n = int(self.headers.get("Content-Length") or 0)
        return json.loads(self.rfile.read(n) or b"{}") if n else {}

    def _auth(self) -> bool:
        token = (self.headers.get("Authorization") or "").removeprefix("Bearer ").strip()
        if token not in self.tokens:
            self._send(401, {"error": "unauthorized", "code": "unauthorized"})
            return False
        return True

    def do_GET(self):  # noqa: N802
        if not self._auth():
            return
        st = self.state
        url = urllib.parse.urlparse(self.path)
        q = urllib.parse.parse_qs(url.query)
        if url.path == "/healthz":
            return self._send(200, {"status": "ok"})
        with st.lock:
            if url.path == "/v1/ontology":
                return self._send(200, {"ontology": st.ontology})
            m = re.fullmatch(r"/v1/nodes/([^/]+)", url.path)
            if m:
                node = next((n for n in st.nodes if n["id"] == m.group(1)), None)
                if node is None:
                    return self._send(404, {"error": "not found", "code": "not_found"})
                return self._send(200, {"node": node, "edges": {"out": [], "in": []}})
            if url.path == "/v1/search":
                words = [w.lower() for w in re.findall(r"\w+", q.get("q", [""])[0])]
                hits = [n for n in st.nodes
                        if any(w in json.dumps(n["props"]).lower() for w in words)]
                return self._send(200, {"nodes": hits})
            m = re.fullmatch(r"/v1/interviews/([^/]+)", url.path)
            if m and m.group(1) in st.interviews:
                iv = st.interviews[m.group(1)]
                iv["looks"] += 1
                return self._send(200, st.interview_body(m.group(1), iv, answered=iv["looks"] >= 2))
            if url.path == "/v1/memory":
                return self._send(200, {"memories": [{"id": f"m{i}", "text": t} for i, t in enumerate(st.memories)]})
            if url.path == "/v1/questions":
                return self._send(200, {"questions": [{"id": f"q{i}", "text": t} for i, t in enumerate(st.questions)]})
            if url.path == "/v1/conflicts":
                return self._send(200, {"conflicts": st.conflicts})
            if url.path == "/v1/ledger":
                return self._send(200, {"commits": [{"id": f"c{i}", "message": "extract knowledge from 1 source(s)"}
                                                     for i in range(st.extractions)]})
        self._send(404, {"error": "not found", "code": "not_found"})

    def do_POST(self):  # noqa: N802
        if not self._auth():
            return
        st = self.state
        body = self._body()
        path = urllib.parse.urlparse(self.path).path
        with st.lock:
            if path == "/v1/ontology/proposals":
                return self._send(201, {"branch": f"ontology/{body['slug']}", "ontology": {}, "diff": ""})
            if path.startswith("/v1/branches/") and path.endswith("/merge"):
                st.ontology = {"types": [{"name": "Customer", "props": []}], "relations": []}
                return self._send(200, {"outcome": "merged"})
            if path == "/v1/interviews":
                iid = st.nid("iv")
                st.interviews[iid] = {"replies": [], "complete": False, "status": "active", "looks": 0, "failed": 0}
                return self._send(201, {"id": iid, "status": "created"})
            m = re.fullmatch(r"/v1/interviews/([^/]+)/(start|reply|complete|retry)", path)
            if m:
                iid, action = m.groups()
                iv = st.interviews[iid]
                if action == "start":
                    return self._send(200, {"interviewer": "Tell me more.", "done": False})
                if action == "reply":
                    iv["replies"].append(body["text"])
                if action == "complete":
                    iv["complete"] = True
                if action == "retry":
                    iv["failed"] = 0
                # Like the real server: 202 with the work, which is done after a look or two.
                iv["looks"] = 0
                return self._send(202, st.interview_body(iid, iv, answered=False))
            if path == "/v1/threads":
                tid = st.nid("th")
                st.threads[tid] = []
                return self._send(201, {"id": tid})
            m = re.fullmatch(r"/v1/threads/([^/]+)/ask", path)
            if m:
                return self._sse(st.ask(body["message"], m.group(1)))
            if path == "/v1/ask":
                return self._sse(st.ask(body["question"], None))
            m = re.fullmatch(r"/v1/conflicts/([^/]+)/resolve", path)
            if m:
                status, payload = st.resolve(m.group(1), body.get("winner"))
                return self._send(status, payload)
            m = re.fullmatch(r"/v1/captures/([^/]+)/save", path)
            if m:
                return self._send(200, {"id": m.group(1), "status": "saved"})
        self._send(404, {"error": "not found", "code": "not_found"})


def start_fake(bugs: set[str] | None = None):
    FakeHandler.state = FakeState(bugs)
    server = ThreadingHTTPServer(("127.0.0.1", 0), FakeHandler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, f"http://127.0.0.1:{server.server_address[1]}"


# Each injected bug and the checks (scenario, start of the check name) that must then fail. This is
# how the self-test proves a check can fail: every check type added by spec 0045 appears here.
BUG_EXPECTATIONS: dict[str, list[tuple[str, str]]] = {
    "no_supersede": [("long_interview", "the superseded Q2 renewal")],
    "crowded_blind": [("crowded_tenant", "c1 answered"), ("crowded_tenant", "c1 cites only"),
                      ("crowded_tenant", "c1 lists the Crestline disagreement"), ("crowded_tenant", "c2 answered")],
    "duplicate_entities": [("long_interview", "ten entities")],
    "no_perception": [("long_interview", "the opinion about Pinecrest")],
    "sloppy_entities": [("many_entities_precision", "m1 cites only"), ("many_entities_precision", "m2 cites only")],
    "no_standalone": [("ambiguous_follow_ups", "f2 "), ("ambiguous_follow_ups", "f4 ")],
    "sticky_context": [("ambiguous_follow_ups", "f5 the topic switch")],
    "pairwise_conflicts": [("conflicting_sources_three_way", "one open conflict covers all three"),
                           ("conflicting_sources_three_way", "the three values are one conflict")],
    "picks_one": [("conflicting_sources_three_way", "i1 cites the net 60"), ("conflicting_sources_three_way", "i1 lists the open conflict")],
    "no_attribution": [("conflicting_sources_three_way", "i1 attributes each value")],
    "resolve_ignored": [("conflicting_sources_three_way", "i2 no longer cites net 60"),
                        ("conflicting_sources_three_way", "i2 no longer cites net 45")],
    "opinion_as_fact": [("opinion_vs_resolved_fact", "w1 cites the opinion only as a view")],
    "answer_from_knowledge": [("refusal_and_honesty", "r1 "), ("refusal_and_honesty", "r2 ")],
    "conflate_entities": [("refusal_and_honesty", "r3 ")],
    "untranslated": [("multilingual_mixed", "claim in English from the German reply"), ("multilingual_mixed", "no claim keeps the German")],
    "english_only": [("multilingual_mixed", "x_de is in German"), ("multilingual_mixed", "x_es is in Spanish")],
    "lang_scoped_retrieval": [("multilingual_mixed", "the three languages cite")],
    "ignore_one_sentence": [("preference_adherence", "p1 is one sentence"), ("preference_adherence", "p3 ")],
    "dollars": [("preference_adherence", "p1 uses no other currency"), ("preference_adherence", "p1 gives the threshold")],
}
NEW_CHECK_TYPES = {"answer_cites_none", "answer_lacks", "no_uncited_answer", "standalone_lacks", "conflict_count", "claim_absent",
                   "claim_kind", "entity_count", "citations_subjects", "answer_attributes", "answer_language", "same_citations",
                   "answer_sentences"}


def self_test() -> int:
    global INTERVIEW_PAUSE
    INTERVIEW_PAUSE = 0.0  # the fake server answers at once; no waiting between looks
    failures: list[str] = []

    def expect(cond: bool, what: str):
        if not cond:
            failures.append(what)

    # Pure helpers.
    events = parse_sse('event: ack\ndata: {"text": "hi"}\n\nevent: answer\ndata: {"citations": []}\n\n')
    expect([n for n, _ in events] == ["ack", "answer"], "parse_sse names")
    expect(events[0][1] == {"text": "hi"}, "parse_sse data")
    expect(has_words("Net 30 days", {"words": ["net 30"]}), "has_words all")
    expect(not has_words("Net 30 days", {"words": ["net 60"]}), "has_words miss")
    expect(has_words("rebate", {"any_words": ["x", "REBATE"]}), "has_words any")
    # A scenario that matches payment terms covers every spelling a model uses.
    spellings = {"any_words": ["net 30", "net30", "net-30"]}
    expect(all(has_words(f"Acme pays {t} days", spellings) for t in ("Net 30", "Net30", "net-30")), "net 30 spellings")
    expect(not has_words("Acme pays Net60", spellings), "net 30 spellings do not match net 60")
    expect(has_words("Acme pays Net30", group_check({"words": ["acme"], "any_words": spellings["any_words"]})), "dict group")
    expect(not has_words("Acme pays Net30", group_check(["acme", "net 30"])), "list group keeps matching literally")

    scenarios = load_scenarios(scenario_paths(None))
    expect(len(scenarios) >= 3, "at least three scenarios are bundled")
    for s in scenarios:
        for c in s.get("checks", []):
            expect(c["type"] in CHECKS, f"{s['name']}: unknown check type {c['type']}")
        for st in s.get("steps", []):
            expect(st["op"] in STEPS, f"{s['name']}: unknown step op {st['op']}")

    # A well-behaved fake: every check of every bundled scenario passes.
    server, url = start_fake()
    try:
        client = Client(url, {"primary": "tok-primary", "second": "tok-second"}, timeout=10)
        rows = run_all(client, scenarios, "selftest")
        bad = [r for r in rows if not r["ok"]]
        expect(not bad, f"good fake: failing checks: {[(r['scenario'], r['check'], r['detail']) for r in bad]}")
        expect(len(rows) >= 20, "good fake: scenarios define at least 20 checks")
    finally:
        server.shutdown()

    # A fake that treats a preference as a question and leaks turns into search: the harness
    # must notice both, and the exit status must be non-zero.
    server, url = start_fake({"preference_as_question", "search_returns_turns"})
    try:
        client = Client(url, {"primary": "tok-primary", "second": None}, timeout=10)
        rows = run_all(client, scenarios, "selftest2")
        failed = {r["check"] for r in rows if not r["ok"]}
        expect(any("preference" in c for c in failed), f"buggy fake: preference failure not reported ({failed})")
        expect(any("search" in c for c in failed), f"buggy fake: search leak not reported ({failed})")
        expect(any(r["ok"] for r in rows), "buggy fake: unrelated checks still pass")
        expect("second person" in " ".join(client.notes) or client.notes, "second-token fallback is noted")
    finally:
        server.shutdown()

    # A fake that numbers citations by candidate position and attaches an unrelated customer's
    # conflict (the two things the first live run showed): both must be reported.
    server, url = start_fake({"citation_gaps", "unrelated_conflict"})
    try:
        client = Client(url, {"primary": "tok-primary", "second": "tok-second"}, timeout=10)
        rows = run_all(client, scenarios, "selftest3")
        failed = {r["check"] for r in rows if not r["ok"]}
        expect(any("no gaps" in c for c in failed), f"gappy fake: citation gaps not reported ({failed})")
        expect(any("does not carry the Globex disagreement" in c for c in failed), f"unrelated-conflict fake: not reported ({failed})")
    finally:
        server.shutdown()

    # Every injected bug of spec 0045 is noticed by the check that is meant to notice it, and the
    # well-behaved fake passed those same checks above (so each new check type has a passing and
    # a deliberately failing fake).
    type_of = {(s["name"], c.get("name") or c["type"]): c["type"] for s in scenarios for c in s.get("checks", [])}
    failed_types: set[str] = set()
    for bug, wanted in BUG_EXPECTATIONS.items():
        server, url = start_fake({bug})
        try:
            client = Client(url, {"primary": "tok-primary", "second": "tok-second"}, timeout=10)
            bug_rows = run_all(client, scenarios, "selftest-" + bug)
        finally:
            server.shutdown()
        failed = [(r["scenario"], r["check"]) for r in bug_rows if not r["ok"]]
        for scenario, prefix in wanted:
            hit = [f for f in failed if f[0] == scenario and f[1].startswith(prefix)]
            expect(bool(hit), f"bug '{bug}': no failing check in {scenario} starts with {prefix!r} (failed: {failed[:6]})")
            failed_types.update(type_of.get(f, "") for f in hit)
    expect(not (NEW_CHECK_TYPES - failed_types), f"new check types never shown to fail: {sorted(NEW_CHECK_TYPES - failed_types)}")
    used = {c["type"] for s in scenarios for c in s.get("checks", [])}
    expect(NEW_CHECK_TYPES <= used, f"new check types no scenario uses: {sorted(NEW_CHECK_TYPES - used)}")
    expect({"hard", "core"} <= {t for s in scenarios for t in s.get("tags", [])}, "scenarios carry the core and hard tags")
    expect(all(s.get("tags") for s in scenarios), "every scenario has a tag")
    expect([s["name"] for s in select_by_tags(scenarios, "core")] == sorted(
        s["name"] for s in scenarios if "core" in s["tags"]), "tag filter selects core")
    expect(not select_by_tags(scenarios, "nonexistent"), "tag filter selects nothing for an unknown tag")

    # Pure helpers of the new checks.
    expect(count_sentences("Zenith pays net 30 [1].")[0] == 1, "one sentence with a citation")
    expect(count_sentences("Zenith pays net 30. [1] Its rebate is 3.5 percent. [2]")[0] == 2, "two sentences, decimal kept")
    expect(count_sentences("It pays 12,000 euros a year, e.g. as a fee [1, 2].")[0] == 1, "abbreviation and thousands separator")
    expect(count_sentences("Zenith pays net 30.\nSource: [1]")[0] == 1, "a short fragment is not a sentence")
    expect(count_sentences("- It pays net 30.\n- It renews in May.")[0] == 2, "list lines are sentences")
    expect(language_scores("Das ist die Antwort von der Firma")["de"] >= 2, "German detected")
    expect(language_scores("El plazo de pago es de 60 días")["es"] >= 2, "Spanish detected")
    expect(matches("renewed in Q3, not Q2", {"words": ["Q2"], "except_any_words": ["not q2"]}) is False, "matches honours except_any_words")

    # entity_count by type: a separate contract entity is not a duplicate customer.
    class StubClient:
        def get(self, path, who="primary"):
            return {"nodes": [{"id": "1", "type": "Customer", "props": {"name": "Meridian Foods"}},
                              {"id": "2", "type": "Contract", "props": {"name": "Meridian Foods contract"}}]}
    stub = Context(StubClient(), "t")
    both = {"names": [["Meridian"]]}
    expect(not check_entity_count(stub, both)[0], "entity_count counts a contract as a duplicate without a type filter")
    expect(check_entity_count(stub, {**both, "type_any_words": ["customer"]})[0], "entity_count type_any_words ignores the contract")
    expect(check_entity_count(stub, {**both, "exclude_type_any_words": ["contract"]})[0], "entity_count exclude_type_any_words ignores the contract")
    # Spec 0056: like with like, whatever the model named its types.
    expect(check_entity_count(stub, {**both, "per_type": True})[0], "entity_count per_type: a contract is not a duplicate customer")

    class StubTwins:
        def get(self, path, who="primary"):
            return {"nodes": [{"id": "1", "type": "CustomerContract", "props": {"name": "Meridian Foods"}},
                              {"id": "2", "type": "CustomerContract", "props": {"name": "Meridian Foods Ltd"}},
                              {"id": "3", "type": "Depot", "props": {"name": "Antwerp depot"}},
                              {"id": "4", "type": "Depot", "props": {"name": "Antwerp site canteen"}}]}
    twins = Context(StubTwins(), "t")
    expect(not check_entity_count(twins, {"names": [["Meridian"]], "per_type": True})[0], "entity_count per_type still catches a duplicate of one type")
    expect(not check_entity_count(twins, {"names": [["Antwerp"]], "per_type": True})[0], "entity_count per_type counts two Antwerp depots")
    expect(check_entity_count(twins, {"names": [["Antwerp"]], "per_type": True, "ignore_name_any_words": ["canteen"]})[0], "entity_count ignore_name_any_words leaves the canteen out")

    # A failing claim check says what the server's ingest did.
    server, url = start_fake()
    try:
        client = Client(url, {"primary": "tok-primary", "second": None}, timeout=10)
        ok, detail = check_claim_exists(Context(client, "t"), {"words": ["nothing", "like", "this"]})
        expect(not ok and "ingest: 0 extraction commit(s)" in detail, f"failure detail lacks the ingest summary: {detail}")
        ctx = Context(client, "t")
        server_state = FakeHandler.state
        server_state.extract("Contoso is a customer.")
        ok, detail = check_claim_exists(ctx, {"words": ["nothing", "like", "this"]})
        expect("ingest: 1 extraction commit(s)" in detail, f"failure detail lacks the extraction count: {detail}")
    finally:
        server.shutdown()

    # A dead server is an infrastructure error, not a pass.
    try:
        Client("http://127.0.0.1:9", {"primary": "x"}, timeout=2).get("/healthz")
        expect(False, "dead server did not raise")
    except OSError:
        pass

    # Table and markdown rendering.
    table = render_table([row("s", "c", True, "ok"), row("s", "d", False, "bad")])
    expect("1/2 checks passed" in table and "FAIL" in table, "table summary")
    expect("| s | d | FAIL: bad |" in render_markdown([row("s", "d", False, "bad")], "p", "m", ""), "markdown row")

    if failures:
        print("self-test FAILED:")
        for f in failures:
            print("  -", f)
        return 1
    print(f"self-test ok ({len(scenarios)} scenarios, {len(rows)} checks exercised against a fake server)")
    return 0


# ------------------------------------------------------------------------------------------


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--url", default=os.environ.get("KO_URL", "http://127.0.0.1:8080"))
    ap.add_argument("--token", default=os.environ.get("KO_DEV_TOKEN"), help="bearer token of the primary person (default $KO_DEV_TOKEN)")
    ap.add_argument("--second-token", default=os.environ.get("KO_SECOND_TOKEN"), help="bearer token of a second person, for scenarios that need two")
    ap.add_argument("--scenarios", help="a scenario file or directory (default evals/scenarios)")
    ap.add_argument("--only", help="run only scenarios whose name contains this text")
    ap.add_argument("--scenario-tags", help="run only scenarios with one of these comma-separated tags (core, hard); default all")
    ap.add_argument("--timeout", type=float, default=300.0, help="seconds per HTTP request")
    ap.add_argument("--json", help="write the rows as JSON to this file")
    ap.add_argument("--markdown", help="append a results section to this file (for evals/RESULTS.md)")
    ap.add_argument("--provider", default="", help="label for the markdown section")
    ap.add_argument("--model", default="", help="label for the markdown section")
    ap.add_argument("--note", default="", help="free text for the markdown section")
    ap.add_argument("--self-test", action="store_true", help="run the harness against a built-in fake server (offline)")
    args = ap.parse_args(argv)

    if args.self_test:
        return self_test()
    if not args.token:
        print("no token: pass --token or set KO_DEV_TOKEN", file=sys.stderr)
        return 2
    scenarios = load_scenarios(scenario_paths(args.scenarios))
    scenarios = select_by_tags(scenarios, args.scenario_tags)
    if args.only:
        scenarios = [s for s in scenarios if args.only in s["name"]]
    if not scenarios:
        print("no scenarios selected", file=sys.stderr)
        return 2
    client = Client(args.url, {"primary": args.token, "second": args.second_token}, args.timeout)
    try:
        client.get("/healthz")
    except (OSError, ApiError) as e:
        print(f"cannot reach the server at {args.url}: {e}", file=sys.stderr)
        return 2
    run_id = f"{int(time.time()):x}"
    rows = run_all(client, scenarios, run_id)
    print(render_table(rows))
    for note in client.notes:
        print("note:", note)
    print(f"longest request: {client.slowest[0]:.1f} s ({client.slowest[1]})")
    if args.json:
        pathlib.Path(args.json).write_text(json.dumps(rows, indent=2), encoding="utf-8")
    if args.markdown:
        with open(args.markdown, "a", encoding="utf-8") as f:
            f.write("\n" + render_markdown(rows, args.provider, args.model, args.note))
    return 0 if all(r["ok"] for r in rows) else 1


if __name__ == "__main__":
    sys.exit(main())
