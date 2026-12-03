"""Lane check: which changed files fall outside an item's owned paths."""
from __future__ import annotations

from pathlib import Path

from .claims import cached_commit, fetch_claims, read_claims
from .gitx import git, rev_exists
from .model import Config, Item
from .started import is_started_record
from .util import EXIT_USAGE, AdlcError, glob_match


def allowed_globs(item: Item, cfg: Config) -> list[str]:
    return [*item.owns, *cfg.shared_paths, f"work/done/{item.id}.toml"]


def default_base(root: Path, cfg: Config, item_id: str, *, offline: bool = True) -> str:
    """The claim's base when known locally, else the merge-base with the default branch."""
    commit = cached_commit(root)
    if commit is None and not offline:
        try:
            commit = fetch_claims(root, cfg)
        except AdlcError:
            commit = None
    claim = read_claims(root, commit).get(item_id) if commit else None
    if claim is not None and not claim.broken and rev_exists(root, claim.base):
        return claim.base
    candidates = []
    sym = git(root, ["symbolic-ref", "-q", f"refs/remotes/{cfg.remote}/HEAD"], check=False)
    if sym.returncode == 0:
        candidates.append(sym.stdout.strip())
    candidates += [f"refs/remotes/{cfg.remote}/main", f"refs/remotes/{cfg.remote}/master"]
    for ref in candidates:
        if rev_exists(root, ref):
            mb = git(root, ["merge-base", "HEAD", ref], check=False)
            if mb.returncode == 0 and mb.stdout.strip():
                return mb.stdout.strip()
    raise AdlcError(f"no claim base and no default branch found for {item_id}; pass --base REF", EXIT_USAGE)


def resolve_base_ref(root: Path, ref: str) -> str:
    """Use the merge-base of REF and HEAD, so a branch tip that moved on adds no noise."""
    if not rev_exists(root, ref):
        raise AdlcError(f"unknown base {ref!r}", EXIT_USAGE)
    mb = git(root, ["merge-base", ref, "HEAD"], check=False)
    return mb.stdout.strip() if mb.returncode == 0 and mb.stdout.strip() else ref


def changed_files(root: Path, base: str) -> list[str]:
    """Paths changed between `base` and the working tree, untracked files included.

    Renames are reported as a deletion at the old path plus an addition at the new path.
    """
    paths: set[str] = set()
    out = git(root, ["diff", "--name-status", "--no-renames", "--no-ext-diff", "-z", base, "--"]).stdout
    parts = out.split("\0")
    for i in range(0, len(parts) - 1, 2):
        if parts[i + 1]:
            paths.add(parts[i + 1])
    untracked = git(root, ["ls-files", "--others", "--exclude-standard", "-z"]).stdout
    paths.update(p for p in untracked.split("\0") if p)
    return sorted(paths)


def violations(files: list[str], globs: list[str]) -> list[str]:
    return [f for f in files if not any(glob_match(g, f) for g in globs)]


def classify_shared(files: list[str], own: list[str], others: dict[str, tuple[str, ...]],
                    active: set[str], mine: list[str]) -> list[tuple[str, str, str]]:
    """Shared-tree classification for `--owned-only`: (file, label, detail) per changed file.

    label is "ok" (in your lane, or an adlc started record), "other" (inside the lane of another
    item that is started or claimed: a note, not a failure) or "outside" (a failure: in your lane
    nowhere, or listed with --mine but outside your lane).
    """
    rows: list[tuple[str, str, str]] = []
    for f in files:
        if is_started_record(f):
            rows.append((f, "ok", "adlc state"))
        elif any(glob_match(g, f) for g in own):
            rows.append((f, "ok", ""))
        elif any(f == m or f.startswith(m + "/") for m in mine):
            rows.append((f, "outside", "given with --mine but outside your lane"))
        else:
            owners = sorted(i for i, globs in others.items()
                            if i in active and any(glob_match(g, f) for g in globs))
            if owners:
                rows.append((f, "other", "lane of " + ", ".join(owners)))
            else:
                rows.append((f, "outside", "in no active item's lane"))
    return rows
