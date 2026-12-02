"""The only module that talks to Herdr. SCAFFOLD: UNVERIFIED against a real Herdr install.

Everything below is written from Herdr's public description (a CLI and socket API to start,
prompt, wait on and read agents; panes report working, blocked or idle), NOT from running it.
The exact subcommands, flags and output shapes are ASSUMPTIONS, tested here only against
`scripts/tests/fake_herdr`. If a real install differs, change this file and nothing else.

Assumed command surface (executable from $HERDR_BIN, default `herdr`):

  herdr workspace create --cwd <dir> --label <text> --json
      stdout: {"workspace_id": "<id>"}
  herdr agent start --workspace <workspace_id> --command <cmd> --prompt-file <file> --json
      stdout: {"pane_id": "<id>"}
  herdr agent list --json
      stdout: {"agents": [{"pane_id": "<id>", "status": "working"|"blocked"|"idle"}, ...]}
      a pane that is absent from the list is reported as "gone"
  herdr agent prompt <pane_id> --stdin
      reads the prompt text from stdin; stdout ignored
  herdr agent read <pane_id> --lines <n>
      stdout: the last n lines of the pane as plain text

Any non-zero exit, timeout, unparsable output or unknown status raises HerdrError carrying the
raw text. The runner treats HerdrError as "leave it for a human", never as success.
Prompt text goes through stdin and the brief through a file, never through argv or the log.
"""
from __future__ import annotations

import json
import os
import re
import subprocess

_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.:@-]{0,127}$")
STATUSES = ("working", "blocked", "idle", "gone")
_URL_CRED = re.compile(r"(?<=://)[^/@\s]+@")


class HerdrError(Exception):
    def __init__(self, message: str, raw: str = ""):
        super().__init__(message)
        self.message = message
        self.raw = _URL_CRED.sub("", raw)[:2000]

    def __str__(self) -> str:
        return f"{self.message}: {self.raw!r}" if self.raw else self.message


class Herdr:
    def __init__(self, binary: str | None = None, timeout: float = 60.0):
        self.binary = binary or os.environ.get("HERDR_BIN") or "herdr"
        self.timeout = timeout

    # -- plumbing ---------------------------------------------------------
    def _run(self, args: list[str], stdin: str | None = None) -> str:
        try:
            proc = subprocess.run([self.binary, *args], input=stdin, capture_output=True, text=True,
                                  encoding="utf-8", errors="replace", timeout=self.timeout)
        except FileNotFoundError as exc:
            raise HerdrError(f"herdr executable not found ({self.binary})") from exc
        except subprocess.TimeoutExpired as exc:
            raise HerdrError(f"herdr {' '.join(args[:2])} timed out after {self.timeout:.0f}s") from exc
        except OSError as exc:
            raise HerdrError(f"cannot run herdr: {exc}") from exc
        if proc.returncode != 0:
            raise HerdrError(f"herdr {' '.join(args[:2])} exited {proc.returncode}",
                             (proc.stdout + proc.stderr).strip())
        return proc.stdout

    @staticmethod
    def _json(text: str, what: str) -> dict:
        try:
            data = json.loads(text)
        except ValueError as exc:
            raise HerdrError(f"unexpected output from herdr ({what}): not JSON", text) from exc
        if not isinstance(data, dict):
            raise HerdrError(f"unexpected output from herdr ({what}): not an object", text)
        return data

    @staticmethod
    def _ident(data: dict, key: str, what: str, raw: str) -> str:
        value = data.get(key)
        if not isinstance(value, str) or not _ID.match(value):
            raise HerdrError(f"unexpected output from herdr ({what}): missing or invalid {key!r}", raw)
        return value

    @staticmethod
    def _check_id(value: str, what: str) -> str:
        if not isinstance(value, str) or not _ID.match(value):
            raise HerdrError(f"invalid {what} {value!r}")
        return value

    # -- the five methods the runner uses ---------------------------------
    def create_workspace(self, cwd: str, label: str) -> str:
        out = self._run(["workspace", "create", "--cwd", str(cwd), "--label", label, "--json"])
        return self._ident(self._json(out, "workspace create"), "workspace_id", "workspace create", out)

    def start_agent(self, workspace_id: str, command: str, prompt_file: str) -> str:
        self._check_id(workspace_id, "workspace id")
        out = self._run(["agent", "start", "--workspace", workspace_id, "--command", command,
                         "--prompt-file", str(prompt_file), "--json"])
        return self._ident(self._json(out, "agent start"), "pane_id", "agent start", out)

    def status(self, pane_id: str) -> str:
        self._check_id(pane_id, "pane id")
        out = self._run(["agent", "list", "--json"])
        agents = self._json(out, "agent list").get("agents")
        if not isinstance(agents, list):
            raise HerdrError("unexpected output from herdr (agent list): 'agents' is not a list", out)
        found = None
        for entry in agents:
            if not isinstance(entry, dict) or not isinstance(entry.get("pane_id"), str) \
                    or not isinstance(entry.get("status"), str):
                raise HerdrError("unexpected output from herdr (agent list): malformed entry", out)
            if entry["pane_id"] == pane_id:
                found = entry["status"]
        if found is None:
            return "gone"
        if found not in ("working", "blocked", "idle"):
            raise HerdrError(f"unexpected output from herdr (agent list): unknown status {found!r}", out)
        return found

    def prompt(self, pane_id: str, text: str) -> None:
        self._check_id(pane_id, "pane id")
        self._run(["agent", "prompt", pane_id, "--stdin"], stdin=text)

    def read(self, pane_id: str, lines: int) -> str:
        self._check_id(pane_id, "pane id")
        return self._run(["agent", "read", pane_id, "--lines", str(int(lines))])
