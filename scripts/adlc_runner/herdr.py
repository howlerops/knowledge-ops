"""The only module that talks to Herdr. VERIFIED against Herdr 0.9.5 (linux-x86_64 release binary,
run headless; see docs/adr/0007-herdr-adapter-findings.md for the evidence and what was NOT tested).

Real command surface used (executable from $HERDR_BIN, default `herdr`; the session comes from the
environment: `HERDR_SESSION`, `HERDR_SOCKET_PATH` or the default session, exactly as for the CLI).
Every control command prints one JSON object; an error is `{"error": {"code": ..., "message": ...}}`
(on stderr, or on stdout for `server_not_running`) with exit status 1.

  create_workspace   herdr workspace create --cwd <dir> --label <text> --no-focus
                     -> {"result": {"workspace": {"workspace_id": "w1", ...},
                                    "root_pane": {"pane_id": "w1:p1", ...}, ...}}
  start_agent        herdr pane list --workspace <ws>            -> result.panes[0].pane_id (the root shell)
                     herdr pane run <pane> <command>             (no stdout) runs the harness in that shell
                     herdr pane get <pane>, polled               until the pane reports an agent
                     then the brief is announced with the prompt call below
  status             herdr pane get <pane>
                     -> {"result": {"pane": {"agent": "claude", "agent_status": "idle", ...}}}
                     agent_status: idle | done | working | blocked | unknown.  Mapped here:
                       idle, done -> "idle"; working -> "working"; blocked -> "blocked";
                       unknown with an agent present -> "working" (detection is unsure, not finished);
                       error pane_not_found -> "gone";
                       a pane with no agent at all (harness never recognised, exited, or the server was
                       restarted) -> HerdrError, never "idle".
  prompt             herdr agent prompt <pane> <text>   for harnesses Herdr recognises (claude, codex, ...);
                     it submits text and Enter the way that agent's TUI needs. For any other program
                     (error agent_not_ready) it falls back to
                     herdr pane run <pane> <text>       which types the text and Enter.
  read               herdr pane read <pane> --source recent-unwrapped --lines <n>   (plain text on
                     stdout, trailing newline removed by Herdr)

A pane is only ever "working" or "idle" if Herdr recognises the program in it as an agent (by process
name and screen) or the program reports its own state with `herdr pane report-agent`; a plain script
shows `agent_status: unknown` with no agent for its whole life. See the ADR.

Any non-zero exit, timeout, unparsable output or unknown status raises HerdrError carrying the raw text
(and the Herdr error code when there is one). The runner treats HerdrError as "leave it for a human",
never as success.

Deviation from the scaffold: prompt text now travels in argv (Herdr has no stdin form), so it is visible
to other processes of the same user on the host. The runner only sends redacted verify output and fixed
text; the brief itself is never sent, only the path of the file that holds it.
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import time

_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.:@-]{0,127}$")
STATUSES = ("working", "blocked", "idle", "gone")
_URL_CRED = re.compile(r"(?<=://)[^/@\s]+@")
_REAL_STATUSES = ("idle", "done", "working", "blocked", "unknown")


class HerdrError(Exception):
    def __init__(self, message: str, raw: str = "", code: str = ""):
        super().__init__(message)
        self.message = message
        self.raw = _URL_CRED.sub("", raw)[:2000]
        self.code = code

    def __str__(self) -> str:
        return f"{self.message}: {self.raw!r}" if self.raw else self.message


class Herdr:
    def __init__(self, binary: str | None = None, timeout: float = 60.0, start_timeout: float = 90.0,
                 poll: float = 0.5, sleep=time.sleep, monotonic=time.monotonic):
        self.binary = binary or os.environ.get("HERDR_BIN") or "herdr"
        self.timeout = timeout
        self.start_timeout = start_timeout
        self.poll = poll
        self._sleep = sleep
        self._monotonic = monotonic

    # -- plumbing ---------------------------------------------------------
    def _run(self, args: list[str]) -> str:
        what = " ".join(args[:2])
        try:
            proc = subprocess.run([self.binary, *args], capture_output=True, text=True,
                                  encoding="utf-8", errors="replace", timeout=self.timeout)
        except FileNotFoundError as exc:
            raise HerdrError(f"herdr executable not found ({self.binary})") from exc
        except subprocess.TimeoutExpired as exc:
            raise HerdrError(f"herdr {what} timed out after {self.timeout:.0f}s") from exc
        except OSError as exc:
            raise HerdrError(f"cannot run herdr: {exc}") from exc
        if proc.returncode != 0:
            raw = (proc.stdout + proc.stderr).strip()
            raise HerdrError(f"herdr {what} exited {proc.returncode}", raw, self._error_code(raw))
        return proc.stdout

    @staticmethod
    def _error_code(raw: str) -> str:
        for line in raw.splitlines():
            try:
                data = json.loads(line)
            except ValueError:
                continue
            err = data.get("error") if isinstance(data, dict) else None
            if isinstance(err, dict) and isinstance(err.get("code"), str):
                return err["code"]
        return ""

    @staticmethod
    def _json(text: str, what: str) -> dict:
        try:
            data = json.loads(text)
        except ValueError as exc:
            raise HerdrError(f"unexpected output from herdr ({what}): not JSON", text) from exc
        if not isinstance(data, dict):
            raise HerdrError(f"unexpected output from herdr ({what}): not an object", text)
        if "error" in data:
            raise HerdrError(f"herdr {what} reported an error", text, str(data["error"].get("code", ""))
                             if isinstance(data["error"], dict) else "")
        result = data.get("result")
        if not isinstance(result, dict):
            raise HerdrError(f"unexpected output from herdr ({what}): no 'result' object", text)
        return result

    @staticmethod
    def _dict(obj, key: str, what: str, raw: str) -> dict:
        value = obj.get(key) if isinstance(obj, dict) else None
        if not isinstance(value, dict):
            raise HerdrError(f"unexpected output from herdr ({what}): missing {key!r} object", raw)
        return value

    @staticmethod
    def _ident(data: dict, key: str, what: str, raw: str) -> str:
        value = data.get(key) if isinstance(data, dict) else None
        if not isinstance(value, str) or not _ID.match(value):
            raise HerdrError(f"unexpected output from herdr ({what}): missing or invalid {key!r}", raw)
        return value

    @staticmethod
    def _check_id(value: str, what: str) -> str:
        if not isinstance(value, str) or not _ID.match(value):
            raise HerdrError(f"invalid {what} {value!r}")
        return value

    def _pane(self, pane_id: str) -> dict:
        out = self._run(["pane", "get", pane_id])
        pane = self._dict(self._json(out, "pane get"), "pane", "pane get", out)
        status = pane.get("agent_status")
        agent = pane.get("agent")
        if status not in _REAL_STATUSES or not (agent is None or isinstance(agent, str)):
            raise HerdrError(f"unexpected output from herdr (pane get): agent_status {status!r}", out)
        return pane

    # -- the five methods the runner uses ---------------------------------
    def create_workspace(self, cwd: str, label: str) -> str:
        out = self._run(["workspace", "create", "--cwd", str(cwd), "--label", label, "--no-focus"])
        ws = self._dict(self._json(out, "workspace create"), "workspace", "workspace create", out)
        return self._ident(ws, "workspace_id", "workspace create", out)

    def start_agent(self, workspace_id: str, command: str, prompt_file: str) -> str:
        self._check_id(workspace_id, "workspace id")
        out = self._run(["pane", "list", "--workspace", workspace_id])
        panes = self._json(out, "pane list").get("panes")
        if not isinstance(panes, list) or not panes or not isinstance(panes[0], dict):
            raise HerdrError("unexpected output from herdr (pane list): no panes", out)
        pane_id = self._ident(panes[0], "pane_id", "pane list", out)
        self._run(["pane", "run", pane_id, command])
        deadline = self._monotonic() + self.start_timeout
        while True:
            pane = self._pane(pane_id)
            if pane.get("agent") is not None and pane["agent_status"] != "unknown":
                break
            if self._monotonic() >= deadline:
                raise HerdrError(f"no agent was detected in pane {pane_id} within {self.start_timeout:.0f}s: "
                                 "the harness command is not a recognised agent and does not report its "
                                 "state with `herdr pane report-agent`", json.dumps(pane)[:500])
            self._sleep(self.poll)
        if pane["agent_status"] == "blocked":
            raise HerdrError(f"the agent in pane {pane_id} is blocked at startup (login or approval needed)")
        self.prompt(pane_id, f"Your task is described in the file {prompt_file}. Read it in full and carry "
                             "it out. Do not commit; the runner commits.")
        return pane_id

    def status(self, pane_id: str) -> str:
        self._check_id(pane_id, "pane id")
        try:
            pane = self._pane(pane_id)
        except HerdrError as exc:
            if exc.code == "pane_not_found":
                return "gone"
            raise
        if pane.get("agent") is None:
            raise HerdrError(f"pane {pane_id} has no agent: the harness exited, was never recognised, or the "
                             "Herdr server was restarted", json.dumps(pane)[:500])
        return {"idle": "idle", "done": "idle", "working": "working", "blocked": "blocked",
                "unknown": "working"}[pane["agent_status"]]

    def prompt(self, pane_id: str, text: str) -> None:
        self._check_id(pane_id, "pane id")
        if text.startswith("-"):
            text = " " + text  # `agent prompt` would read a leading dash as an option
        try:
            out = self._run(["agent", "prompt", pane_id, text])
        except HerdrError as exc:
            if exc.code != "agent_not_ready":
                raise
            self._run(["pane", "run", pane_id, text])  # not a recognised agent: type it
            return
        self._json(out, "agent prompt")

    def read(self, pane_id: str, lines: int) -> str:
        self._check_id(pane_id, "pane id")
        return self._run(["pane", "read", pane_id, "--source", "recent-unwrapped", "--lines", str(int(lines))])
