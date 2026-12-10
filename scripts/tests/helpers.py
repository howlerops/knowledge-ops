"""Fixtures: throwaway git repositories (a bare "remote" plus clones) under a temp directory."""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
SCRIPTS = Path(__file__).resolve().parent.parent
REAL_ROOT = SCRIPTS.parent
ADLC = SCRIPTS / "adlc"
sys.path.insert(0, str(SCRIPTS))

from adlc_lib import tomlw  # noqa: E402

CONFIG = {
    "claims_ref": "refs/heads/adlc/claims",
    "remote": "origin",
    "lease_minutes": 240,
    "shared_paths": ["Cargo.lock"],
    "harness": {"h": {"command": "agent", "model_tier": "standard"}},
}

DEFAULT_ITEMS = [
    {"id": "0001", "deps": [], "owns": ["src/a/**", "docs/x.md"]},
    {"id": "0002", "deps": ["0001"], "owns": ["src/b/**"]},
    {"id": "0003", "deps": [], "owns": ["src/c/**"]},
    {"id": "0004", "deps": [], "owns": ["src/d/**"]},
    {"id": "0005", "deps": [], "owns": ["src/e/**"]},
]


def git(cwd, *args, check=True, input=None):
    return subprocess.run(["git", *args], cwd=str(cwd), check=check, capture_output=True, text=True, input=input)


def item_dict(i: dict) -> dict:
    return {"id": i["id"], "title": i.get("title", f"Item {i['id']}"), "spec": f"docs/specs/{i['id']}-x.md",
            "wave": i.get("wave", "1"), "kind": i.get("kind", "code"), "depends_on": i.get("deps", []),
            "owns": i["owns"], "crates": i.get("crates", []), "harness": i.get("harness", "h")}


def write_item(root: Path, i: dict) -> None:
    (root / "work/items").mkdir(parents=True, exist_ok=True)
    (root / "docs/specs").mkdir(parents=True, exist_ok=True)
    (root / f"docs/specs/{i['id']}-x.md").write_text(f"# {i['id']}\n")
    (root / f"work/items/{i['id']}.toml").write_text(tomlw.dumps(item_dict(i)))


def write_file(root: Path, rel: str, text: str = "x\n") -> None:
    p = root / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(text)


class RepoEnv:
    def __init__(self, tmp: Path, fmt: str | None):
        self.tmp = tmp
        self.fmt = fmt
        self.remote = tmp / "remote.git"
        self.seed = tmp / "seed"

    def clone(self, name: str) -> Path:
        dest = self.tmp / name
        git(self.tmp, "clone", "-q", str(self.remote), str(dest))
        configure(dest)
        return dest


def configure(repo: Path) -> None:
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "user.email", "test@example.invalid")
    git(repo, "config", "commit.gpgsign", "false")


class GitTestCase(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="adlc-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        patcher = mock.patch.dict(os.environ, {"GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull,
                                               "GIT_TERMINAL_PROMPT": "0"})
        patcher.start()
        self.addCleanup(patcher.stop)
        for var in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
            os.environ.pop(var, None)

    def make_env(self, fmt: str | None = None, items=None, ledger: str | None = None) -> RepoEnv:
        env = RepoEnv(self.tmp, fmt)
        fmt_args = [f"--object-format={fmt}"] if fmt else []
        git(self.tmp, "init", "-q", "--bare", "-b", "main", *fmt_args, str(env.remote))
        git(self.tmp, "init", "-q", "-b", "main", *fmt_args, str(env.seed))
        configure(env.seed)
        write_file(env.seed, "work/config.toml", tomlw.dumps(CONFIG))
        for i in (DEFAULT_ITEMS if items is None else items):
            write_item(env.seed, i)
        write_file(env.seed, "README.md", "readme\n")
        write_file(env.seed, "Cargo.lock", "lock\n")
        if ledger is not None:
            write_file(env.seed, "docs/LEDGER.md", ledger)
        git(env.seed, "add", "-A")
        git(env.seed, "commit", "-q", "-m", "seed")
        git(env.seed, "remote", "add", "origin", str(env.remote))
        git(env.seed, "push", "-q", "origin", "main")
        return env

    def adlc(self, cwd, *args, extra_env=None):
        env = dict(os.environ)
        if extra_env:
            env.update(extra_env)
        return subprocess.run([sys.executable, str(ADLC), *args], cwd=str(cwd), env=env,
                              capture_output=True, text=True)

    def ok(self, cwd, *args, **kw):
        p = self.adlc(cwd, *args, **kw)
        self.assertEqual(p.returncode, 0, f"adlc {args} failed:\n{p.stdout}\n{p.stderr}")
        return p

    def claims_on_remote(self, env: RepoEnv) -> list[str]:
        p = git(env.remote, "ls-tree", "-r", "--name-only", "refs/heads/adlc/claims", check=False)
        return sorted(p.stdout.split()) if p.returncode == 0 else []
