"""Integration tests for the Herdr adapter against a REAL `herdr` binary (spec 0028).

Skipped unless HERDR_REAL_BIN names the binary, so `scripts/check.sh` stays offline and fast. Each test
starts its own headless Herdr server in an isolated HOME, config directory and session under a temporary
directory (nothing in the invoking user's ~/.config/herdr is read or written, and any HERDR_* variables
that would point at an outer Herdr session are removed), and stops it afterwards. Written against
Herdr 0.9.5; the "agent" in each pane is a small local script, no agent CLI is run.

    HERDR_REAL_BIN=/path/to/herdr python3 -m unittest scripts.tests.test_herdr_real -v

These tests poll the real server with bounded waits; they are not part of the deterministic suite.
"""
from __future__ import annotations

import sys as _sys
from pathlib import Path as _P
_sys.path.insert(0, str(_P(__file__).resolve().parent))
import json
import os
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

from helpers import SCRIPTS  # noqa: F401  (puts scripts/ on sys.path)
from adlc_runner.herdr import Herdr, HerdrError  # noqa: E402

REAL = os.environ.get("HERDR_REAL_BIN", "")
OUTER_VARS = ("HERDR_ENV", "HERDR_PANE_ID", "HERDR_TAB_ID", "HERDR_WORKSPACE_ID", "HERDR_SOCKET_PATH",
              "HERDR_BIN_PATH", "HERDR_SESSION", "HERDR_BIN")

# A stand-in for an agent that reports its own state, the way an integration does: working while it
# handles a line, blocked when the line contains BLOCK (until a line is typed back), idle when waiting.
REPORTER = """#!/bin/sh
seq=$(date +%s)000
rep() { seq=$((seq+1)); "$HERDR_BIN_PATH" pane report-agent "$HERDR_PANE_ID" --source adlc-test --agent demo --state "$1" --seq $seq >/dev/null 2>&1; }
rep working
echo "start: $1"
sleep 1
rep idle
echo ready
while IFS= read -r line; do
  rep working; echo "got: $line"; sleep 1
  case "$line" in *BLOCK*) rep blocked; echo "need approval"; read -r ans; echo "approved: $ans";; esac
  rep idle; echo "done: $line"
done
"""

PLAIN = """#!/bin/sh
echo plain-start
sleep 30
"""

# A program Herdr recognises by its process name (`claude`); it does not need to behave like one.
FAKE_CLAUDE = """#!/bin/sh
echo "? for shortcuts"
while IFS= read -r line; do echo "got: $line"; done
"""


def wait_for(predicate, what: str, timeout: float = 30.0, step: float = 0.2):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        try:
            last = predicate()
            if last:
                return last
        except HerdrError as exc:
            last = exc
        time.sleep(step)
    raise AssertionError(f"timed out waiting for {what} (last: {last!r})")


@unittest.skipUnless(REAL and os.access(REAL, os.X_OK), "set HERDR_REAL_BIN to a herdr binary to run these")
class RealHerdrTests(unittest.TestCase):
    def setUp(self):
        # Unix socket paths are limited to about 100 bytes, so keep the root short.
        self.tmp = Path(tempfile.mkdtemp(prefix="hd", dir="/tmp"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        env = {k: v for k, v in os.environ.items() if k not in OUTER_VARS}
        env.update({"HOME": str(self.tmp / "home"), "XDG_CONFIG_HOME": str(self.tmp / "cfg"),
                    "XDG_RUNTIME_DIR": str(self.tmp / "rt"), "HERDR_CONFIG_PATH": str(self.tmp / "cfg" / "config.toml"),
                    "HERDR_SESSION": "t28"})
        for d in ("home", "cfg", "rt"):
            (self.tmp / d).mkdir()
        self.env = env
        patcher = mock.patch.dict(os.environ, env, clear=True)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.work = self.tmp / "work"
        self.work.mkdir()
        self.scripts = self.tmp / "bin"
        self.scripts.mkdir()
        self.server = subprocess.Popen([REAL, "server"], env=env, stdout=subprocess.DEVNULL,
                                       stderr=subprocess.DEVNULL, start_new_session=True)
        self.addCleanup(self.stop_server)
        self.herdr = Herdr(REAL, start_timeout=20, poll=0.3)
        wait_for(lambda: self.cli("status", "server").returncode == 0 and "running" in self.cli("status", "server").stdout
                 and "not running" not in self.cli("status", "server").stdout, "the server to start")

    def stop_server(self):
        subprocess.run([REAL, "server", "stop"], env=self.env, capture_output=True, timeout=30)
        try:
            self.server.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.server.kill()
            self.server.wait()

    def cli(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run([REAL, *args], env=self.env, capture_output=True, text=True, timeout=30)

    def script(self, name: str, body: str) -> str:
        path = self.scripts / name
        path.write_text(body)
        path.chmod(0o755)
        return str(path)

    def workspace(self) -> str:
        return self.herdr.create_workspace(str(self.work), "0028 test")

    def pane_json(self, pane: str) -> dict:
        return json.loads(self.cli("pane", "get", pane).stdout)["result"]["pane"]

    # ---- create_workspace ----------------------------------------------------------------------
    def test_create_workspace_uses_the_directory_and_label(self):
        ws = self.workspace()
        self.assertRegex(ws, r"^w\d+$")
        listing = json.loads(self.cli("workspace", "list").stdout)["result"]["workspaces"]
        self.assertEqual([(w["workspace_id"], w["label"]) for w in listing], [(ws, "0028 test")])
        pane = json.loads(self.cli("pane", "list", "--workspace", ws).stdout)["result"]["panes"][0]
        self.assertEqual(pane["cwd"], str(self.work))
        self.assertEqual(pane["agent_status"], "unknown")  # a bare shell is not an agent

    # ---- a harness that reports its own state ---------------------------------------------------
    def test_reporting_harness_start_status_prompt_read_gone(self):
        brief = self.work / "brief.md"
        brief.write_text("do the thing\n")
        reporter = self.script("reporter.sh", REPORTER)
        ws = self.workspace()
        pane = self.herdr.start_agent(ws, f"{reporter} {brief}", str(brief))
        self.assertEqual(pane, f"{ws}:p1")
        # start_agent returned after the agent was seen, and has announced the brief to it
        wait_for(lambda: self.herdr.status(pane) == "idle", "the harness to be idle")
        wait_for(lambda: f"got: Your task is described in the file {brief}" in self.herdr.read(pane, 40),
                 "the brief announcement to reach the harness")
        # a follow-up prompt: working, then idle again
        self.herdr.prompt(pane, "second task")
        wait_for(lambda: self.herdr.status(pane) == "working", "working after a prompt")
        wait_for(lambda: self.herdr.status(pane) == "idle", "idle after the prompt")
        text = self.herdr.read(pane, 40)
        self.assertIn("got: second task", text)
        self.assertIn("done: second task", text)
        self.assertFalse(text.endswith("\n"))  # Herdr drops the final newline
        # blocked while it waits for approval, working again once answered
        self.herdr.prompt(pane, "please BLOCK")
        wait_for(lambda: self.herdr.status(pane) == "blocked", "blocked")
        with self.assertRaises(HerdrError) as cm:  # Herdr refuses to prompt a blocked agent: a human answers
            self.herdr.prompt(pane, "yes")
        self.assertEqual(cm.exception.code, "agent_blocked")
        self.assertEqual(self.cli("pane", "run", pane, "yes").returncode, 0)  # what a human does in the pane
        wait_for(lambda: self.herdr.status(pane) == "idle", "idle after approval")
        self.assertIn("approved: yes", self.herdr.read(pane, 40))
        # closing the workspace removes the pane
        self.assertEqual(self.cli("workspace", "close", ws).returncode, 0)
        self.assertEqual(self.herdr.status(pane), "gone")

    # ---- a harness that never reports and is not recognised --------------------------------------
    def test_plain_script_is_never_working_or_idle(self):
        plain = self.script("plain.sh", PLAIN)
        ws = self.workspace()
        quick = Herdr(REAL, start_timeout=3, poll=0.3)
        with self.assertRaises(HerdrError) as cm:
            quick.start_agent(ws, plain, str(self.work / "brief.md"))
        self.assertIn("not a recognised agent", str(cm.exception))
        pane = f"{ws}:p1"
        self.assertEqual(self.pane_json(pane)["agent_status"], "unknown")
        self.assertNotIn("agent", self.pane_json(pane))
        with self.assertRaises(HerdrError) as cm:
            self.herdr.status(pane)
        self.assertIn("no agent", str(cm.exception))

    # ---- a program Herdr recognises by name -------------------------------------------------------
    def test_recognised_agent_is_prompted_with_agent_prompt(self):
        claude = self.script("claude", FAKE_CLAUDE)
        brief = self.work / "brief.md"
        brief.write_text("x\n")
        ws = self.workspace()
        pane = self.herdr.start_agent(ws, claude, str(brief))
        self.assertEqual(self.pane_json(pane)["agent"], "claude")
        wait_for(lambda: self.herdr.status(pane) == "idle", "idle")
        self.herdr.prompt(pane, "-leading dash is fine")
        wait_for(lambda: "got:  -leading dash is fine" in self.herdr.read(pane, 40), "the prompt to arrive")

    # ---- the server --------------------------------------------------------------------------------
    def test_server_restart_loses_the_harness_and_a_stopped_server_is_an_error(self):
        reporter = self.script("reporter.sh", REPORTER)
        ws = self.workspace()
        pane = self.herdr.start_agent(ws, f"{reporter} x", str(self.work / "brief.md"))
        wait_for(lambda: self.herdr.status(pane) == "idle", "idle")
        self.stop_server()
        with self.assertRaises(HerdrError) as cm:
            self.herdr.status(pane)
        self.assertEqual(cm.exception.code, "server_not_running")
        self.server = subprocess.Popen([REAL, "server"], env=self.env, stdout=subprocess.DEVNULL,
                                       stderr=subprocess.DEVNULL, start_new_session=True)
        wait_for(lambda: "not running" not in self.cli("status", "server").stdout, "the server to restart")
        # the layout comes back as a new shell; the harness process and its agent identity are gone
        wait_for(lambda: self.cli("pane", "get", pane).returncode == 0, "the restored pane")
        with self.assertRaises(HerdrError) as cm:
            self.herdr.status(pane)
        self.assertIn("no agent", str(cm.exception))


if __name__ == "__main__":
    unittest.main()
