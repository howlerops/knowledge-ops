"""Shared checks for the dev-request scripts. Standard library only.

Everything a person typed (title, description, route) is hostile text. It is only ever read
from environment variables or files, validated here, and written to files.
"""
import re

# The server emits `cr_` plus the URL-safe, unpadded base64 of 16 random bytes: 22 characters
# from [A-Za-z0-9_-] (crates/api/src/dev.rs: `format!("cr_{}", random_token(16))`).
REQUEST_ID = re.compile(r"cr_[A-Za-z0-9_-]{22}")

# crates/api/src/dev.rs: MAX_TITLE_CHARS, MAX_DESCRIPTION_CHARS, MAX_ROUTE_CHARS.
MAX_TITLE = 120
MAX_DESCRIPTION = 8000
MAX_ROUTE = 512

# The codes of docs/specs/0220 C3 the workflow can send. The server turns each into a sentence.
REASONS = (
    "invalid_request",
    "not_configured",
    "agent_failed",
    "no_changes",
    "patch_refused",
    "outside_lane",
    "patch_does_not_apply",
    "push_failed",
    "pull_request_failed",
    "branch_changed",
    "ready_failed",
)
# Codes that mean the agent's work was looked at and not used: the result's outcome is `refused`.
REFUSED_REASONS = ("no_changes", "patch_refused", "outside_lane")

# Dispatch inputs of docs/specs/0220 C10 (the server sends them; all strings).
ACTIONS = ("build", "revise", "ready")
LANES = ("ui", "wide")
ITERATION = re.compile(r"[1-9][0-9]?")  # 1 to 99
MAX_PLAN = 6000
MAX_FOLLOW_UP = 4000
MAX_POINTED = 1000

# A pull request or run link may only be a plain https address.
PLAIN_URL = re.compile(r"https://[A-Za-z0-9.-]+/[A-Za-z0-9._/-]+")
REPOSITORY = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")


class Refused(Exception):
    """Input that must stop the run. The message is fixed text and never echoes the input."""

    def __init__(self, reason, message):
        super().__init__(message)
        self.reason = reason


def valid_request_id(value):
    return isinstance(value, str) and REQUEST_ID.fullmatch(value) is not None


def valid_iteration(value):
    return isinstance(value, str) and ITERATION.fullmatch(value) is not None


def branch_of(request_id):
    """The request's branch, `dev/<id>`, or None for an id that is not valid."""
    return f"dev/{request_id}" if valid_request_id(request_id) else None


def run_url(env):
    """This run's page, built from the runner's own variables, or None when they are not plain."""
    server = env.get("GITHUB_SERVER_URL", "")
    repo = env.get("GITHUB_REPOSITORY", "")
    run_id = env.get("GITHUB_RUN_ID", "")
    if server != "https://github.com" or not REPOSITORY.fullmatch(repo) or not re.fullmatch(r"[0-9]{1,20}", run_id):
        return None
    return f"{server}/{repo}/actions/runs/{run_id}"


def _drop_controls(text, keep_newline):
    out = []
    for ch in text:
        if ch in ("\n", "\t") and keep_newline:
            out.append(ch)
        elif ch.isprintable() or ch == " ":
            out.append(ch)
        else:
            out.append(" ")
    return "".join(out)


def clean_line(text):
    """One line: control characters, newlines and runs of spaces become single spaces."""
    return " ".join(_drop_controls(text, False).split())


def clean_text(text):
    """Several lines: CRLF folded, control characters other than tab and newline replaced."""
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    return _drop_controls(text, True).strip("\n")
