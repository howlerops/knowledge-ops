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
        self.resolved: list[str] = []  # statements of conflict winners chosen by resolve_conflict steps
        self.node_cache: dict[str, dict | None] = {}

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


def step_interview(ctx: Context, step: dict):
    who = step.get("as", "primary")
    iv = ctx.client.post(
        "/v1/interviews",
        {"topic": ctx.sub(step["topic"]), "language": step.get("language", "en")},
        who,
    )
    iid = iv["id"]
    ctx.client.post(f"/v1/interviews/{iid}/start", {"consent": True}, who)
    for reply in step["replies"]:
        if isinstance(reply, str):
            reply = {"text": reply}
        ctx.client.post(
            f"/v1/interviews/{iid}/reply",
            {
                "text": ctx.sub(reply["text"]),
                "language": reply.get("language", step.get("language", "en")),
                "confidential": reply.get("confidential", False),
            },
            who,
        )
    ctx.client.post(f"/v1/interviews/{iid}/complete", {}, who)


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


STEPS = {
    "ensure_ontology": step_ensure_ontology,
    "interview": step_interview,
    "thread": step_thread,
    "ask": step_ask,
    "save_capture": step_save_capture,
    "resolve_conflict": step_resolve_conflict,
}


# ------------------------------------------------------------------------------------------
# Checks. Each returns (ok, detail).


def has_words(text: str, check: dict) -> bool:
    low = (text or "").lower()
    if not all(w.lower() in low for w in check.get("words", [])):
        return False
    alts = check.get("any_words")
    return not alts or any(w.lower() in low for w in alts)


def words_label(check: dict) -> str:
    parts = []
    if check.get("words"):
        parts.append("all of " + ", ".join(check["words"]))
    if check.get("any_words"):
        parts.append("any of " + ", ".join(check["any_words"]))
    return "; ".join(parts) or "(no words)"


def search_nodes(ctx: Context, words: list[str]) -> list[dict]:
    seen: dict[str, dict] = {}
    for w in words or [""]:
        if not w:
            continue
        found = ctx.client.get("/v1/search?" + urllib.parse.urlencode({"q": w, "limit": 200}))
        for n in found.get("nodes", []):
            seen[n["id"]] = n
    return list(seen.values())


def claims_matching(ctx: Context, check: dict) -> list[str]:
    words = list(check.get("words", [])) + list(check.get("any_words", []))
    out = []
    for n in search_nodes(ctx, words):
        if n.get("type") == "Claim":
            statement = (n.get("props") or {}).get("statement", "")
            if has_words(statement, check):
                out.append(statement)
    return out


def get_ask(ctx: Context, check: dict):
    ask = ctx.asks.get(check.get("ask", ""))
    if ask is None:
        return None, (False, f"step '{check.get('ask')}' did not run")
    return ask, None


def check_claim_exists(ctx, c):
    found = claims_matching(ctx, c)
    return bool(found), (f"found: {found[0]}" if found else f"no claim with {words_label(c)}")


def check_entity_exists(ctx, c):
    for n in search_nodes(ctx, list(c.get("words", [])) + list(c.get("any_words", []))):
        if n.get("type") != "Claim" and has_words((n.get("props") or {}).get("name", ""), c):
            return True, f"found {n['type']} {n['props'].get('name')}"
    return False, f"no entity named with {words_label(c)}"


def check_answered(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    return bool(ask.answer), "answered" if ask.answer else f"no answer; events: {[n for n, _ in ask.events]}"


def check_answer_cites(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, f"no answer; events: {[n for n, _ in ask.events]}"
    for cit in ask.answer.get("citations", []):
        if has_words(cit.get("statement", ""), c):
            return True, f"cites: {cit['statement']}"
    cited = [x.get("statement") for x in ask.answer.get("citations", [])]
    return False, f"no cited claim with {words_label(c)}; cited: {cited}"


def check_answer_mentions(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    text = (ask.answer or {}).get("text", "")
    ok = bool(ask.answer) and has_words(text, c)
    return ok, "mentioned" if ok else f"answer text lacks {words_label(c)}: {text[:120]!r}"


def check_answer_cites_kind(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, f"no answer; events: {[n for n, _ in ask.events]}"
    want = c.get("kind", "perception")
    kinds = [x.get("kind") for x in ask.answer.get("citations", [])]
    return want in kinds, f"cited kinds: {kinds}" if want in kinds else f"no cited claim of kind {want!r}; cited kinds: {kinds}"


def check_citations_sequential(ctx, c):
    """Display numbers: citation indexes are 1..n in order, and every [n] in the text is one of them."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, f"no answer; events: {[n for n, _ in ask.events]}"
    indexes = [x.get("index") for x in ask.answer.get("citations", [])]
    if indexes != list(range(1, len(indexes) + 1)):
        return False, f"citation indexes are {indexes}, expected 1..{len(indexes)}"
    marked = [int(n) for g in re.findall(r"\[([\d,\s]+)\]", ask.answer.get("text", "")) for n in re.findall(r"\d+", g)]
    stray = sorted({n for n in marked if n not in indexes})
    if stray:
        return False, f"the text cites [{stray}] which is not in the source list {indexes}"
    first_seen = list(dict.fromkeys(marked))
    if first_seen != sorted(first_seen):
        return False, f"numbers first appear in the order {first_seen}, expected ascending"
    return True, f"indexes {indexes}"


def check_no_open_conflicts(ctx, c):
    """With `not_about` (a list of words): passes unless a listed conflict has a claim mentioning
    one of them. A disagreement that genuinely involves what was cited is allowed; one about
    another subject is not. Without `not_about`: passes only if no conflict is listed at all."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, f"no answer; events: {[n for n, _ in ask.events]}"
    ids = ask.answer.get("open_conflicts", [])
    if not ids:
        return True, "no open conflicts attached"
    by_id = {x.get("id"): [y.get("statement", "") for y in x.get("claims", [])]
             for x in ctx.client.get("/v1/conflicts").get("conflicts", [])}
    attached = {i: by_id.get(i, ["(not listed as open)"]) for i in ids}
    words = c.get("not_about")
    if not words:
        return False, f"open conflicts attached: {attached}"
    offending = {i: st for i, st in attached.items()
                 if any(w.lower() in s.lower() for w in words for s in st)}
    if offending:
        return False, f"attached a conflict about {words}: {offending}"
    return True, f"attached only conflicts not about {words}: {attached}"


def check_open_conflicts_listed(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if not ask.answer:
        return False, f"no answer; events: {[n for n, _ in ask.events]}"
    ids = ask.answer.get("open_conflicts", [])
    return bool(ids), f"open conflicts: {ids}" if ids else "the answer lists no open conflict"


def check_unanswered(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    if ask.unanswered:
        return True, "unanswered"
    return False, f"expected unanswered; events: {[n for n, _ in ask.events]}"


def check_standalone_mentions(ctx, c):
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    s = ask.standalone()
    ok = bool(s) and has_words(s, c)
    return ok, f"standalone: {s!r}" if s else "no turn event (ask in a thread)"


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
        return False, f"no capture offered; events: {[n for n, _ in ask.events]}"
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
    hits = [q for q in open_questions(ctx) if has_words(q, c)]
    return bool(hits), f"queued: {hits[0]}" if hits else f"no question with {words_label(c)}"


def check_preference_handled(ctx, c):
    """A stated preference: noted as a preference, no capture offer, nothing queued, remembered."""
    ask, bad = get_ask(ctx, c)
    if bad:
        return bad
    noted = ask.noted
    if not noted:
        return False, f"not noted (events: {[n for n, _ in ask.events]})"
    if noted.get("kind") != "preference":
        return False, f"noted as {noted.get('kind')!r}, expected 'preference'"
    if ask.capture or (ask.turn or {}).get("capture"):
        return False, "a capture was offered for a preference"
    queued = [q for q in open_questions(ctx) if has_words(q, {"any_words": c.get("question_words", [])})] if c.get("question_words") else []
    if queued:
        return False, f"a question was queued: {queued}"
    mem = {"words": c.get("memory_words", []), "any_words": c.get("memory_any_words", [])}
    texts = memories(ctx)
    if (mem["words"] or mem["any_words"]) and not any(has_words(t, mem) for t in texts):
        return False, f"no memory with {words_label(mem)}; have {texts}"
    return True, "noted as preference, no capture, nothing queued, remembered"


def check_conflict_open(ctx, c):
    groups = c.get("groups", [])
    for conflict in ctx.client.get("/v1/conflicts").get("conflicts", []):
        statements = [x.get("statement", "") for x in conflict.get("claims", [])]
        if all(any(has_words(s, {"words": g}) for s in statements) for g in groups):
            return True, f"conflict over: {statements}"
    return False, f"no open conflict with a claim for each of {groups}"


def check_search_knowledge_only(ctx, c):
    found = ctx.client.get("/v1/search?" + urllib.parse.urlencode({"q": c["query"], "limit": 200}))
    types = sorted({n.get("type") for n in found.get("nodes", [])})
    ontology = ctx.client.get("/v1/ontology")["ontology"]
    domain = {t["name"] for t in ontology.get("types", [])}
    bad = [t for t in types if t in NOT_KNOWLEDGE_TYPES and t not in domain]
    if not found.get("nodes"):
        return False, "search found nothing"
    return not bad, f"types returned: {types}" if not bad else f"non-knowledge types returned: {bad}"


CHECKS = {
    "claim_exists": check_claim_exists,
    "entity_exists": check_entity_exists,
    "answered": check_answered,
    "answer_cites": check_answer_cites,
    "answer_mentions": check_answer_mentions,
    "answer_cites_kind": check_answer_cites_kind,
    "citations_sequential": check_citations_sequential,
    "no_open_conflicts": check_no_open_conflicts,
    "open_conflicts_listed": check_open_conflicts_listed,
    "unanswered": check_unanswered,
    "standalone_mentions": check_standalone_mentions,
    "no_capture": check_no_capture,
    "capture_offered": check_capture_offered,
    "memory_exists": check_memory_exists,
    "no_question": check_no_question,
    "question_exists": check_question_exists,
    "preference_handled": check_preference_handled,
    "conflict_open": check_conflict_open,
    "search_knowledge_only": check_search_knowledge_only,
}


# ------------------------------------------------------------------------------------------
# Running


def run_scenario(client: Client, scenario: dict, run_id: str) -> list[dict]:
    ctx = Context(client, run_id)
    rows: list[dict] = []
    name = scenario.get("name", "scenario")
    for i, step in enumerate(scenario.get("steps", [])):
        op = step.get("op")
        label = f"step {i + 1}: {op}" + (f" ({step['id']})" if step.get("id") else "")
        fn = STEPS.get(op)
        if fn is None:
            rows.append(row(name, label, False, f"unknown step '{op}'"))
            continue
        try:
            fn(ctx, step)
        except (ApiError, RuntimeError, KeyError, OSError, ValueError) as e:
            rows.append(row(name, label, False, f"{type(e).__name__}: {e}"[:300]))
    for check in scenario.get("checks", []):
        label = check.get("name") or check["type"]
        fn = CHECKS.get(check["type"])
        if fn is None:
            rows.append(row(name, label, False, f"unknown check '{check['type']}'"))
            continue
        try:
            ok, detail = fn(ctx, check)
        except (ApiError, KeyError, OSError, ValueError) as e:
            ok, detail = False, f"{type(e).__name__}: {e}"[:300]
        rows.append(row(name, label, ok, detail))
    return rows


def row(scenario: str, check: str, ok: bool, detail: str) -> dict:
    return {"scenario": scenario, "check": check, "ok": ok, "detail": detail}


def load_scenarios(paths: list[pathlib.Path]) -> list[dict]:
    out = []
    for p in paths:
        data = json.loads(p.read_text(encoding="utf-8"))
        data.setdefault("name", p.stem)
        out.append(data)
    return out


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
    self-test can prove that the harness notices it."""

    ENTITIES = ["Contoso", "Fabrikam", "Adventure Works", "Globex"]
    TRANSLATIONS = {
        "Los clientes con contrato anual reciben un descuento del cinco por ciento.":
            "Customers on an annual contract get a five percent discount.",
        "El plazo de pago de Adventure Works es de 45 días.":
            "Adventure Works has a payment term of 45 days.",
    }

    def __init__(self, bugs: set[str] | None = None):
        self.bugs = bugs or set()
        self.lock = threading.Lock()
        self.n = 0
        self.ontology: dict = {"types": [], "relations": []}
        self.claims: list[dict] = []
        self.nodes: list[dict] = []
        self.questions: list[str] = []
        self.memories: list[str] = []
        self.conflicts: list[dict] = []
        self.interviews: dict[str, list[str]] = {}
        self.threads: dict[str, list[str]] = {}
        self.captures: dict[str, dict] = {}

    def nid(self, prefix: str) -> str:
        self.n += 1
        return f"{prefix}-{self.n}"

    # extraction
    def extract(self, text: str):
        for sentence in re.split(r"(?<=[.!?])\s+", text.strip()):
            sentence = self.TRANSLATIONS.get(sentence.strip(), sentence.strip())
            if not sentence:
                continue
            entity = next((e for e in self.ENTITIES if e in sentence), None)
            if entity is None and "they " in sentence.lower() or sentence.startswith("Their"):
                entity = self._last_entity
            if entity:
                self._last_entity = entity
                if not any(n.get("props", {}).get("name") == entity for n in self.nodes):
                    self.nodes.append({"id": self.nid("node"), "type": "Customer", "props": {"name": entity}})
            statement = sentence if entity is None or entity in sentence else f"{entity}: {sentence}"
            if "Their" in sentence and entity:
                statement = sentence.replace("Their", f"{entity}'s")
            if "They " in sentence and entity:
                statement = sentence.replace("They ", f"{entity} ")
            kind = "perception" if re.search(r"\b(i feel|feels?|impression)\b", sentence, re.I) else "fact"
            claim = {"id": self.nid("claim"), "type": "Claim", "kind": kind,
                     "props": {"statement": statement.rstrip(".") + "."}, "entity": entity}
            self.claims.append(claim)
            self.nodes.append({k: claim[k] for k in ("id", "type", "props")})
        self._detect_conflicts()

    _last_entity: str | None = None

    def _detect_conflicts(self):
        self.conflicts = []
        terms = [c for c in self.claims if "payment terms" in c["props"]["statement"].lower()]
        for i, a in enumerate(terms):
            for b in terms[i + 1:]:
                if a["entity"] == b["entity"] and a["props"]["statement"] != b["props"]["statement"]:
                    self.conflicts.append({
                        "id": f"conflict-{a['id']}-{b['id']}", "status": "open", "summary": "terms differ",
                        "claims": [{"statement": a["props"]["statement"]}, {"statement": b["props"]["statement"]}],
                    })

    # asking
    PREFERENCE = re.compile(r"\b(keep answers|i prefer|i run)\b", re.I)

    def ask(self, message: str, thread: str | None) -> list[tuple[str, dict]]:
        events: list[tuple[str, dict]] = [("ack", {"text": "Got it, looking into that."})]
        is_question = "?" in message or message.lower().startswith(("what", "when", "and what"))
        standalone = message
        if thread is not None:
            history = self.threads.setdefault(thread, [])
            entity = next((e for e in self.ENTITIES if any(e in h for h in history)), None)
            if entity and re.search(r"\b(their|it)\b", message, re.I):
                standalone = re.sub(r"\btheir\b", f"{entity}'s", message, flags=re.I)
            history.append(message)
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
        words = {w for w in re.findall(r"\w+", standalone.lower()) if len(w) > 3}
        scored = []
        named = [e for e in self.ENTITIES if e.lower() in standalone.lower()]
        for c in self.claims:
            if named and c["entity"] not in named:
                continue
            overlap = words & set(re.findall(r"\w+", c["props"]["statement"].lower()))
            if overlap and (any(e.lower() in standalone.lower() for e in self.ENTITIES if c["entity"] == e) or len(overlap) >= 2):
                scored.append((len(overlap), c))
        scored.sort(key=lambda x: -x[0])
        if scored:
            top = [c for _, c in scored[:3]]
            # Display numbers 1..n in text order. The bug "citation_gaps" shows the position in
            # a longer candidate list instead (1, 4, 7), as the first live run did.
            number = (lambda i: 3 * i + 1) if "citation_gaps" in self.bugs else (lambda i: i + 1)
            parts = []
            for i, c in enumerate(top):
                note = " (someone's impression, not measured)" if c["kind"] == "perception" else ""
                parts.append(f"{c['props']['statement']}{note} [{number(i)}]")
            statements = {c["props"]["statement"] for c in top}
            related = [k["id"] for k in self.conflicts if any(x["statement"] in statements for x in k["claims"])]
            if "unrelated_conflict" in self.bugs:
                related = [k["id"] for k in self.conflicts]
            events.append(("answer", {
                "text": " ".join(parts),
                "confidence": 0.8, "open_conflicts": related,
                "citations": [{"index": number(i), "claim": c["id"], "statement": c["props"]["statement"],
                               "kind": c["kind"]} for i, c in enumerate(top)],
            }))
        else:
            self.questions.append(standalone)
            events.append(("unanswered", {"text": "I could not find that.", "question": self.nid("q")}))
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
            if url.path == "/v1/search":
                words = [w.lower() for w in re.findall(r"\w+", q.get("q", [""])[0])]
                hits = [n for n in st.nodes
                        if any(w in json.dumps(n["props"]).lower() for w in words)]
                return self._send(200, {"nodes": hits})
            if url.path == "/v1/memory":
                return self._send(200, {"memories": [{"id": f"m{i}", "text": t} for i, t in enumerate(st.memories)]})
            if url.path == "/v1/questions":
                return self._send(200, {"questions": [{"id": f"q{i}", "text": t} for i, t in enumerate(st.questions)]})
            if url.path == "/v1/conflicts":
                return self._send(200, {"conflicts": st.conflicts})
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
                st.interviews[iid] = []
                return self._send(201, {"id": iid, "status": "created"})
            m = re.fullmatch(r"/v1/interviews/([^/]+)/(start|reply|complete)", path)
            if m:
                iid, action = m.groups()
                if action == "reply":
                    st.interviews[iid].append(body["text"])
                if action == "complete":
                    for text in st.interviews[iid]:
                        st.extract(text)
                    return self._send(200, {"id": iid, "status": "completed"})
                return self._send(200, {"interviewer": "Tell me more.", "done": False})
            if path == "/v1/threads":
                tid = st.nid("th")
                st.threads[tid] = []
                return self._send(201, {"id": tid})
            m = re.fullmatch(r"/v1/threads/([^/]+)/ask", path)
            if m:
                return self._sse(st.ask(body["message"], m.group(1)))
            if path == "/v1/ask":
                return self._sse(st.ask(body["question"], None))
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


def self_test() -> int:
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
    if args.json:
        pathlib.Path(args.json).write_text(json.dumps(rows, indent=2), encoding="utf-8")
    if args.markdown:
        with open(args.markdown, "a", encoding="utf-8") as f:
            f.write("\n" + render_markdown(rows, args.provider, args.model, args.note))
    return 0 if all(r["ok"] for r in rows) else 1


if __name__ == "__main__":
    sys.exit(main())
