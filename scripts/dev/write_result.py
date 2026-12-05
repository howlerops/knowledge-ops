#!/usr/bin/env python3
"""Write result.json and a job summary, in the shape a later server callback will send.

usage: write_result.py OUT_DIR

Environment (all from job results and outputs, never from request text, except
KO_REQUEST_ID which is validated here):
  KO_REQUEST_ID, KO_AGENT_RESULT, KO_CHECK_JOB_RESULT, KO_PR_JOB_RESULT,
  KO_AGENT_REASON, KO_CHECK_REASON, KO_PR_REASON, KO_CHECK_OUTCOME,
  KO_BRANCH, KO_PR_URL, GITHUB_STEP_SUMMARY (optional)

Prints `outcome=opened` or `outcome=failed` to standard output; exit status 0 either way.
"""
import json
import os
import pathlib
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from common import REASONS, valid_request_id


def build(env):
    request_id = env.get("KO_REQUEST_ID", "")
    if not valid_request_id(request_id):
        request_id = None
    opened = env.get("KO_PR_JOB_RESULT") == "success"
    branch = env.get("KO_BRANCH", "")
    if not re.fullmatch(r"dev/cr_[A-Za-z0-9_-]{22}", branch):
        branch = None
    url = env.get("KO_PR_URL", "")
    if not re.fullmatch(r"https://[A-Za-z0-9.-]+/[A-Za-z0-9._/-]+", url):
        url = None
    check = env.get("KO_CHECK_OUTCOME", "")
    if check not in ("passed", "failed"):
        check = "not_run"
    reason = None
    if not opened:
        for key, job in (
            ("KO_AGENT_REASON", "KO_AGENT_RESULT"),
            ("KO_CHECK_REASON", "KO_CHECK_JOB_RESULT"),
            ("KO_PR_REASON", "KO_PR_JOB_RESULT"),
        ):
            value = env.get(key, "")
            if value in REASONS:
                reason = value
                break
            if env.get(job) not in (None, "", "success", "skipped"):
                reason = {
                    "KO_AGENT_RESULT": "agent_failed",
                    "KO_CHECK_JOB_RESULT": "patch_does_not_apply",
                    "KO_PR_JOB_RESULT": "push_failed",
                }[job]
                break
        if reason is None:
            reason = "invalid_request" if request_id is None else "agent_failed"
    return {
        "request_id": request_id,
        "outcome": "opened" if opened else "failed",
        "branch": branch if opened else None,
        "pull_request_url": url if opened else None,
        "check": check if opened else "not_run",
        "reason": reason,
        "canary_id": None,
    }


def summary(result):
    lines = ["## Dev request", ""]
    lines.append(f"- Request: `{result['request_id']}`" if result["request_id"] else "- Request: invalid id")
    lines.append(f"- Outcome: **{result['outcome']}**")
    if result["branch"]:
        lines.append(f"- Branch: `{result['branch']}`")
    if result["pull_request_url"]:
        lines.append(f"- Draft pull request: {result['pull_request_url']}")
    if result["outcome"] == "opened":
        lines.append(f"- Check: {result['check']}")
    else:
        lines.append(f"- Reason: `{result['reason']}`")
    return "\n".join(lines) + "\n"


def main(argv):
    if len(argv) != 2:
        print("usage: write_result.py OUT_DIR", file=sys.stderr)
        return 2
    result = build(os.environ)
    out = pathlib.Path(argv[1])
    out.mkdir(parents=True, exist_ok=True)
    (out / "result.json").write_text(json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    text = summary(result)
    target = os.environ.get("GITHUB_STEP_SUMMARY")
    if target:
        with open(target, "a", encoding="utf-8") as f:
            f.write(text)
    sys.stdout.write(text)
    print(f"outcome={result['outcome']}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
