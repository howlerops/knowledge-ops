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

REASONS = (
    "invalid_request",
    "not_configured",
    "agent_failed",
    "no_changes",
    "patch_refused",
    "patch_does_not_apply",
    "push_failed",
    "pull_request_failed",
)


class Refused(Exception):
    """Input that must stop the run. The message is fixed text and never echoes the input."""

    def __init__(self, reason, message):
        super().__init__(message)
        self.reason = reason


def valid_request_id(value):
    return isinstance(value, str) and REQUEST_ID.fullmatch(value) is not None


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
