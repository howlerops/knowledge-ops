#!/usr/bin/env python3
"""Write the pull request title and body from files. Nothing here comes from a shell string.

usage: build_pr_body.py REQUEST_DIR SUMMARY_FILE CHECK_DIR OUT_DIR [CI]
       build_pr_body.py --comment REQUEST_DIR SUMMARY_FILE CHECK_DIR OUT_DIR [RUN_URL]

REQUEST_DIR  request_id.txt, title.txt, description.md, and plan.md, pointed.txt,
             follow_up.md when present (from prepare_request.py)
SUMMARY_FILE the agent's summary (text, untrusted)
CHECK_DIR    outcome.txt (`passed` or `failed`) and tail.txt (end of the check log), or absent
OUT_DIR      receives title.txt and body.md, or with --comment comment.md (a follow-up on an
             existing pull request, docs/specs/0222 rule 11)
CI           `will_run` or `needs_a_push` (docs/specs/0220 rule 6); `needs_a_push` adds a note
RUN_URL      this run's page, for the link to its preview

The requester's text and the agent's text are put inside code fences, so neither can write
markup, mention a person or team, or close a keyword for an issue.
"""
import os
import pathlib
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from common import PLAIN_URL, clean_line, valid_request_id


def fenced(text, label=None):
    text = text.strip("\n")
    longest = max([len(m) for m in re.findall(r"`+", text)] + [2])
    fence = "`" * (longest + 1)
    return f"{fence}{label or ''}\n{text}\n{fence}"


CI_NOTE = (
    "CI did not start on this pull request because the workflow pushed it with its own token. "
    "Push any commit to the branch, or add the GitHub App described in docs/DEV-REQUESTS.md."
)


def read(path, default=""):
    try:
        return pathlib.Path(path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return default


def build(request_dir, summary_file, check_dir, out_dir, ci=None):
    request_dir = pathlib.Path(request_dir)
    request_id = read(request_dir / "request_id.txt").strip()
    if not valid_request_id(request_id):
        raise ValueError("bad request id")
    title = clean_line(read(request_dir / "title.txt"))
    description = read(request_dir / "description.md")
    route = clean_line(read(request_dir / "route.txt"))
    summary = read(summary_file).strip() or "(the agent printed no summary)"
    check_dir = pathlib.Path(check_dir)
    outcome = read(check_dir / "outcome.txt").strip()
    if outcome not in ("passed", "failed"):
        outcome = "not_run"
    tail = read(check_dir / "tail.txt").strip()

    pr_title = ("[check failing] " if outcome == "failed" else "") + "Dev request: " + title
    banner = {
        "passed": "Check: **passed** (`scripts/check.sh`).",
        "failed": "Check: **FAILING** (`scripts/check.sh`). Do not merge until it is fixed.",
        "not_run": "Check: **not run**.",
    }[outcome]
    parts = [
        "Draft pull request opened by the dev-request workflow for a change request made in "
        f"the app. Request id: `{request_id}`. It was written by an agent: review it as you "
        "would any other change. It is never merged or marked ready automatically.",
        banner,
        "## Request (quoted, untrusted)",
        "Title:",
        fenced(title),
    ]
    if route:
        parts += ["Route:", fenced(route)]
    parts += ["Description:", fenced(description)]
    plan = read(request_dir / "plan.md").strip("\n")
    if plan.strip():
        parts += ["## Approved plan (quoted, untrusted)", fenced(plan)]
    pointed = clean_line(read(request_dir / "pointed.txt"))
    if pointed:
        parts += ["Pointed at:", fenced(pointed)]
    follow_up = read(request_dir / "follow_up.md").strip("\n")
    if follow_up.strip():
        parts += ["Follow-up (quoted, untrusted):", fenced(follow_up)]
    parts += ["## Agent summary (quoted, untrusted)", fenced(summary)]
    if outcome != "not_run" and tail:
        parts += ["## Check log (end)", fenced(tail)]
    if ci == "needs_a_push":
        parts.insert(2, CI_NOTE)
    out = pathlib.Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "title.txt").write_text(pr_title[:250] + "\n", encoding="utf-8")
    (out / "body.md").write_text("\n\n".join(parts) + "\n", encoding="utf-8")


def build_comment(request_dir, summary_file, check_dir, out_dir, run_url=None):
    """A comment for the pull request a follow-up changed: the follow-up and the agent's summary
    in code fences, the check, and a link to this run's preview."""
    request_dir = pathlib.Path(request_dir)
    request_id = read(request_dir / "request_id.txt").strip()
    if not valid_request_id(request_id):
        raise ValueError("bad request id")
    iteration = read(request_dir / "iteration.txt").strip()
    if not re.fullmatch(r"[1-9][0-9]?", iteration):
        iteration = "?"
    follow_up = read(request_dir / "follow_up.md").strip("\n") or "(none)"
    summary = read(summary_file).strip() or "(the agent printed no summary)"
    outcome = read(pathlib.Path(check_dir) / "outcome.txt").strip()
    if outcome not in ("passed", "failed"):
        outcome = "not_run"
    banner = {
        "passed": "Check: **passed** (`scripts/check.sh`).",
        "failed": "Check: **FAILING** (`scripts/check.sh`). Do not merge until it is fixed.",
        "not_run": "Check: **not run**.",
    }[outcome]
    parts = [
        f"Try {iteration}: the person who asked for this change asked for more, and the "
        "dev-request workflow pushed a new commit to this branch. Review it as you would any "
        "other change.",
        banner,
        "Follow-up (quoted, untrusted):",
        fenced(follow_up),
        "Agent summary (quoted, untrusted):",
        fenced(summary),
    ]
    if run_url and PLAIN_URL.fullmatch(run_url):
        parts.append(f"Before and after pictures: the `dev-request-preview` artifact of {run_url}")
    out = pathlib.Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "comment.md").write_text("\n\n".join(parts) + "\n", encoding="utf-8")


def main(argv):
    if len(argv) in (6, 7) and argv[1] == "--comment":
        try:
            build_comment(*argv[2:])
        except (OSError, ValueError) as e:
            print(f"build_pr_body: {e}", file=sys.stderr)
            return 1
        return 0
    if len(argv) not in (5, 6):
        print("usage: build_pr_body.py REQUEST_DIR SUMMARY_FILE CHECK_DIR OUT_DIR [CI]", file=sys.stderr)
        return 2
    try:
        build(*argv[1:])
    except (OSError, ValueError) as e:
        print(f"build_pr_body: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
