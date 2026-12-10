#!/usr/bin/env python3
"""Write the pull request title and body from files. Nothing here comes from a shell string.

usage: build_pr_body.py REQUEST_DIR SUMMARY_FILE CHECK_DIR OUT_DIR

REQUEST_DIR  request_id.txt, title.txt, description.md (from prepare_request.py)
SUMMARY_FILE the agent's summary (text, untrusted)
CHECK_DIR    outcome.txt (`passed` or `failed`) and tail.txt (end of the check log), or absent
OUT_DIR      receives title.txt and body.md

The requester's text and the agent's text are put inside code fences, so neither can write
markup, mention a person or team, or close a keyword for an issue.
"""
import os
import pathlib
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from common import clean_line, valid_request_id


def fenced(text, label=None):
    text = text.strip("\n")
    longest = max([len(m) for m in re.findall(r"`+", text)] + [2])
    fence = "`" * (longest + 1)
    return f"{fence}{label or ''}\n{text}\n{fence}"


def read(path, default=""):
    try:
        return pathlib.Path(path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return default


def build(request_dir, summary_file, check_dir, out_dir):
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
    parts += ["Description:", fenced(description), "## Agent summary (quoted, untrusted)", fenced(summary)]
    if outcome != "not_run" and tail:
        parts += ["## Check log (end)", fenced(tail)]
    out = pathlib.Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "title.txt").write_text(pr_title[:250] + "\n", encoding="utf-8")
    (out / "body.md").write_text("\n\n".join(parts) + "\n", encoding="utf-8")


def main(argv):
    if len(argv) != 5:
        print("usage: build_pr_body.py REQUEST_DIR SUMMARY_FILE CHECK_DIR OUT_DIR", file=sys.stderr)
        return 2
    try:
        build(*argv[1:])
    except (OSError, ValueError) as e:
        print(f"build_pr_body: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
