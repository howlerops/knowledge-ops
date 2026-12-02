"""Shared helpers: errors, exit codes, time, id validation and path globs."""
from __future__ import annotations

import functools
import re
from datetime import datetime, timezone

EXIT_OK = 0
EXIT_PROBLEM = 1  # validation failures, lane violations, failed verification
EXIT_USAGE = 2  # bad arguments, unknown item, not in a repository
EXIT_REFUSED = 3  # claim refused: already claimed, landed, not ready, not the holder
EXIT_GIT = 4  # git or remote failure


class AdlcError(Exception):
    """A failure with a process exit code and a message that is safe to print."""

    def __init__(self, message: str, code: int = EXIT_PROBLEM):
        super().__init__(message)
        self.message = message
        self.code = code


# ---- ids ------------------------------------------------------------------

ID_RE = re.compile(r"^[0-9A-Za-z_]+$")


def check_id(value: str) -> str:
    if not isinstance(value, str) or not ID_RE.match(value):
        raise AdlcError(f"invalid item id {value!r} (letters, digits and underscore only)", EXIT_USAGE)
    return value


# ---- time (UTC, RFC 3339) -------------------------------------------------

def utcnow() -> datetime:
    return datetime.now(timezone.utc).replace(microsecond=0)


def parse_time(text: str) -> datetime:
    if not isinstance(text, str):
        raise ValueError(f"not a timestamp: {text!r}")
    try:
        dt = datetime.fromisoformat(text)
    except ValueError as exc:
        raise ValueError(f"not an RFC 3339 timestamp: {text!r}") from exc
    if dt.tzinfo is None:
        raise ValueError(f"timestamp has no timezone: {text!r}")
    return dt.astimezone(timezone.utc).replace(microsecond=0)


def format_time(dt: datetime) -> str:
    return dt.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


# ---- globs ----------------------------------------------------------------
# `**` as a whole path segment matches any number of segments (a trailing `/**`
# needs at least one); `*` and `?` never cross `/`. No character classes.

_FORBIDDEN_GLOB_CHARS = set("[]{}\\")


def glob_problem(pattern: object) -> str | None:
    """Return why a glob is malformed, or None when it is well-formed."""
    if not isinstance(pattern, str) or not pattern:
        return "glob must be a non-empty string"
    if pattern.startswith("/"):
        return f"glob {pattern!r} must be relative to the repository root"
    if pattern.endswith("/"):
        return f"glob {pattern!r} must not end with '/'"
    if any(c in _FORBIDDEN_GLOB_CHARS for c in pattern):
        return f"glob {pattern!r} uses an unsupported character (one of []{{}}\\)"
    if any(ord(c) < 32 for c in pattern):
        return f"glob {pattern!r} contains a control character"
    for seg in pattern.split("/"):
        if seg == "":
            return f"glob {pattern!r} has an empty path segment"
        if seg in (".", ".."):
            return f"glob {pattern!r} must not contain '.' or '..' segments"
        if "**" in seg and seg != "**":
            return f"glob {pattern!r}: '**' must be a whole path segment"
    return None


@functools.lru_cache(maxsize=1024)
def _segment_re(seg: str) -> re.Pattern[str]:
    out = []
    for ch in seg:
        if ch == "*":
            out.append("[^/]*")
        elif ch == "?":
            out.append("[^/]")
        else:
            out.append(re.escape(ch))
    return re.compile("".join(out) + r"\Z", re.DOTALL)


def _match(pat: tuple[str, ...], path: tuple[str, ...]) -> bool:
    if not pat:
        return not path
    head = pat[0]
    if head == "**":
        if len(pat) == 1:
            return len(path) >= 1
        return any(_match(pat[1:], path[i:]) for i in range(len(path) + 1))
    if not path:
        return False
    return bool(_segment_re(head).match(path[0])) and _match(pat[1:], path[1:])


def glob_match(pattern: str, path: str) -> bool:
    return _match(tuple(pattern.split("/")), tuple(path.split("/")))
