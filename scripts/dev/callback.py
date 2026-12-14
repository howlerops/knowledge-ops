#!/usr/bin/env python3
"""Tell the app what happened to a change request: a signed POST to R21 (docs/specs/0220 C10).

usage: callback.py send RESULT_JSON [--warn-only]   send result.json as written by write_result.py
       callback.py started [--warn-only]            the build started (the workflow's first job)
       callback.py ready                            the ready job's result (0222 rule 14)
       callback.py closed                           the pull request was merged or closed (rule 15)

Standard library only. Reads from the environment:
  KO_DEV_SERVER_URL        the app's public https origin (repository variable)
  KO_DEV_CALLBACK_SECRET   the shared signing secret (repository secret)
  KO_DEV_CALLBACK_ALLOW_LOCAL=1  lets http://127.0.0.1 and http://localhost through (tests only)
  started: KO_REQUEST_ID, KO_REQUEST_ITERATION, GITHUB_SERVER_URL, GITHUB_REPOSITORY, GITHUB_RUN_ID
  ready:   KO_REQUEST_ID, KO_REQUEST_ITERATION, KO_PR_URL (empty when the pull request was not
           made ready, which sends ready_failed)
  closed:  KO_HEAD_REF (`dev/<request id>`), KO_PR_MERGED (`true` or `false`), KO_PR_URL

Neither the address nor the secret is ever printed. A missing setting is said plainly; with
--warn-only it is a warning and the exit status is 0, otherwise the exit status is 1.
"""
import hashlib
import hmac
import json
import os
import pathlib
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from common import PLAIN_URL, branch_of, run_url, valid_iteration, valid_request_id

NOT_SET = (
    "The app was not told the result: set the repository variable KO_DEV_SERVER_URL and the "
    "secret KO_DEV_CALLBACK_SECRET (see docs/DEV-REQUESTS.md)."
)
BAD_URL = "KO_DEV_SERVER_URL must be the app's https address, with no path. The app was not told the result."
SIGNATURE_HEADER = "X-KO-Signature"
TIMEOUT = 30
DELAYS = (1, 2, 4)  # three retries on no answer or a 5xx; a sleeping Machine wakes on the first


class NotSent(Exception):
    """The app was not told. The message is fixed text: no address, secret or body."""


def sign(secret, t, body):
    """`v1` for a JSON callback: HMAC-SHA256(secret, "<t>." + body)."""
    msg = str(t).encode() + b"." + body
    return hmac.new(secret.encode(), msg, hashlib.sha256).hexdigest()


def sign_upload(secret, t, path, body):
    """`v1` for an upload: HMAC-SHA256(secret, "<t>." + "PUT " + path + "." + body)."""
    msg = str(t).encode() + b".PUT " + path.encode() + b"." + body
    return hmac.new(secret.encode(), msg, hashlib.sha256).hexdigest()


def header(v1, t):
    return f"t={t},v1={v1}"


def settings(env):
    """(origin, secret) or NotSent."""
    url = env.get("KO_DEV_SERVER_URL", "").strip()
    secret = env.get("KO_DEV_CALLBACK_SECRET", "")
    if not url or not secret:
        raise NotSent(NOT_SET)
    parts = urllib.parse.urlsplit(url)
    local = env.get("KO_DEV_CALLBACK_ALLOW_LOCAL") == "1" and parts.scheme == "http" and parts.hostname in (
        "127.0.0.1", "localhost")
    if (parts.scheme != "https" and not local) or not parts.hostname or parts.username or parts.password \
            or parts.path not in ("", "/") or parts.query or parts.fragment:
        raise NotSent(BAD_URL)
    return f"{parts.scheme}://{parts.netloc}", secret


def _send(origin, method, path, body, signature, content_type, sleep=time.sleep, out=sys.stdout):
    """Send once, retrying three times on no answer or a 5xx. Returns (status, parsed JSON or None)."""
    last = None
    for attempt in range(len(DELAYS) + 1):
        if attempt:
            sleep(DELAYS[attempt - 1])
        req = urllib.request.Request(origin + path, data=body, method=method, headers={
            "content-type": content_type, SIGNATURE_HEADER: signature, "user-agent": "ko-dev-request"})
        try:
            with urllib.request.urlopen(req, timeout=TIMEOUT) as resp:
                return resp.status, _json(resp.read())
        except urllib.error.HTTPError as e:
            # 507 (no room for a bundle) is an answer: trying again would not help.
            if e.code < 500 or e.code == 507:
                return e.code, _json(e.read())
            last = f"the app answered {e.code}"
        except (urllib.error.URLError, OSError) as e:
            last = "the app did not answer"
        print(f"{last}; trying again" if attempt < len(DELAYS) else last, file=out)
    raise NotSent(f"The app was not told the result: {last}.")


def _json(raw):
    try:
        value = json.loads(raw.decode("utf-8"))
        return value if isinstance(value, dict) else None
    except (UnicodeDecodeError, ValueError):
        return None


def _code(answer):
    code = (answer or {}).get("code")
    return code if isinstance(code, str) and re.fullmatch(r"[a-z_]{1,40}", code) else "unknown"


def post_result(env, result, sleep=time.sleep, now=time.time, out=sys.stdout):
    """POST one result to R21. Returns the app's answer."""
    origin, secret = settings(env)
    request_id = result.get("request_id")
    if not valid_request_id(request_id):
        raise NotSent("The result has no valid request id, so the app was not told.")
    body = json.dumps(result, sort_keys=True, separators=(",", ":")).encode()
    t = int(now())
    path = f"/v1/dev/requests/{request_id}/result"
    status, answer = _send(origin, "POST", path, body, header(sign(secret, t, body), t),
                           "application/json", sleep, out)
    if status != 200:
        raise NotSent(f"The app refused the result ({status} {_code(answer)}).")
    return answer or {}


def put_upload(env, path, body, content_type, sleep=time.sleep, now=time.time, out=sys.stdout):
    """PUT a signed upload (R22, R23) to `path` (no host, no query). Returns (status, answer)."""
    origin, secret = settings(env)
    t = int(now())
    status, answer = _send(origin, "PUT", path, body, header(sign_upload(secret, t, path, body), t),
                           content_type, sleep, out)
    if status not in (200, 201):
        raise NotSent(f"The app refused the upload ({status} {_code(answer)}).")
    return status, answer or {}


def _base(request_id, outcome):
    return {"request_id": request_id, "outcome": outcome, "branch": None, "pull_request_url": None,
            "check": None, "reason": None, "canary_id": None}


def _request(env):
    request_id = env.get("KO_REQUEST_ID", "")
    if not valid_request_id(request_id):
        raise NotSent("The request id is not valid, so the app was not told.")
    iteration = env.get("KO_REQUEST_ITERATION", "") or "1"
    if not valid_iteration(iteration):
        raise NotSent("The iteration is not valid, so the app was not told.")
    return request_id, int(iteration)


def started(env):
    request_id, iteration = _request(env)
    body = _base(request_id, "started")
    body["iteration"] = iteration
    body["run_url"] = run_url(env)
    return body


def ready(env):
    request_id, iteration = _request(env)
    url = env.get("KO_PR_URL", "").strip()
    if PLAIN_URL.fullmatch(url):
        body = _base(request_id, "ready_for_review")
        body["pull_request_url"] = url
        body["branch"] = branch_of(request_id)
    else:
        body = _base(request_id, "ready_failed")
        body["reason"] = "ready_failed"
    body["iteration"] = iteration
    return body


def closed(env):
    ref = env.get("KO_HEAD_REF", "")
    request_id = ref[len("dev/"):] if ref.startswith("dev/") else ""
    if not valid_request_id(request_id):
        raise NotSent("The branch is not a change request's branch, so the app was not told.")
    merged = env.get("KO_PR_MERGED", "")
    if merged not in ("true", "false"):
        raise NotSent("Whether the pull request was merged is not known, so the app was not told.")
    body = _base(request_id, "merged" if merged == "true" else "closed")
    body["branch"] = ref
    url = env.get("KO_PR_URL", "").strip()
    if PLAIN_URL.fullmatch(url):
        body["pull_request_url"] = url
    return body


def main(argv, env=None, sleep=time.sleep):
    env = os.environ if env is None else env
    args = [a for a in argv[1:] if a != "--warn-only"]
    warn_only = "--warn-only" in argv[1:]
    try:
        if args[:1] == ["send"] and len(args) == 2:
            result = json.loads(pathlib.Path(args[1]).read_text(encoding="utf-8"))
            if not isinstance(result, dict):
                raise NotSent("result.json is not an object, so the app was not told.")
        elif args == ["started"]:
            result = started(env)
        elif args == ["ready"]:
            result = ready(env)
        elif args == ["closed"]:
            result = closed(env)
        else:
            print(__doc__.split("\n\n")[1], file=sys.stderr)
            return 2
        answer = post_result(env, result, sleep=sleep)
    except (NotSent, OSError, ValueError) as e:
        message = str(e) if isinstance(e, NotSent) else "The result could not be read, so the app was not told."
        print(f"::{'warning' if warn_only else 'error'}::{message}")
        return 0 if warn_only else 1
    status = answer.get("status")
    shown = status if isinstance(status, str) and re.fullmatch(r"[a-z_]{1,40}", status) else "?"
    extra = " (an older try; nothing changed)" if answer.get("stale") is True else ""
    print(f"The app was told: {result['outcome']}. Its status is now {shown}{extra}.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
