#!/usr/bin/env python3
"""Stub model provider and stub OpenID Connect provider for the load harness (spec 0091).

One asyncio process on one loopback port. No network beyond loopback, no real model.

  POST /v1/chat/completions   OpenAI-compatible chat. Returns a valid, schema-conforming
                              answer for each kind of call ko-server makes (the kind is read
                              off the request's JSON schema `required` list, the way the API
                              test suite's fake provider does it). Latency is configurable.
  /oidc/...                   A real (if minimal) OpenID Connect provider: discovery, JWKS,
                              authorize (code + PKCE S256), token (RS256 id_token). The
                              harness plays the browser and picks who signs in with the
                              extra authorize parameter `x_email`. It is not an
                              authentication bypass: the server validates signature, issuer,
                              audience, nonce and PKCE exactly as it does for a real provider.
  GET  /_stats                counters: calls by kind, in flight, peak in flight
  POST /_config {"latency": 1.0, "jitter": 0.0}   change the model latency at run time

Usage: stub.py --port 39410 [--latency 0] [--jitter 0]
Requires `cryptography` and `PyJWT` (for the RS256 id token only).
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import hashlib
import json
import re
import secrets
import sys
import time
import urllib.parse

sys.path.insert(0, __file__.rsplit("/", 1)[0])
import aio  # noqa: E402

CLIENT_ID = "load-client"
CLIENT_SECRET = "load-client-secret-not-a-credential"

STOP = {"the", "and", "for", "what", "when", "where", "who", "how", "does", "did", "are", "was",
        "with", "that", "this", "from", "about", "their", "has", "have", "which", "why", "can"}

STATE = {
    "latency": 0.0,
    "jitter": 0.0,
    "calls": {},
    "inflight": 0,
    "peak": 0,
    "status_override": 0,  # >0: answer every call with this HTTP status (to test provider limits)
}


def track(kind: str, delta: int) -> None:
    """Spec 0163: seconds spent with n model calls in flight (all kinds: `hist_s`; the memory kind: `hist_memory_s`), time-weighted, since the last reset."""
    now = time.perf_counter()
    last = STATE.get("_t_last")
    if last is not None:
        dt = now - last
        STATE.setdefault("hist_s", {})
        k = str(STATE["inflight"])
        STATE["hist_s"][k] = STATE["hist_s"].get(k, 0.0) + dt
        m = STATE.setdefault("_mem", 0)
        if m:
            STATE.setdefault("hist_memory_s", {})
            STATE["hist_memory_s"][str(m)] = STATE["hist_memory_s"].get(str(m), 0.0) + dt
    STATE["_t_last"] = now
    if kind == "memory":
        STATE["_mem"] = STATE.get("_mem", 0) + delta
    STATE["inflight"] += delta


def terms(question: str) -> list[str]:
    words = re.split(r"[^0-9A-Za-z]+", question)
    return [w.lower() for w in words if len(w) >= 3 and w.lower() not in STOP]


def required_of(body: dict) -> list[str]:
    """The reply's field names: the schema's `required` list, plus its `properties` keys (some
    prompts, such as the pack summary, declare no `required`)."""
    schema = body.get("response_format", {}).get("json_schema", {}).get("schema", {})
    out = list(schema.get("required", []) or [])
    for k in (schema.get("properties") or {}):
        if k not in out:
            out.append(k)
    return out


def kind_of(req: list[str]) -> str:
    has = set(req)
    if req == ["ok"]:
        return "test"
    if "types" in has and "relations" in has:
        return "ontology"
    if "ack" in has:
        return "router"
    if "answerable" in has:
        return "answer"
    if "add" in has:
        return "memory"
    if "message" in has and "done" in has:
        return "interview"
    if "results" in has:
        return "conflict"
    if "entities" in has:
        return "extraction"
    if "statements" in has:
        return "reword"
    if "output" in has:
        return "skill"
    if "summary" in has:
        return "summary"
    return "other"


def prompt_of(body: dict) -> str:
    return "\n".join(m.get("content") or "" for m in body.get("messages", []) if m.get("role") != "system")


def reply_for(kind: str, body: dict):
    p = prompt_of(body)
    if kind == "test":
        return {"ok": True}
    if kind == "router":
        q = next((l[len("Question: "):] for l in p.splitlines() if l.startswith("Question: ")), "")
        # The harness marks the messages it wants taken as statements with the word "FACT".
        if q.startswith("FACT "):
            return {"ack": "Noted.", "plan": "answer", "clarifying_question": None, "search_terms": [],
                    "types": [], "standalone_question": "", "intent": "statement", "noted": q[5:]}
        return {"ack": "Looking into it.", "plan": "answer", "clarifying_question": None,
                "search_terms": terms(q), "types": [], "standalone_question": q,
                "intent": "question", "noted": None}
    if kind == "answer":
        numbered = []
        for line in p.splitlines():
            if not line.startswith("["):
                continue
            m = re.match(r"\[(\d+)\] \(([^)]*)\) (.*)$", line)
            if m:
                numbered.append((int(m.group(1)), m.group(3)))
        q = next((l[len("Question: "):] for l in p.splitlines() if l.startswith("Question: ")), "")
        wanted = [t[:3] for t in terms(q)]
        numbered = [(n, s) for n, s in numbered if any(t in s.lower() for t in wanted)]
        used = [n for n, _ in numbered][:5]
        text = " ".join(f"{s} [{n}]" for n, s in numbered[:5]) if numbered else "I do not know."
        return {"answerable": bool(numbered), "answer": text, "used": used, "confidence": 0.9}
    if kind == "ontology":
        return {"types": [{"name": "Company", "description": "A company the workspace deals with.",
                           "props": [], "serves_goals": [], "half_life_days": None}],
                "relations": [], "rationale": "stub ontology for the load harness"}
    if kind == "memory":
        return {"add": [], "update": [], "remove": []}
    if kind == "interview":
        return {"message": "Tell me more.", "done": False}
    if kind == "conflict":
        # Spec 0153: only the harness' pair statements ("Record cpNxK<n> states payment terms are net N ...") contradict, and only their own partner
        # (same pair id, other value). Everything else stays "no finding", as before.
        pat = re.compile(r"Record (cp[0-9a-f]+x\d+)n(\d+) states payment terms are net (\d+)")
        new = pat.search(p.split("Candidates:")[0])
        out = []
        if new:
            for line in p.split("Candidates:", 1)[-1].splitlines():
                m = re.match(r"\[(\d+)\] (.*)$", line)
                c = pat.search(m.group(2)) if m else None
                if c and c.group(1) == new.group(1) and c.group(3) != new.group(3):
                    out.append({"index": int(m.group(1)), "relation": "contradicts", "explanation": "different payment terms"})
        return {"results": out}
    if kind == "summary":
        return {"summary": "Summary [1]"}
    if kind == "reword":
        return {"statements": []}
    if kind == "skill":
        return {"output": "ok", "actions": []}
    if kind == "extraction":
        claims, ents = [], {}
        for m in re.finditer(r"\[(\d+)\] \(language: [^,]*, author: [^)]*\)[^\n]*\n<<<source\n(.*?)\nsource>>>", p, re.S):
            n, text = int(m.group(1)), m.group(2).strip()
            if text.startswith("BULK\n"):
                # Bulk seed (spec 0095): a document with one statement per line; the stub returns
                # one claim per line, as a real extraction of a long document would.
                for line in text.splitlines()[1:]:
                    line = " ".join(line.split())[:400]
                    if not line:
                        continue
                    uid = hashlib.sha1(line.encode()).hexdigest()[:12]
                    em = re.search(r"the (\w+) team", line)
                    ref = (em.group(1) if em else "acme").lower()
                    ents[ref] = {"ref": ref, "type": "Company", "name": ref.capitalize(), "props": {}}
                    claims.append({"subject": ref, "predicate": f"fact_{uid}", "object_ref": None,
                                   "object_value": uid, "statement": line, "kind": "fact", "source": n})
                continue
            first = " ".join(text.split())[:400]
            uid = hashlib.sha1(first.encode()).hexdigest()[:12]
            em = re.search(r"the (\w+) team", first)
            ref = (em.group(1) if em else "acme").lower()
            ents[ref] = {"ref": ref, "type": "Company", "name": ref.capitalize(), "props": {}}
            claims.append({"subject": ref, "predicate": f"fact_{uid}", "object_ref": None,
                           "object_value": uid, "statement": first, "kind": "fact", "source": n})
        return {"entities": list(ents.values()) or [{"ref": "acme", "type": "Company", "name": "Acme", "props": {}}],
                "claims": claims, "questions": []}
    return {}


# ------------------------------------------------------------------------------ OIDC

_key = None
_jwk = None
CODES: dict[str, dict] = {}


def _b64(b: bytes) -> str:
    return base64.urlsafe_b64encode(b).rstrip(b"=").decode()


def init_key():
    global _key, _jwk
    from cryptography.hazmat.primitives.asymmetric import rsa

    _key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    n = _key.public_key().public_numbers()
    _jwk = {"kty": "RSA", "use": "sig", "alg": "RS256", "kid": "load-1",
            "n": _b64(n.n.to_bytes((n.n.bit_length() + 7) // 8, "big")),
            "e": _b64(n.e.to_bytes((n.e.bit_length() + 7) // 8, "big"))}


def sign(claims: dict) -> str:
    import jwt

    return jwt.encode(claims, _key, algorithm="RS256", headers={"kid": "load-1"})


def oidc(method: str, path: str, body: bytes, issuer: str):
    u = urllib.parse.urlsplit(path)
    q = dict(urllib.parse.parse_qsl(u.query))
    p = u.path
    j = lambda v: (200, {"content-type": "application/json"}, json.dumps(v).encode())  # noqa: E731
    if p == "/oidc/.well-known/openid-configuration":
        return j({"issuer": issuer, "authorization_endpoint": issuer + "/authorize",
                  "token_endpoint": issuer + "/token", "jwks_uri": issuer + "/jwks",
                  "response_types_supported": ["code"],
                  "id_token_signing_alg_values_supported": ["RS256"],
                  "code_challenge_methods_supported": ["S256"]})
    if p == "/oidc/jwks":
        return j({"keys": [_jwk]})
    if p == "/oidc/authorize":
        email = q.get("x_email")
        if q.get("client_id") != CLIENT_ID or not email or q.get("code_challenge_method") != "S256":
            return 400, {}, b"bad authorize request"
        code = secrets.token_urlsafe(24)
        CODES[code] = {"challenge": q["code_challenge"], "redirect": q["redirect_uri"],
                       "nonce": q["nonce"], "email": email}
        target = q["redirect_uri"] + ("&" if "?" in q["redirect_uri"] else "?") + urllib.parse.urlencode(
            {"code": code, "state": q["state"]})
        return 302, {"location": target}, b""
    if p == "/oidc/token":
        f = dict(urllib.parse.parse_qsl(body.decode()))
        rec = CODES.pop(f.get("code", ""), None)
        if not rec or f.get("client_id") != CLIENT_ID or f.get("client_secret") != CLIENT_SECRET:
            return 400, {"content-type": "application/json"}, b'{"error":"invalid_grant"}'
        digest = _b64(hashlib.sha256(f.get("code_verifier", "").encode()).digest())
        if digest != rec["challenge"] or f.get("redirect_uri") != rec["redirect"]:
            return 400, {"content-type": "application/json"}, b'{"error":"invalid_grant"}'
        now = int(time.time())
        name = rec["email"].split("@")[0].replace(".", " ").title()
        tok = sign({"iss": issuer, "aud": CLIENT_ID, "sub": "sub-" + rec["email"], "iat": now,
                    "exp": now + 300, "email": rec["email"], "email_verified": True,
                    "name": name, "nonce": rec["nonce"]})
        return j({"access_token": "stub-access", "token_type": "Bearer", "id_token": tok})
    return 404, {}, b"not found"


# ------------------------------------------------------------------------------ server


async def main(args):
    init_key()
    STATE["latency"], STATE["jitter"] = args.latency, args.jitter
    issuer = f"http://127.0.0.1:{args.port}/oidc"

    async def handler(method, path, headers, body):
        if path.startswith("/oidc/"):
            return oidc(method, path, body, issuer)
        if path == "/_stats":
            return 200, {"content-type": "application/json"}, json.dumps(
                {k: STATE[k] for k in ("calls", "inflight", "peak", "latency", "jitter", "other_sets", "busy_s", "hist_s", "hist_memory_s") if k in STATE}).encode()
        if path == "/_config" and method == "POST":
            cfg = json.loads(body or b"{}")
            for k in ("latency", "jitter", "status_override"):
                if k in cfg:
                    STATE[k] = cfg[k]
            if cfg.get("reset"):
                STATE["calls"], STATE["peak"], STATE["busy_s"] = {}, STATE["inflight"], {}
                STATE["hist_s"], STATE["hist_memory_s"] = {}, {}
            return 200, {}, b"ok"
        if path.endswith("/chat/completions") and method == "POST":
            req = json.loads(body)
            _t0 = time.perf_counter()  # spec 0154: seconds the stub itself spent on a call (parse, reply, encode), by kind
            kind = kind_of(required_of(req))
            if kind == "other":
                STATE.setdefault("other_sets", {})
                key = ",".join(required_of(req)) or "(no schema)"
                STATE["other_sets"][key] = STATE["other_sets"].get(key, 0) + 1
            STATE["calls"][kind] = STATE["calls"].get(kind, 0) + 1
            track(kind, 1)
            STATE["peak"] = max(STATE["peak"], STATE["inflight"])
            try:
                delay = STATE["latency"] + (STATE["jitter"] * secrets.randbelow(1000) / 1000.0)
                if delay > 0:
                    await asyncio.sleep(delay)
                if STATE["status_override"]:
                    return STATE["status_override"], {}, b'{"error":"rate limit reached"}'
                content = (json.dumps(reply_for(kind, req)) if required_of(req) or "response_format" in req
                           else "A short summary of the topic, written by the stub model.")
                out = {"id": "stub", "object": "chat.completion", "model": req.get("model", "stub"),
                       "choices": [{"index": 0, "message": {"role": "assistant", "content": content},
                                    "finish_reason": "stop"}],
                       "usage": {"prompt_tokens": 400, "completion_tokens": 80}}
                body_out = json.dumps(out).encode()
                STATE.setdefault("busy_s", {})
                STATE["busy_s"][kind] = STATE["busy_s"].get(kind, 0.0) + (time.perf_counter() - _t0)
                return 200, {"content-type": "application/json"}, body_out
            finally:
                track(kind, -1)
        return 404, {}, b"not found"

    server = await aio.serve(handler, "127.0.0.1", args.port)
    print(f"stub listening on 127.0.0.1:{args.port}", flush=True)
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=39410)
    ap.add_argument("--latency", type=float, default=0.0)
    ap.add_argument("--jitter", type=float, default=0.0)
    asyncio.run(main(ap.parse_args()))
