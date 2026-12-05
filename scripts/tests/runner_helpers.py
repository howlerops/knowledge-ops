"""Fixtures for the runner tests (specs 0025 and 0028): fake clock, fake herdr, fake harness, runner driver.

The harness is a stub executable named `agent` (the profile command in the shared test config)
that edits files in its working directory according to $FAKE_HERDR_DIR/harness.json:
  {"start": "ok"|"bad"|"none", "prompt": "fix"|"none"}
ok = write src/a/impl.txt (inside item 0001's lane); bad = write outside/x.txt (outside every lane);
fix = delete outside/x.txt and write src/a/impl.txt.
"""
from __future__ import annotations

import sys as _sys
from pathlib import Path as _P
_sys.path.insert(0, str(_P(__file__).resolve().parent))
import contextlib
import io
import json
import os
import stat
import sys
from pathlib import Path
from unittest import mock

from helpers import GitTestCase  # noqa: F401  (re-exported)
from helpers import SCRIPTS

from adlc_runner import runner as runner_mod  # noqa: E402
from adlc_runner.cli import main as runner_main  # noqa: E402
from adlc_runner.runner import Runtime  # noqa: E402

FAKE_HERDR = Path(__file__).resolve().parent / "fake_herdr"
RUNNER = SCRIPTS / "adlc-runner"
HOST = "testhost"

HARNESS = """#!/bin/sh
cfg="$FAKE_HERDR_DIR/harness.json"
phase="${FAKE_HARNESS_PHASE:-start}"
mode=$(python3 -c "import json,sys; print(json.load(open('$cfg')).get('$phase','none'))" 2>/dev/null || echo none)
case "$mode" in
  ok) mkdir -p src/a && echo "implemented" > src/a/impl.txt ;;
  bad) mkdir -p outside && echo "oops" > outside/x.txt ;;
  fix) rm -rf outside && mkdir -p src/a && echo "implemented" > src/a/impl.txt ;;
  *) ;;
esac
exit 0
"""


class FakeClock:
    def __init__(self, start: float = 1_000_000.0):
        self.t = start
        self.on_sleep = None

    def now(self) -> float:
        return self.t

    def sleep(self, seconds: float) -> None:
        self.t += seconds
        if self.on_sleep:
            self.on_sleep(self)


class RunnerCase(GitTestCase):
    def setUp(self):
        super().setUp()
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        harness = self.bin / "agent"
        harness.write_text(HARNESS)
        harness.chmod(harness.stat().st_mode | stat.S_IXUSR)
        self.hd = self.tmp / "herdr-state"
        self.hd.mkdir()
        self.home = self.tmp / "home"
        self.home.mkdir()
        patcher = mock.patch.dict(os.environ, {
            "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}", "FAKE_HERDR_DIR": str(self.hd),
            "HERDR_BIN": str(FAKE_HERDR), "HOME": str(self.home),
            "ADLC_HOST_CONFIG": str(self.home / "host.toml")})
        patcher.start()
        self.addCleanup(patcher.stop)
        self.set_scenario(statuses=["working", "idle"])
        self.set_harness(start="ok")
        self.clock = FakeClock()

    # -- scripting ---------------------------------------------------------
    def set_scenario(self, **kw):
        (self.hd / "scenario.json").write_text(json.dumps(kw))

    def set_harness(self, **kw):
        (self.hd / "harness.json").write_text(json.dumps(kw))

    def herdr_calls(self) -> list[list[str]]:
        path = self.hd / "calls.jsonl"
        if not path.exists():
            return []
        return [json.loads(line)["argv"] for line in path.read_text().splitlines()]

    def harness_starts(self) -> list[list[str]]:
        """`pane run` calls that started the harness (the profile command is `agent` in the test config)."""
        return [c for c in self.herdr_calls() if c[:2] == ["pane", "run"] and c[3:] == ["agent"]]

    def agent_prompt_calls(self) -> list[list[str]]:
        return [c for c in self.herdr_calls() if c[:2] == ["agent", "prompt"]]

    def prompts(self) -> list[str]:
        d = self.hd / "prompts"
        return [p.read_text() for p in sorted(d.iterdir())] if d.exists() else []

    # -- driving the runner ---------------------------------------------------
    def runtime(self, **kw) -> Runtime:
        return Runtime(now=self.clock.now, sleep=self.clock.sleep, **kw)

    def run_runner(self, repo: Path, *args: str, rt: Runtime | None = None, workdir: Path | None = None):
        """Run the runner in-process. Returns (exit code, captured output lines)."""
        buf = io.StringIO()
        argv = ["--repo", str(repo), "--agent", HOST, "--workdir", str(workdir or self.tmp / "trees"), *args]
        with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(buf):
            code = runner_main(argv, runtime=rt or self.runtime(), out=lambda line: buf.write(line + "\n"),
                               install_signals=False)
        return code, buf.getvalue()

    def remote_heads(self, env) -> dict[str, str]:
        out = self.git_out(env.remote, "for-each-ref", "--format=%(refname) %(objectname)", "refs/heads")
        return dict(line.split(" ", 1) for line in out.splitlines())

    def git_out(self, cwd, *args) -> str:
        from helpers import git
        return git(cwd, *args).stdout


def real_subprocess_env() -> dict:
    return dict(os.environ)
