#!/usr/bin/env python3
"""Write result.json and a job summary: the body scripts/dev/callback.py sends (0220 C10).

usage: write_result.py OUT_DIR

Environment (all from job results and outputs, never from request text, except
KO_REQUEST_ID and KO_REQUEST_ITERATION which are validated here):
  KO_REQUEST_ID, KO_REQUEST_ITERATION, KO_AGENT_RESULT, KO_CHECK_JOB_RESULT, KO_PR_JOB_RESULT,
  KO_AGENT_REASON, KO_CHECK_REASON, KO_PR_REASON, KO_CHECK_OUTCOME,
  KO_BRANCH, KO_PR_URL, KO_CI, GITHUB_SERVER_URL, GITHUB_REPOSITORY, GITHUB_RUN_ID,
  GITHUB_STEP_SUMMARY (optional)

The outcome is `opened` when the pull request job succeeded, `refused` for the reasons that
mean the agent's work was not used (no_changes, patch_refused, outside_lane), else `failed`.
Prints `outcome=<outcome>` to standard output; exit status 0 either way.
"""
import json
import os
import pathlib
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from common import (PLAIN_URL, REASONS, REFUSED_REASONS, run_url, valid_iteration,
                    valid_request_id)


def build(env):
    request_id = env.get("KO_REQUEST_ID", "")
    if not valid_request_id(request_id):
        request_id = None
    opened = env.get("KO_PR_JOB_RESULT") == "success"
    branch = env.get("KO_BRANCH", "")
    if not re.fullmatch(r"dev/cr_[A-Za-z0-9_-]{22}", branch):
        branch = None
    url = env.get("KO_PR_URL", "")
    if not PLAIN_URL.fullmatch(url):
        url = None
    iteration = env.get("KO_REQUEST_ITERATION", "")
    iteration = int(iteration) if valid_iteration(iteration) else 1
    ci = env.get("KO_CI", "")
    if ci not in ("will_run", "needs_a_push"):
        ci = None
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
    if opened:
        outcome = "opened"
    elif reason in REFUSED_REASONS:
        outcome = "refused"
    else:
        outcome = "failed"
    return {
        "request_id": request_id,
        "outcome": outcome,
        "iteration": iteration,
        "branch": branch if opened else None,
        "pull_request_url": url if opened else None,
        "check": check if opened else "not_run",
        "reason": reason,
        "canary_id": None,
        "run_url": run_url(env),
        "ci": ci if opened else None,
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
        if result["ci"] == "needs_a_push":
            lines.append("- CI did not start on the pull request: push any commit to the branch, "
                         "or add the GitHub App described in docs/DEV-REQUESTS.md.")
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
