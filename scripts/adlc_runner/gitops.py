"""Git operations for the runner: default branch, worktrees, commit, push, compare URL.

SCAFFOLD: exercised only against throwaway local repositories. Uses `adlc_lib.gitx.git`, so
credentials in URLs are redacted from error messages. Never forces, never deletes, and only
ever pushes `work/<id>-<host>` branches (see `assert_pushable`).
"""
from __future__ import annotations

import re
from pathlib import Path

from adlc_lib.gitx import git, redact
from adlc_lib.util import EXIT_GIT, AdlcError

BRANCH_RE = re.compile(r"^work/[0-9A-Za-z_]+-[0-9A-Za-z._-]+$")


def safe_host(name: str) -> str:
    """A hostname reduced to what is safe in a branch name."""
    cleaned = re.sub(r"[^0-9A-Za-z._-]+", "-", name).strip("-.") or "host"
    return cleaned[:60]


def branch_name(item_id: str, host: str) -> str:
    return f"work/{item_id}-{safe_host(host)}"


def default_branch(root: Path, remote: str) -> str:
    proc = git(root, ["ls-remote", "--symref", remote, "HEAD"], check=False)
    for line in proc.stdout.splitlines():
        m = re.match(r"^ref: refs/heads/(\S+)\tHEAD$", line)
        if m:
            return m.group(1)
    sym = git(root, ["symbolic-ref", "-q", f"refs/remotes/{remote}/HEAD"], check=False)
    if sym.returncode == 0 and sym.stdout.strip().startswith(f"refs/remotes/{remote}/"):
        return sym.stdout.strip()[len(f"refs/remotes/{remote}/"):]
    for cand in ("main", "master"):
        if git(root, ["rev-parse", "--verify", "-q", f"refs/remotes/{remote}/{cand}"], check=False).returncode == 0:
            return cand
    raise AdlcError("cannot determine the default branch of the remote", EXIT_GIT)


def assert_pushable(branch: str, default: str) -> None:
    if branch == default or not BRANCH_RE.match(branch):
        raise AdlcError(f"refusing to push {branch!r}: only work/<id>-<host> branches may be pushed", EXIT_GIT)


def fetch_default(root: Path, remote: str, default: str) -> None:
    git(root, ["fetch", "--quiet", "--no-tags", remote,
               f"+refs/heads/{default}:refs/remotes/{remote}/{default}"])


def remote_branch_exists(root: Path, remote: str, branch: str) -> bool:
    return git(root, ["ls-remote", "--exit-code", "--heads", remote, f"refs/heads/{branch}"],
               check=False).returncode == 0


def local_branch_exists(root: Path, branch: str) -> bool:
    return git(root, ["rev-parse", "--verify", "-q", f"refs/heads/{branch}"], check=False).returncode == 0


def current_branch(path: Path) -> str | None:
    proc = git(path, ["symbolic-ref", "-q", "--short", "HEAD"], check=False)
    return proc.stdout.strip() if proc.returncode == 0 else None


def add_local_exclude(worktree: Path, pattern: str) -> None:
    """Add `pattern` to the repository's local exclude file (never committed)."""
    common = git(worktree, ["rev-parse", "--path-format=absolute", "--git-common-dir"]).stdout.strip()
    exclude = Path(common) / "info" / "exclude"
    exclude.parent.mkdir(parents=True, exist_ok=True)
    existing = exclude.read_text(encoding="utf-8") if exclude.exists() else ""
    if pattern not in existing.splitlines():
        with exclude.open("a", encoding="utf-8") as fh:
            if existing and not existing.endswith("\n"):
                fh.write("\n")
            fh.write(pattern + "\n")


def prepare_worktree(root: Path, remote: str, default: str, branch: str, path: Path) -> str:
    """Create (or reuse) the worktree for `branch`. Returns 'new', 'resumed-remote' or 'reused'."""
    fetch_default(root, remote, default)
    on_remote = remote_branch_exists(root, remote, branch)
    if on_remote:
        git(root, ["fetch", "--quiet", "--no-tags", remote, f"+refs/heads/{branch}:refs/remotes/{remote}/{branch}"])
    if path.exists():
        if current_branch(path) == branch:
            return "reused"
        raise AdlcError(f"worktree path {path} exists and is not on {branch}", EXIT_GIT)
    path.parent.mkdir(parents=True, exist_ok=True)
    if local_branch_exists(root, branch):
        git(root, ["worktree", "add", "--quiet", str(path), branch])
        return "reused" if not on_remote else "resumed-remote"
    start = f"refs/remotes/{remote}/{branch if on_remote else default}"
    git(root, ["worktree", "add", "--quiet", "--no-track", "-b", branch, str(path), start])
    return "resumed-remote" if on_remote else "new"


# Start records (work/started, see adlc_lib/started.py) are local state: never work, never committed.
_START_DIR = "work/started"


def is_dirty(path: Path) -> bool:
    return bool(git(path, ["status", "--porcelain", "--", ".", f":(exclude){_START_DIR}"]).stdout.strip())


def commits_ahead(path: Path, remote: str, default: str) -> int:
    out = git(path, ["rev-list", "--count", f"refs/remotes/{remote}/{default}..HEAD"]).stdout.strip()
    return int(out or 0)


def commit_all(path: Path, message: str) -> None:
    ident_ok = git(path, ["var", "GIT_COMMITTER_IDENT"], check=False).returncode == 0 and \
        git(path, ["var", "GIT_AUTHOR_IDENT"], check=False).returncode == 0
    env = {} if ident_ok else {"GIT_AUTHOR_NAME": "adlc-runner", "GIT_AUTHOR_EMAIL": "adlc-runner@localhost",
                               "GIT_COMMITTER_NAME": "adlc-runner", "GIT_COMMITTER_EMAIL": "adlc-runner@localhost"}
    git(path, ["add", "-A"])
    git(path, ["rm", "-r", "-q", "--cached", "--ignore-unmatch", "--", _START_DIR])  # unstage, keep the file
    git(path, ["commit", "--quiet", "-m", message], env=env)


def push_branch(path: Path, remote: str, branch: str, default: str) -> str:
    """Push exactly refs/heads/<branch> to the same name. No force, ever."""
    assert_pushable(branch, default)
    proc = git(path, ["push", "--porcelain", remote, f"refs/heads/{branch}:refs/heads/{branch}"], check=False)
    if proc.returncode != 0:
        raise AdlcError("git push failed: " + redact((proc.stdout + proc.stderr).strip()), EXIT_GIT)
    return proc.stdout


def compare_url(remote_url: str, default: str, branch: str) -> str | None:
    """A GitHub compare URL for the branch, or None when the remote is not recognisably GitHub."""
    url = remote_url.strip()
    m = re.match(r"^(?:https?|ssh|git)://(?:[^/@]*@)?github\.com(?::\d+)?/([^/]+)/([^/]+?)(?:\.git)?/?$", url) \
        or re.match(r"^[^@/\s]+@github\.com:([^/]+)/([^/]+?)(?:\.git)?$", url)
    if not m:
        return None
    return f"https://github.com/{m.group(1)}/{m.group(2)}/compare/{default}...{branch}?expand=1"
