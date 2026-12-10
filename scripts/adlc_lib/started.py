"""Started records: `work/started/<id>.toml` in a working tree, written by `adlc start` and `claim`.

Local state only: never committed. A record says which commit an item was started from; `lane`
and `verify` compare against that commit, so work that was already on the branch before the item
started is not counted against it. Several items may have records in one shared working tree.
"""
from __future__ import annotations

import tomllib
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path

from . import tomlw
from .gitx import git
from .util import EXIT_REFUSED, EXIT_USAGE, AdlcError, format_time, parse_time

STARTED_DIR = "work/started"
REQUIRED = {"id": str, "agent": str, "started_at": str, "base": str}


@dataclass(frozen=True)
class Started:
    id: str
    agent: str
    started_at: datetime
    base: str

    def to_toml(self) -> str:
        return tomlw.dumps({"id": self.id, "agent": self.agent, "started_at": format_time(self.started_at),
                            "base": self.base})


def is_started_record(path: str) -> bool:
    """True for a started record path (work/started/<name>.toml), which lane checks never count."""
    prefix = STARTED_DIR + "/"
    return path.startswith(prefix) and path.endswith(".toml") and "/" not in path[len(prefix):]


def started_path(root: Path, item_id: str) -> Path:
    return root / STARTED_DIR / f"{item_id}.toml"


def head_commit(root: Path) -> str:
    proc = git(root, ["rev-parse", "--verify", "-q", "HEAD^{commit}"], check=False)
    if proc.returncode != 0 or not proc.stdout.strip():
        raise AdlcError("no commit is checked out (HEAD); cannot record a start commit", EXIT_USAGE)
    return proc.stdout.strip()


def read_started(root: Path) -> tuple[dict[str, Started], list[str]]:
    """Return (valid records by item id, problems with the other files)."""
    records: dict[str, Started] = {}
    problems: list[str] = []
    d = root / STARTED_DIR
    for path in sorted(d.glob("*.toml")) if d.is_dir() else []:
        rel = f"{STARTED_DIR}/{path.name}"
        try:
            raw = tomllib.loads(path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
            problems.append(f"{rel}: invalid: {exc}")
            continue
        errs: list[str] = []
        for key in raw:
            if key not in REQUIRED:
                errs.append(f"unknown key {key!r}")
        for key, typ in REQUIRED.items():
            if not isinstance(raw.get(key), typ) or not raw.get(key):
                errs.append(f"missing or invalid key {key!r}")
        if isinstance(raw.get("id"), str) and raw["id"] != path.stem:
            errs.append(f"id {raw['id']!r} does not match file name {path.stem}.toml")
        started_at = None
        if isinstance(raw.get("started_at"), str):
            try:
                started_at = parse_time(raw["started_at"])
            except ValueError as exc:
                errs.append(f"started_at: {exc}")
        if errs or started_at is None:
            problems.extend(f"{rel}: {e}" for e in errs)
            continue
        records[raw["id"]] = Started(raw["id"], raw["agent"], started_at, raw["base"])
    return records, problems


def write_started(root: Path, item_id: str, agent: str, now: datetime, base: str, *,
                  force: bool = False) -> Started:
    """Record that `agent` started `item_id` from `base` in this working tree.

    Idempotent for the same agent: an existing record keeps the base it was started from, so the
    lane still covers everything since the first start. Another agent's record is refused unless
    `force` is given.
    """
    if not force:
        current = read_started(root)[0].get(item_id)
        if current is not None:
            if current.agent == agent:
                return current
            raise AdlcError(f"{item_id} was started by {current.agent} in this working tree "
                            f"(use --force to take it over)", EXIT_REFUSED)
    rec = Started(item_id, agent, now, base)
    path = started_path(root, item_id)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(rec.to_toml(), encoding="utf-8")
    return rec


def remove_started(root: Path, item_id: str) -> bool:
    path = started_path(root, item_id)
    if path.is_file():
        path.unlink()
        return True
    return False
