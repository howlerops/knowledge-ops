"""Claims: one TOML file per item on a dedicated ref, with git as the lock.

Every mutation builds a commit on top of the fetched claims ref using plumbing and a
temporary index file, then pushes it fast-forward only. The caller's working tree, index
and branches are never touched (the only local ref written is the cache ref below).
"""
from __future__ import annotations

import shutil
import tempfile
import tomllib
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Callable

from . import tomlw
from .gitx import git, redact
from .model import Config
from .util import EXIT_GIT, EXIT_REFUSED, AdlcError, format_time, parse_time

CACHE_REF = "refs/adlc/claims-cache"  # local mirror of the remote claims ref
MAX_RETRIES = 5
_EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)


@dataclass(frozen=True)
class Claim:
    id: str
    agent: str
    claimed_at: datetime
    expires_at: datetime
    base: str
    broken: bool = False  # unparseable file on the claims ref; treated as expired

    def expired(self, now: datetime) -> bool:
        return self.broken or self.expires_at <= now

    def to_toml(self) -> str:
        return tomlw.dumps({"id": self.id, "agent": self.agent, "claimed_at": format_time(self.claimed_at),
                            "expires_at": format_time(self.expires_at), "base": self.base})

    @staticmethod
    def parse(item_id: str, text: str) -> "Claim":
        try:
            raw = tomllib.loads(text)
            if raw.get("id") != item_id:
                raise ValueError("id does not match file name")
            return Claim(item_id, str(raw["agent"]), parse_time(raw["claimed_at"]),
                         parse_time(raw["expires_at"]), str(raw["base"]))
        except (tomllib.TOMLDecodeError, KeyError, ValueError, TypeError):
            return Claim(item_id, "", _EPOCH, _EPOCH, "", broken=True)


# ---- reading ---------------------------------------------------------------

def fetch_claims(root: Path, cfg: Config) -> str | None:
    """Fetch the remote claims ref into the cache ref; return its commit id (None if absent)."""
    out = git(root, ["ls-remote", cfg.remote, cfg.claims_ref]).stdout
    present = any(line.split("\t")[-1].strip() == cfg.claims_ref for line in out.splitlines())
    if not present:
        git(root, ["update-ref", "-d", CACHE_REF], check=False)
        return None
    git(root, ["fetch", "--quiet", "--no-tags", "--refmap=", cfg.remote, f"+{cfg.claims_ref}:{CACHE_REF}"])
    return git(root, ["rev-parse", "--verify", CACHE_REF]).stdout.strip()


def cached_commit(root: Path) -> str | None:
    proc = git(root, ["rev-parse", "--verify", "-q", CACHE_REF], check=False)
    return proc.stdout.strip() if proc.returncode == 0 else None


def read_claims(root: Path, commit: str | None) -> dict[str, Claim]:
    if not commit:
        return {}
    listing = git(root, ["ls-tree", "-r", "-z", "--name-only", commit, "--", "claims/"]).stdout
    claims: dict[str, Claim] = {}
    for name in filter(None, listing.split("\0")):
        if not (name.startswith("claims/") and name.endswith(".toml")) or name.count("/") != 1:
            continue
        item_id = name[len("claims/"):-len(".toml")]
        text = git(root, ["cat-file", "blob", f"{commit}:{name}"]).stdout
        claims[item_id] = Claim.parse(item_id, text)
    return claims


def load_claims(root: Path, cfg: Config, offline: bool) -> dict[str, Claim]:
    commit = cached_commit(root) if offline else fetch_claims(root, cfg)
    return read_claims(root, commit)


# ---- default branch / base -------------------------------------------------

def resolve_base(root: Path, cfg: Config) -> str:
    """Commit id of the remote's default branch, else the local HEAD."""
    proc = git(root, ["ls-remote", "--symref", cfg.remote, "HEAD"], check=False)
    if proc.returncode == 0:
        for line in proc.stdout.splitlines():
            parts = line.split("\t")
            if len(parts) == 2 and parts[1] == "HEAD" and not parts[0].startswith("ref:"):
                return parts[0].strip()
    head = git(root, ["rev-parse", "--verify", "-q", "HEAD"], check=False)
    if head.returncode == 0:
        return head.stdout.strip()
    raise AdlcError("cannot determine the default branch commit (remote HEAD and local HEAD unavailable)",
                    EXIT_GIT)


# ---- the atomic mutation ----------------------------------------------------

def _identity_env(root: Path) -> dict[str, str]:
    if git(root, ["var", "GIT_COMMITTER_IDENT"], check=False).returncode == 0 and \
            git(root, ["var", "GIT_AUTHOR_IDENT"], check=False).returncode == 0:
        return {}
    return {"GIT_AUTHOR_NAME": "adlc", "GIT_AUTHOR_EMAIL": "adlc@localhost",
            "GIT_COMMITTER_NAME": "adlc", "GIT_COMMITTER_EMAIL": "adlc@localhost"}


def build_commit(root: Path, parent: str | None, changes: dict[str, Claim | None], message: str) -> str | None:
    """Commit `changes` (item id -> new claim, or None to delete) on top of `parent`.

    Uses a temporary index outside the repository; returns None if the tree is unchanged.
    """
    tmp = tempfile.mkdtemp(prefix="adlc-index-")
    try:
        env = {"GIT_INDEX_FILE": str(Path(tmp) / "index")}
        if parent:
            git(root, ["read-tree", parent], env=env)
        for item_id, claim in sorted(changes.items()):
            path = f"claims/{item_id}.toml"
            if claim is None:
                git(root, ["update-index", "--force-remove", "--", path], env=env)
            else:
                blob = git(root, ["hash-object", "-w", "--stdin"], input=claim.to_toml()).stdout.strip()
                git(root, ["update-index", "--add", "--cacheinfo", f"100644,{blob},{path}"], env=env)
        tree = git(root, ["write-tree"], env=env).stdout.strip()
        if parent and tree == git(root, ["rev-parse", f"{parent}^{{tree}}"]).stdout.strip():
            return None
        args = ["commit-tree", tree, "-m", message]
        if parent:
            args += ["-p", parent]
        return git(root, args, env=_identity_env(root)).stdout.strip()
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def _push(root: Path, cfg: Config, commit: str) -> str:
    """Fast-forward-only push. Returns 'ok', or 'moved' when the ref moved under us."""
    proc = git(root, ["push", "--porcelain", "--no-verify", cfg.remote, f"{commit}:{cfg.claims_ref}"],
               check=False)
    if proc.returncode == 0:
        return "ok"
    text = proc.stdout + proc.stderr
    low = text.lower()
    if "[rejected]" in text or "failed to update ref" in low or "cannot lock ref" in low \
            or "unable to lock" in low:
        return "moved"
    raise AdlcError("git push failed: " + redact(text.strip()), EXIT_GIT)


Decide = Callable[[dict[str, Claim]], "dict[str, Claim | None] | None"]


def mutate_claims(root: Path, cfg: Config, decide: Decide, message: str, *,
                  before_push: Callable[[int], None] | None = None) -> tuple[bool, int]:
    """Apply a change to the claims ref atomically. Returns (pushed, attempts).

    `decide` sees the freshly fetched claims and returns the changes (or None for none); it may
    raise AdlcError to refuse. When the push loses a race the whole thing is redone from a
    fresh fetch, up to MAX_RETRIES times.
    """
    for attempt in range(MAX_RETRIES + 1):
        parent = fetch_claims(root, cfg)
        changes = decide(read_claims(root, parent))
        if not changes:
            return False, attempt + 1
        commit = build_commit(root, parent, changes, message)
        if commit is None:
            return False, attempt + 1
        if before_push is not None:
            before_push(attempt)
        if _push(root, cfg, commit) == "ok":
            fetch_claims(root, cfg)  # refresh the cache with what we just published
            return True, attempt + 1
    raise AdlcError(f"claims ref {cfg.claims_ref} kept moving; gave up after {MAX_RETRIES} retries", EXIT_GIT)


# ---- operations -------------------------------------------------------------

def claim_item(root: Path, cfg: Config, item_id: str, agent: str, now: datetime, base: str, *,
               before_push: Callable[[int], None] | None = None) -> Claim:
    new = Claim(item_id, agent, now, now + timedelta(minutes=cfg.lease_minutes), base)

    def decide(claims: dict[str, Claim]):
        existing = claims.get(item_id)
        if existing is not None and not existing.expired(now):
            raise AdlcError(f"{item_id} is already claimed by {existing.agent} until "
                            f"{format_time(existing.expires_at)}", EXIT_REFUSED)
        return {item_id: new}

    mutate_claims(root, cfg, decide, f"adlc: claim {item_id} for {agent}", before_push=before_push)
    return new


def heartbeat_item(root: Path, cfg: Config, item_id: str, agent: str, now: datetime) -> Claim:
    result: list[Claim] = []

    def decide(claims: dict[str, Claim]):
        existing = claims.get(item_id)
        if existing is None or existing.broken:
            raise AdlcError(f"{item_id} has no claim", EXIT_REFUSED)
        if existing.agent != agent:
            raise AdlcError(f"{item_id} is claimed by {existing.agent}, not {agent}", EXIT_REFUSED)
        new = Claim(item_id, agent, existing.claimed_at, now + timedelta(minutes=cfg.lease_minutes),
                    existing.base)
        result[:] = [new]
        return {item_id: new}

    mutate_claims(root, cfg, decide, f"adlc: heartbeat {item_id} for {agent}")
    return result[0]


def release_item(root: Path, cfg: Config, item_id: str, agent: str, force: bool = False) -> Claim:
    result: list[Claim] = []

    def decide(claims: dict[str, Claim]):
        existing = claims.get(item_id)
        if existing is None:
            raise AdlcError(f"{item_id} has no claim", EXIT_REFUSED)
        if existing.agent != agent and not force:
            raise AdlcError(f"{item_id} is claimed by {existing.agent}, not {agent} (use --force)",
                            EXIT_REFUSED)
        result[:] = [existing]
        return {item_id: None}

    mutate_claims(root, cfg, decide, f"adlc: release {item_id} ({agent}{' forced' if force else ''})")
    return result[0]


def reap_claims(root: Path, cfg: Config, now: datetime) -> list[Claim]:
    removed: list[Claim] = []

    def decide(claims: dict[str, Claim]):
        gone = {i: c for i, c in claims.items() if c.expired(now)}
        removed[:] = [gone[i] for i in sorted(gone)]
        return {i: None for i in gone}

    mutate_claims(root, cfg, decide, "adlc: reap expired claims")
    return removed
