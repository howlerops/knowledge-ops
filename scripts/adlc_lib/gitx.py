"""Thin wrapper around the git command line (any object format; no hash lengths assumed)."""
from __future__ import annotations

import os
import re
import subprocess
from pathlib import Path

from .util import EXIT_GIT, EXIT_USAGE, AdlcError

_CRED = re.compile(r"(?<=://)[^/@\s]+@")


def redact(text: str) -> str:
    """Strip credentials embedded in URLs before anything is printed."""
    return _CRED.sub("", text)


def _base_env() -> dict[str, str]:
    env = dict(os.environ)
    env.pop("GIT_INDEX_FILE", None)  # never inherit an index the caller selected
    env["GIT_TERMINAL_PROMPT"] = "0"
    env["LC_ALL"] = "C"
    return env


def git(root: str | Path, args: list[str], *, env: dict[str, str] | None = None,
        input: str | None = None, check: bool = True) -> subprocess.CompletedProcess:
    full_env = _base_env()
    if env:
        full_env.update(env)
    try:
        proc = subprocess.run(["git", *args], cwd=str(root), env=full_env, input=input,
                              capture_output=True, text=True, encoding="utf-8", errors="replace")
    except FileNotFoundError as exc:
        raise AdlcError("git is not installed or not on PATH", EXIT_GIT) from exc
    if check and proc.returncode != 0:
        detail = redact((proc.stderr or proc.stdout).strip())
        raise AdlcError(f"git {args[0]} failed: {detail}", EXIT_GIT)
    return proc


def repo_root(cwd: str | Path | None = None) -> Path:
    cwd = Path(cwd) if cwd else Path.cwd()
    try:
        proc = subprocess.run(["git", "rev-parse", "--show-toplevel"], cwd=str(cwd),
                              env=_base_env(), capture_output=True, text=True)
    except FileNotFoundError as exc:
        raise AdlcError("git is not installed or not on PATH", EXIT_GIT) from exc
    except OSError as exc:
        raise AdlcError(f"cannot run in {cwd}: {exc}", EXIT_USAGE) from exc
    if proc.returncode != 0 or not proc.stdout.strip():
        raise AdlcError("not inside a git repository work tree (run adlc from inside the repository)",
                        EXIT_USAGE)
    return Path(proc.stdout.strip())


def rev_exists(root: str | Path, rev: str) -> bool:
    return git(root, ["rev-parse", "--verify", "-q", f"{rev}^{{commit}}"], check=False).returncode == 0
