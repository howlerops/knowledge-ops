"""The runner loop (spec 0025). SCAFFOLD: the Herdr adapter is verified against Herdr 0.9.5 (spec 0028); the runner has never run on a real host.

Single-threaded state machine: each tick steps every active task once, so concurrency needs
no threads and tests need no real sleeping (the clock and sleep are injected via Runtime).
All durable state is derivable after a restart: claims (remote), branches (remote) and
worktrees (local, with a small `.adlc/state.json` that records the pane).
"""
from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

from adlc_lib.gitx import git, redact, repo_root
from adlc_lib.model import load_world
from adlc_lib.util import EXIT_REFUSED, AdlcError

from . import gitops
from .herdr import Herdr, HerdrError
from .hostcfg import HostConfig, load_host_config, profile_available

ADLC_SCRIPT = Path(__file__).resolve().parent.parent / "adlc"
STATE_DIR = ".adlc"


@dataclass
class Runtime:
    """Clock and timing knobs. Tests replace `now` and `sleep` so nothing really waits."""
    now: Callable[[], float] = time.time
    sleep: Callable[[float], None] = time.sleep
    tick: float = 10.0            # seconds between status polls
    ready_every: float = 60.0     # seconds between polls of `adlc ready`
    heartbeat_every: float = 600.0
    start_grace: float = 60.0     # an idle pane this soon after a prompt is not yet "done"
    blocked_limit: float = 900.0  # 15 minutes
    park_limit: float = 86400.0   # keep heartbeating a parked item for up to 24 hours
    stop_wait: float = 300.0      # SIGTERM: wait this long for running panes


@dataclass
class Options:
    repo: Path | None = None
    agent: str | None = None
    max_parallel: int | None = None
    workdir: Path | None = None
    once: bool = False
    dry_run: bool = False


@dataclass
class Task:
    item_id: str
    title: str
    branch: str
    worktree: Path
    agent: str
    command: str
    workspace_id: str | None = None
    pane_id: str | None = None
    phase: str = "starting"        # starting | running | parked | finished
    reprompted: bool = False
    saw_working: bool = False
    grace_until: float = 0.0
    blocked_since: float | None = None
    last_heartbeat: float = 0.0
    parked_at: float | None = None
    reason: str = ""

    def to_state(self) -> dict:
        return {"id": self.item_id, "title": self.title, "branch": self.branch, "agent": self.agent,
                "command": self.command, "workspace_id": self.workspace_id, "pane_id": self.pane_id,
                "phase": self.phase, "reprompted": self.reprompted, "parked_at": self.parked_at,
                "reason": self.reason}


class Runner:
    def __init__(self, opts: Options, rt: Runtime | None = None, herdr: Herdr | None = None,
                 out: Callable[[str], None] | None = None):
        self.opts = opts
        self.rt = rt or Runtime()
        self.herdr = herdr or Herdr()
        self._out = out or (lambda line: print(line, flush=True))
        self.root = repo_root(opts.repo)
        self.world = load_world(self.root, lenient=True)
        self.cfg = self.world.config
        self.host: HostConfig = load_host_config()
        self.name = gitops.safe_host(opts.agent or socket.gethostname())
        self.workdir = (opts.workdir or self.root.parent / "worktrees").resolve()
        self.max_parallel = opts.max_parallel or self.host.max_parallel or 1
        self.tasks: dict[str, Task] = {}
        self.queue: list[dict] = []
        self.stop_deadline: float | None = None
        self.stop_requested = False
        self.attention = 0
        self.default: str | None = None
        self.polled_once = False

    # ---- small helpers -----------------------------------------------------
    def log(self, msg: str) -> None:
        self._out(f"adlc-runner: {msg}")

    def claim_agent(self, item_id: str) -> str:
        return f"{self.name}/{item_id}"

    def adlc(self, args: list[str], cwd: Path | None = None) -> subprocess.CompletedProcess:
        return subprocess.run([sys.executable, str(ADLC_SCRIPT), *args], cwd=str(cwd or self.root),
                              capture_output=True, text=True, encoding="utf-8", errors="replace")

    def request_stop(self) -> None:
        if not self.stop_requested:
            self.stop_requested = True
            self.stop_deadline = self.rt.now() + self.rt.stop_wait
            self.log("stop requested: taking no new work, waiting for running panes")

    # ---- ready listing -----------------------------------------------------
    def list_ready(self) -> list[dict]:
        proc = self.adlc(["ready", "--json"])
        if proc.returncode != 0:
            self.log(f"adlc ready failed: {redact((proc.stderr or proc.stdout).strip())}")
            return []
        try:
            rows = json.loads(proc.stdout)
        except ValueError:
            self.log("adlc ready returned unreadable output")
            return []
        return rows if isinstance(rows, list) else []

    def runnable(self, row: dict) -> tuple[bool, str]:
        ok, why = profile_available(row.get("harness", ""), self.cfg.harness, self.host)
        if not ok:
            return False, why
        if row["id"] in self.tasks:
            return False, "already being worked on by this runner"
        return True, ""

    def update_checkout(self) -> None:
        """Fast-forward the runner's own checkout so newly landed items show up as ready."""
        try:
            default = gitops.default_branch(self.root, self.cfg.remote)
            gitops.fetch_default(self.root, self.cfg.remote, default)
            if gitops.current_branch(self.root) == default and not gitops.is_dirty(self.root):
                git(self.root, ["merge", "--ff-only", "--quiet", f"refs/remotes/{self.cfg.remote}/{default}"])
            else:
                self.log(f"checkout is not a clean {default}; not updated")
        except AdlcError as exc:
            self.log(f"could not update the checkout: {exc.message}")

    # ---- state files -------------------------------------------------------
    def save_state(self, task: Task) -> None:
        d = task.worktree / STATE_DIR
        d.mkdir(parents=True, exist_ok=True)
        tmp = d / "state.json.tmp"
        tmp.write_text(json.dumps(task.to_state(), indent=2), encoding="utf-8")
        os.replace(tmp, d / "state.json")

    # ---- dry run -----------------------------------------------------------
    def dry_run(self) -> int:
        rows = self.list_ready()
        self.log(f"dry run: {len(rows)} ready item(s); max parallel {self.max_parallel}; changing nothing")
        started = 0
        for row in rows:
            ok, why = self.runnable(row)
            if not ok:
                self.log(f"would skip {row['id']}: {why}")
                continue
            if started >= self.max_parallel:
                self.log(f"would leave {row['id']} for a later poll (parallel limit)")
                continue
            started += 1
            profile = self.cfg.harness[row["harness"]]
            self.log(f"would claim {row['id']} as {self.claim_agent(row['id'])!r}; worktree "
                     f"{self.workdir / row['id']} on branch {gitops.branch_name(row['id'], self.name)}; "
                     f"write .adlc/brief.md; start {profile['command']!r} in a Herdr pane; "
                     f"heartbeat while working; verify, commit and push when idle")
        return 0

    # ---- starting a task ---------------------------------------------------
    def start_task(self, row: dict) -> Task | None:
        item_id, title = row["id"], row.get("title", row["id"])
        agent = self.claim_agent(item_id)
        proc = self.adlc(["claim", item_id, "--agent", agent])
        if proc.returncode == EXIT_REFUSED:
            self.log(f"{item_id}: not claimed ({redact(proc.stderr.strip())}); moving on")
            return None
        if proc.returncode != 0:
            self.log(f"{item_id}: claim failed: {redact((proc.stderr or proc.stdout).strip())}")
            return None
        self.log(f"{item_id}: claimed as {agent!r}")
        branch = gitops.branch_name(item_id, self.name)
        task = Task(item_id, title, branch, self.workdir / item_id, agent,
                    self.cfg.harness[row["harness"]]["command"], last_heartbeat=self.rt.now())
        try:
            how = gitops.prepare_worktree(self.root, self.cfg.remote, self.get_default(), branch, task.worktree)
            gitops.add_local_exclude(task.worktree, f"{STATE_DIR}/")
            gitops.add_local_exclude(task.worktree, "work/started/")  # local start records (adlc_lib/started.py)
            self.write_brief(task)
        except AdlcError as exc:
            self.log(f"{item_id}: setup failed ({exc.message}); releasing the claim")
            self.adlc(["release", item_id, "--agent", agent])
            return None
        self.log(f"{item_id}: worktree {task.worktree} on {branch} ({how})")
        # The lane base for this worktree is its own start commit, not the claim's base.
        started = self.adlc(["start", item_id, "--agent", agent], cwd=task.worktree)
        if started.returncode != 0:
            self.log(f"{item_id}: could not record the start commit ({redact(started.stderr.strip())})")
        self.tasks[item_id] = task
        self.save_state(task)
        self.launch_agent(task)
        return task

    def write_brief(self, task: Task) -> None:
        proc = self.adlc(["brief", task.item_id], cwd=task.worktree)
        if proc.returncode != 0:
            raise AdlcError(f"adlc brief failed: {redact(proc.stderr.strip())}")
        d = task.worktree / STATE_DIR
        d.mkdir(parents=True, exist_ok=True)
        (d / "brief.md").write_text(proc.stdout, encoding="utf-8")

    def launch_agent(self, task: Task) -> None:
        try:
            task.workspace_id = self.herdr.create_workspace(str(task.worktree), f"{task.item_id} {task.title}")
            task.pane_id = self.herdr.start_agent(task.workspace_id, task.command,
                                                  str(task.worktree / STATE_DIR / "brief.md"))
        except HerdrError as exc:
            self.park(task, f"herdr: {exc}")
            return
        task.phase = "running"
        task.saw_working = False
        task.grace_until = self.rt.now() + self.rt.start_grace
        self.save_state(task)
        self.log(f"{task.item_id}: agent started in pane {task.pane_id} (workspace {task.workspace_id})")

    # ---- adoption after a restart ------------------------------------------
    def adopt(self) -> None:
        if not self.workdir.is_dir():
            return
        states = sorted(self.workdir.glob(f"*/{STATE_DIR}/state.json"))
        if not states:
            return
        proc = self.adlc(["list", "--json"])
        try:
            rows = {r["id"]: r for r in json.loads(proc.stdout)} if proc.returncode == 0 else {}
        except (ValueError, KeyError, TypeError):
            rows = {}
        for path in states:
            try:
                st = json.loads(path.read_text(encoding="utf-8"))
                item_id = st["id"]
                task = Task(item_id, st.get("title", item_id), st["branch"], path.parent.parent, st["agent"],
                            st["command"], st.get("workspace_id"), st.get("pane_id"), st.get("phase", "running"),
                            bool(st.get("reprompted")), parked_at=st.get("parked_at"), reason=st.get("reason", ""))
            except (OSError, ValueError, KeyError, TypeError):
                self.log(f"ignoring unreadable state file {path}")
                continue
            if task.phase == "finished" or item_id in self.tasks:
                continue
            claim = (rows.get(item_id) or {}).get("claim")
            if not claim or claim.get("agent") != self.claim_agent(item_id) or task.agent != claim.get("agent"):
                self.log(f"{item_id}: leaving worktree {task.worktree} alone (the claim is not ours)")
                continue
            task.last_heartbeat = self.rt.now() - self.rt.heartbeat_every  # heartbeat on the first tick
            self.tasks[item_id] = task
            self.log(f"{item_id}: adopted worktree {task.worktree} (claim held by {task.agent!r})")
            if task.phase == "parked":
                if task.parked_at is None:
                    task.parked_at = self.rt.now()
                continue
            try:
                alive = task.pane_id is not None and self.herdr.status(task.pane_id) != "gone"
            except HerdrError as exc:
                self.park(task, f"herdr: {exc}")
                continue
            if alive:
                task.phase = "running"
                task.saw_working = True
                task.grace_until = 0.0
            else:
                self.launch_agent(task)

    # ---- per-tick stepping ---------------------------------------------------
    def heartbeat(self, task: Task) -> None:
        if self.rt.now() - task.last_heartbeat < self.rt.heartbeat_every:
            return
        task.last_heartbeat = self.rt.now()
        proc = self.adlc(["heartbeat", task.item_id, "--agent", task.agent])
        if proc.returncode == 0:
            self.log(f"{task.item_id}: heartbeat")
        elif proc.returncode == EXIT_REFUSED:
            self.log(f"{task.item_id}: claim lost ({redact(proc.stderr.strip())}); no longer heartbeating")
            task.phase = "finished"
            self.save_state(task)
        else:
            self.log(f"{task.item_id}: heartbeat failed, will retry: {redact((proc.stderr or proc.stdout).strip())}")

    def park(self, task: Task, reason: str) -> None:
        task.phase = "parked"
        task.reason = reason
        task.parked_at = self.rt.now()
        self.attention += 1
        self.save_state(task)
        self.log(f"ATTENTION {task.item_id}: pane {task.pane_id or '-'} (workspace {task.workspace_id or '-'}) "
                 f"in {task.worktree} needs a human: {reason}")

    def step(self, task: Task) -> None:
        if task.phase == "finished":
            return
        self.heartbeat(task)
        if task.phase == "finished":
            return
        if task.phase == "parked":
            if self.rt.now() - (task.parked_at or 0) >= self.rt.park_limit:
                self.log(f"{task.item_id}: parked for 24 hours; the claim will now lapse")
                task.phase = "finished"
                self.save_state(task)
            return
        if task.phase != "running" or task.pane_id is None:
            return
        now = self.rt.now()
        try:
            status = self.herdr.status(task.pane_id)
        except HerdrError as exc:
            self.park(task, f"herdr: {exc}")
            return
        if status == "working":
            task.saw_working = True
            task.blocked_since = None
        elif status == "blocked":
            if task.blocked_since is None:
                task.blocked_since = now
            elif now - task.blocked_since >= self.rt.blocked_limit:
                self.park(task, "pane blocked for more than 15 minutes")
        elif status == "gone":
            self.park(task, "pane is gone")
        elif status == "idle":
            task.blocked_since = None
            if task.saw_working or now >= task.grace_until:
                self.finish(task)

    # ---- verify, commit, push ----------------------------------------------
    def get_default(self) -> str:
        if self.default is None:
            self.default = gitops.default_branch(self.root, self.cfg.remote)
        return self.default

    def verify(self, task: Task) -> tuple[bool, str]:
        proc = self.adlc(["verify", task.item_id], cwd=task.worktree)
        text = redact((proc.stdout + proc.stderr).strip())
        if proc.returncode != 0:
            return False, text
        try:
            if not gitops.is_dirty(task.worktree) and \
                    gitops.commits_ahead(task.worktree, self.cfg.remote, self.get_default()) == 0:
                return False, f"{text}\nThe branch has no changes relative to the default branch."
        except AdlcError as exc:
            return False, f"{text}\n{exc.message}"
        return True, text

    def finish(self, task: Task) -> None:
        ok, text = self.verify(task)
        if not ok:
            if task.reprompted:
                self.park(task, "verification failed twice")
                return
            task.reprompted = True
            message = ("`adlc verify` failed on your work. Fix it without weakening or deleting tests, "
                       "and do not commit; the runner commits. Output follows.\n\n" + text[-6000:] + "\n")
            try:
                self.herdr.prompt(task.pane_id, message)
            except HerdrError as exc:
                self.park(task, f"herdr: {exc}")
                return
            task.saw_working = False
            task.grace_until = self.rt.now() + self.rt.start_grace
            self.save_state(task)
            self.log(f"{task.item_id}: verification failed; pane re-prompted once")
            return
        try:
            if gitops.is_dirty(task.worktree):
                gitops.commit_all(task.worktree, f"{task.item_id}: {task.title}")
            default = self.get_default()
            gitops.push_branch(task.worktree, self.cfg.remote, task.branch, default)
            url = gitops.compare_url(git(self.root, ["remote", "get-url", self.cfg.remote]).stdout, default,
                                     task.branch)
        except AdlcError as exc:
            self.park(task, f"commit or push failed: {exc.message}")
            return
        task.phase = "finished"
        self.save_state(task)
        self.log(f"{task.item_id}: verified and pushed {task.branch}; the claim stays until `adlc land`")
        self.log(f"{task.item_id}: open a pull request: {url or 'no compare URL known for this remote; push is done'}")

    # ---- main loop -----------------------------------------------------------
    def running(self) -> list[Task]:
        return [t for t in self.tasks.values() if t.phase in ("starting", "running")]

    def fill(self) -> None:
        while self.queue and len(self.running()) < self.max_parallel and not self.stop_requested:
            row = self.queue.pop(0)
            ok, why = self.runnable(row)
            if not ok:
                self.log(f"{row['id']}: skipped: {why}")
                continue
            self.start_task(row)

    def poll_ready(self) -> None:
        self.update_checkout()
        self.queue = []
        for row in self.list_ready():
            ok, why = self.runnable(row)
            if ok:
                self.queue.append(row)
            elif "already being worked on" not in why:
                self.log(f"{row['id']}: skipped: {why}")

    def run(self) -> int:
        if self.opts.dry_run:
            return self.dry_run()
        self.log(f"agent name {self.name!r}; repository {self.root}; worktrees in {self.workdir}; "
                 f"max parallel {self.max_parallel}")
        self.adopt()
        next_poll = self.rt.now()
        while True:
            if self.stop_requested:
                self.queue = []
            elif (not self.polled_once) if self.opts.once else (self.rt.now() >= next_poll):
                self.poll_ready()
                self.polled_once = True
                next_poll = self.rt.now() + self.rt.ready_every
            self.fill()
            for task in list(self.tasks.values()):
                self.step(task)
            self.fill()
            if self.opts.once and not self.queue and not self.running():
                break
            if self.stop_requested and not self.running():
                break
            if self.stop_requested and self.rt.now() >= (self.stop_deadline or 0):
                for t in self.running():
                    self.log(f"{t.item_id}: still running in pane {t.pane_id}; leaving it (resumable)")
                break
            self.rt.sleep(self.rt.tick)
        if self.opts.once:
            for t in self.tasks.values():
                if t.phase == "parked":
                    self.log(f"{t.item_id}: exiting (--once) while parked; the claim will lapse unless a runner "
                             f"keeps heartbeating it")
        return 1 if self.attention else 0

