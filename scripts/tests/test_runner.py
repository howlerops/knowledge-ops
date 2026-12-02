"""Acceptance tests for the ADLC host runner (spec 0025).

Everything runs against throwaway git repositories (a bare "remote" plus clones), a fake
`herdr` executable (mimicking real Herdr 0.9.5 output) and a fake harness. Never run on a real host;
the real binary is covered by test_herdr_real.py.
"""
from __future__ import annotations

import json
import sys as _sys
from pathlib import Path as _P
_sys.path.insert(0, str(_P(__file__).resolve().parent))
import os
import subprocess
import sys
import unittest
from pathlib import Path
from unittest import mock

import helpers
from helpers import git, write_file
from runner_helpers import HOST, RUNNER, RunnerCase

from adlc_runner import gitops, runner as runner_mod
from adlc_runner.herdr import Herdr, HerdrError

SCRIPTS = Path(__file__).resolve().parent.parent
BRANCH = f"work/0001-{HOST}"


class RunnerTests(RunnerCase):
    def setup_repo(self, fmt=None, **kw):
        env = self.make_env(fmt, **kw)
        return env, env.clone("runner")

    def only_item(self, env_items=None):
        return [{"id": "0001", "deps": [], "owns": ["src/a/**"]}]

    # ---- dry run ----------------------------------------------------------
    def test_dry_run_changes_nothing(self):
        env, repo = self.setup_repo()
        heads = self.remote_heads(env)
        code, out = self.run_runner(repo, "--dry-run")
        self.assertEqual(code, 0, out)
        self.assertIn("would claim 0001", out)
        self.assertIn("would claim 0001 as", out)
        self.assertEqual(self.remote_heads(env), heads)
        self.assertEqual(self.claims_on_remote(env), [])
        self.assertFalse((self.tmp / "trees").exists())
        self.assertEqual(self.herdr_calls(), [])
        self.assertEqual(git(repo, "worktree", "list").stdout.count("\n"), 1)
        self.assertEqual(git(repo, "status", "--porcelain").stdout, "")

    # ---- happy path ------------------------------------------------------------
    def test_happy_path_claims_worktree_brief_agent_verify_push(self):
        env, repo = self.setup_repo(items=self.only_item())
        main_before = self.remote_heads(env)["refs/heads/main"]
        self.set_scenario(statuses=["working"] * 70 + ["idle"])  # 700 s of work: one heartbeat is due
        code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 0, out)
        # claimed, as an agent that shows where the work runs
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml"])
        claim = git(env.remote, "show", "refs/heads/adlc/claims:claims/0001.toml").stdout
        self.assertIn(f"{HOST}/0001", claim)
        # worktree on the right branch, brief written and not committed
        wt = self.tmp / "trees" / "0001"
        self.assertEqual(git(wt, "symbolic-ref", "--short", "HEAD").stdout.strip(), BRANCH)
        brief = (wt / ".adlc" / "brief.md").read_text()
        self.assertEqual(brief, self.ok(repo, "brief", "0001").stdout)
        self.assertIn("spec 0001", brief)
        self.assertEqual(git(wt, "status", "--porcelain").stdout, "")  # .adlc is excluded locally
        # herdr: one workspace for the worktree, one agent pane running the profile command
        calls = self.herdr_calls()
        ws = [c for c in calls if c[:2] == ["workspace", "create"]]
        self.assertEqual(len(ws), 1)
        self.assertEqual(ws[0][ws[0].index("--cwd") + 1], str(wt))
        self.assertEqual(ws[0][ws[0].index("--label") + 1], "0001 Item 0001")
        self.assertEqual(len(self.harness_starts()), 1)
        self.assertEqual(self.harness_starts()[0][2], "w1:p1")  # the workspace's root pane
        initial = (self.hd / "initial_prompt.txt").read_text()  # the brief is announced by path, not pasted
        self.assertIn(str(wt / ".adlc" / "brief.md"), initial)
        self.assertEqual(self.prompts(), [])
        self.assertIn("0001: heartbeat", out)
        # verify, commit by the runner, push of the work branch only
        heads = self.remote_heads(env)
        self.assertIn(f"refs/heads/{BRANCH}", heads)
        self.assertEqual(heads["refs/heads/main"], main_before)
        self.assertEqual(git(env.remote, "log", "-1", "--format=%s", BRANCH).stdout.strip(), "0001: Item 0001")
        tree = git(env.remote, "ls-tree", "-r", "--name-only", BRANCH).stdout.split()
        self.assertIn("src/a/impl.txt", tree)
        self.assertFalse([t for t in tree if t.startswith(".adlc")])
        self.assertIn("open a pull request", out)
        # the claim stays; landing releases it
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml"])

    def test_works_with_sha256_repositories(self):
        env, repo = self.setup_repo("sha256", items=self.only_item())
        code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 0, out)
        self.assertIn(f"refs/heads/{BRANCH}", self.remote_heads(env))

    # ---- harness availability ----------------------------------------------------
    def test_skips_items_whose_harness_is_unavailable(self):
        extra = {"ghost": {"command": "no-such-harness-binary", "model_tier": "standard"},
                 "other": {"command": "agent", "model_tier": "standard"}}
        with mock.patch.dict(helpers.CONFIG["harness"], extra):
            env, repo = self.setup_repo(items=[
                {"id": "0001", "deps": [], "owns": ["src/a/**"], "harness": "ghost"},
                {"id": "0003", "deps": [], "owns": ["src/c/**"], "harness": "other"},
                {"id": "0004", "deps": [], "owns": ["src/d/**"], "harness": "h"}])
        code, out = self.run_runner(repo, "--dry-run")  # no host.toml: only PATH decides
        self.assertIn("would skip 0001: command 'no-such-harness-binary' for profile 'ghost' is not on PATH", out)
        self.assertIn("would claim 0003", out)
        (self.home / "host.toml").write_text('profiles = ["h"]\n')  # host.toml restricts "other" too
        code, out = self.run_runner(repo, "--once", "--max-parallel", "5")
        self.assertIn("0001: skipped: profile 'ghost' is not enabled in host.toml", out)
        self.assertIn("0003: skipped: profile 'other' is not enabled in host.toml", out)
        self.assertEqual(self.claims_on_remote(env), ["claims/0004.toml"])

    def test_host_toml_max_parallel_and_bad_file(self):
        env, repo = self.setup_repo(items=[{"id": "0001", "deps": [], "owns": ["src/a/**"]},
                                           {"id": "0003", "deps": [], "owns": ["src/c/**"]}])
        (self.home / "host.toml").write_text("max_parallel = 2\n")
        self.set_scenario(statuses=["working", "working", "idle"])
        self.set_harness(start="none")
        code, out = self.run_runner(repo, "--dry-run")
        self.assertEqual(out.count("would claim"), 2)
        (self.home / "host.toml").write_text("max_parallel = 0\n")
        code, out = self.run_runner(repo, "--dry-run")
        self.assertEqual(code, 2)

    # ---- claim race ------------------------------------------------------------------
    def test_lost_claim_race_moves_on(self):
        env, repo = self.setup_repo(items=[{"id": "0001", "deps": [], "owns": ["src/a/**"]},
                                           {"id": "0003", "deps": [], "owns": ["src/c/**"]}])
        rival = env.clone("rival")
        self.ok(rival, "claim", "0001", "--agent", "someone-else")
        stale = [{"id": "0001", "title": "Item 0001", "harness": "h"}, {"id": "0003", "title": "Item 0003", "harness": "h"}]
        self.set_harness(start="none")
        self.set_scenario(statuses=["idle"])
        with mock.patch.object(runner_mod.Runner, "list_ready", lambda self: list(stale)):
            code, out = self.run_runner(repo, "--once")
        self.assertIn("0001: not claimed", out)
        self.assertFalse((self.tmp / "trees" / "0001").exists())
        claim = git(env.remote, "show", "refs/heads/adlc/claims:claims/0001.toml").stdout
        self.assertIn("someone-else", claim)  # untouched
        self.assertIn(f"{HOST}/0003", git(env.remote, "show", "refs/heads/adlc/claims:claims/0003.toml").stdout)
        self.assertEqual([c for c in self.herdr_calls() if c[:2] == ["workspace", "create"]].__len__(), 1)

    # ---- verification failures ---------------------------------------------------------
    def test_verify_failure_reprompts_once_then_leaves_for_human(self):
        env, repo = self.setup_repo(items=self.only_item())
        def code_heads():
            return {k: v for k, v in self.remote_heads(env).items() if k != "refs/heads/adlc/claims"}
        main_before = code_heads()
        self.set_harness(start="bad", prompt="none")
        self.set_scenario(statuses=["working", "idle"], after_prompt=["working", "idle"])
        code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 1, out)
        prompts = self.prompts()
        self.assertEqual(len(prompts), 1)
        self.assertIn("outside lane", prompts[0])
        self.assertIn("without weakening", prompts[0])
        self.assertEqual(len(self.agent_prompt_calls()), 2)  # the task prompt and the one re-prompt
        self.assertIn("ATTENTION 0001: pane w1:p1", out)
        self.assertIn("verification failed twice", out)
        self.assertEqual(code_heads(), main_before)  # no branch of work was pushed
        self.assertNotIn(f"refs/heads/{BRANCH}", self.remote_heads(env))
        self.assertTrue((self.tmp / "trees" / "0001" / "outside" / "x.txt").exists())  # left for the human
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml"])

    def test_verify_failure_then_fix_after_reprompt_pushes(self):
        env, repo = self.setup_repo(items=self.only_item())
        self.set_harness(start="bad", prompt="fix")
        self.set_scenario(statuses=["working", "idle"], after_prompt=["working", "idle"])
        code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 0, out)
        self.assertEqual(len(self.prompts()), 1)
        self.assertIn(f"refs/heads/{BRANCH}", self.remote_heads(env))
        tree = git(env.remote, "ls-tree", "-r", "--name-only", BRANCH).stdout.split()
        self.assertIn("src/a/impl.txt", tree)
        self.assertNotIn("outside/x.txt", tree)

    def test_agent_that_changed_nothing_is_not_pushed(self):
        env, repo = self.setup_repo(items=self.only_item())
        self.set_harness(start="none", prompt="none")
        self.set_scenario(statuses=["working", "idle"], after_prompt=["working", "idle"])
        code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 1, out)
        self.assertNotIn(f"refs/heads/{BRANCH}", self.remote_heads(env))
        self.assertIn("no changes", self.prompts()[0])

    def test_blocked_pane_left_for_human_and_claim_kept(self):
        env, repo = self.setup_repo(items=self.only_item())
        self.set_scenario(statuses=["working", "blocked"])
        code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 1, out)
        self.assertIn("ATTENTION 0001: pane w1:p1", out)
        self.assertIn("blocked for more than 15 minutes", out)
        self.assertGreaterEqual(self.clock.t - 1_000_000.0, 900)
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml"])
        self.assertTrue((self.tmp / "trees" / "0001").is_dir())
        self.assertNotIn(f"refs/heads/{BRANCH}", self.remote_heads(env))
        self.assertEqual(len(self.agent_prompt_calls()), 1)  # only the task prompt, never a re-prompt

    def test_blocked_for_a_short_time_recovers(self):
        env, repo = self.setup_repo(items=self.only_item())
        self.set_scenario(statuses=["working", "blocked", "blocked", "working", "idle"])
        code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 0, out)
        self.assertIn(f"refs/heads/{BRANCH}", self.remote_heads(env))

    def test_parked_item_is_heartbeaten_for_24_hours_then_lapses(self):
        env, repo = self.setup_repo(items=self.only_item())
        self.set_scenario(statuses=["working", "blocked"])
        start = self.clock.t
        holder = []
        self.clock.on_sleep = lambda c: holder[0].request_stop() if c.t - start > 90000 else None
        real_init = runner_mod.Runner.__init__

        def spy(self_, *a, **kw):
            real_init(self_, *a, **kw)
            holder.append(self_)
        with mock.patch.object(runner_mod.Runner, "__init__", spy):
            rt = self.runtime(tick=600, ready_every=10 ** 9, heartbeat_every=6 * 3600)
            code, out = self.run_runner(repo, rt=rt)
        self.assertEqual(code, 1, out)
        self.assertIn("parked for 24 hours; the claim will now lapse", out)
        beats = out.count("0001: heartbeat")
        self.assertTrue(3 <= beats <= 6, out)

    # ---- push safety -------------------------------------------------------------------------
    def test_never_pushes_default_branch(self):
        env, repo = self.setup_repo(items=self.only_item())
        pushes = []
        real = gitops.git

        def spy(root, args, **kw):
            if args and args[0] == "push":
                pushes.append(list(args))
            return real(root, args, **kw)
        with mock.patch.object(gitops, "git", spy):
            code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 0, out)
        self.assertEqual(len(pushes), 1)
        self.assertEqual(pushes[0][-1], f"refs/heads/{BRANCH}:refs/heads/{BRANCH}")
        self.assertFalse([a for a in pushes[0] if a.startswith("--force") or a == "-f" or a.startswith("+")])
        # the guard itself refuses anything but work/<id>-<host>
        for bad in ("main", "master", "adlc/claims", "work/", "feature/x", "work/0001"):
            with self.assertRaises(Exception, msg=bad):
                gitops.assert_pushable(bad, "main")
        with self.assertRaises(Exception):
            gitops.assert_pushable("work/0001-main", "work/0001-main")
        gitops.assert_pushable(BRANCH, "main")

    # ---- resume ------------------------------------------------------------------------------------
    def test_resume_adopts_existing_branch_and_worktree(self):
        env, repo = self.setup_repo(items=self.only_item())
        # (1) unfinished work on the remote branch from a previous run: the worktree continues from it
        other = env.clone("earlier")
        git(other, "checkout", "-q", "-b", BRANCH)
        write_file(other, "src/a/partial.txt", "half done\n")
        git(other, "add", "-A")
        git(other, "commit", "-q", "-m", "partial")
        git(other, "push", "-q", "origin", BRANCH)
        partial = git(other, "rev-parse", "HEAD").stdout.strip()
        self.set_harness(start="ok")
        code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 0, out)
        self.assertIn("(resumed-remote)", out)
        wt = self.tmp / "trees" / "0001"
        self.assertTrue((wt / "src/a/partial.txt").exists())
        self.assertEqual(git(env.remote, "rev-parse", BRANCH).stdout.strip(),
                         git(wt, "rev-parse", "HEAD").stdout.strip())
        self.assertEqual(git(env.remote, "rev-parse", f"{BRANCH}~1").stdout.strip(), partial)

    def test_restarted_runner_adopts_worktree_whose_claim_it_holds(self):
        env, repo = self.setup_repo(items=self.only_item())
        self.set_scenario(statuses=["working"])
        self.clock.on_sleep = lambda c: holder[0].request_stop() if c.t - 1_000_000.0 > 60 else None
        holder = []
        real_init = runner_mod.Runner.__init__

        def spy(self_, *a, **kw):
            real_init(self_, *a, **kw)
            holder.append(self_)
        with mock.patch.object(runner_mod.Runner, "__init__", spy):
            code, out = self.run_runner(repo)  # not --once: stopped by the "signal"
        self.assertEqual(code, 0, out)
        self.assertIn("leaving it (resumable)", out)
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml"])
        # a new runner: the item is claimed (not ready), but the claim is ours: adopt the live pane
        self.clock.on_sleep = None
        self.set_scenario(statuses=["idle"])
        state = json.loads((self.hd / "state.json").read_text())
        state["polls"] = 0
        (self.hd / "state.json").write_text(json.dumps(state))
        code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 0, out)
        self.assertIn("adopted worktree", out)
        calls = self.herdr_calls()
        self.assertEqual(len([c for c in calls if c[:2] == ["workspace", "create"]]), 1)
        self.assertEqual(len(self.harness_starts()), 1)
        self.assertIn(f"refs/heads/{BRANCH}", self.remote_heads(env))

    def test_worktree_with_someone_elses_claim_is_left_alone(self):
        env, repo = self.setup_repo(items=self.only_item())
        self.set_scenario(statuses=["working", "blocked"])
        self.run_runner(repo, "--once")  # parks 0001 and leaves its worktree
        git(env.remote, "update-ref", "-d", "refs/heads/adlc/claims")
        rival = env.clone("rival")
        self.ok(rival, "claim", "0001", "--agent", "someone-else")
        self.set_scenario(statuses=["idle"])
        code, out = self.run_runner(repo, "--once")
        self.assertIn("the claim is not ours", out)
        self.assertEqual(len(self.harness_starts()), 1)

    # ---- herdr adapter ------------------------------------------------------------------------------
    def fake(self) -> Herdr:
        ticks = iter(range(10_000))
        return Herdr(str(helpers.SCRIPTS / "tests" / "fake_herdr"), start_timeout=5, poll=1,
                     sleep=lambda s: None, monotonic=lambda: float(next(ticks)))

    def start(self, h: Herdr) -> str:
        return h.start_agent(h.create_workspace(str(self.tmp), "l"), "true", "/f")

    def test_herdr_adapter_unexpected_output_is_error(self):
        h = self.fake()
        self.set_scenario(garbage=True)
        for call in (lambda: h.create_workspace("/x", "l"), lambda: h.start_agent("w1", "agent", "/f"),
                     lambda: h.status("w1:p1"), lambda: h.prompt("w1:p1", "hi")):
            with self.assertRaises(HerdrError) as cm:
                call()
            self.assertIn("not what herdr prints", cm.exception.raw)
        self.set_scenario(fail=True)
        with self.assertRaises(HerdrError) as cm:
            h.prompt("w1:p1", "hi")
        self.assertIn("scripted failure", cm.exception.raw)
        with self.assertRaises(HerdrError):
            Herdr(str(self.tmp / "no-such-herdr")).read("w1:p1", 5)
        with self.assertRaises(HerdrError):
            h.status("bad pane;id")
        # wrong shapes and an unknown status are errors, never "idle"
        for payload in ('{"result": {"pane": {"agent": "claude", "agent_status": "sleeping"}}}',
                        '{"result": {"pane": {"agent": 3, "agent_status": "idle"}}}',
                        '{"result": {"pane": "x"}}', '{"result": "x"}', '{"id": "x"}', "[]", "idle",
                        '{"error": {"code": "weird", "message": "m"}, "id": "x"}'):
            stub = self.tmp / "stub_herdr"
            stub.write_text(f"#!/bin/sh\ncat <<'EOF'\n{payload}\nEOF\n")
            stub.chmod(0o755)
            with self.assertRaises(HerdrError, msg=payload):
                Herdr(str(stub)).status("w1:p1")

    def test_herdr_adapter_happy_path_against_fake(self):
        h = self.fake()
        self.set_scenario(statuses=["working", "idle", "done", "unknown", "gone"], read_text="a\nb\n")
        ws = h.create_workspace(str(self.tmp), "label")
        self.assertEqual(ws, "w1")
        pane = h.start_agent(ws, "true", str(self.tmp / "brief.md"))
        self.assertEqual(pane, "w1:p1")
        self.assertIn(str(self.tmp / "brief.md"), (self.hd / "initial_prompt.txt").read_text())
        self.assertEqual([h.status(pane) for _ in range(5)], ["working", "idle", "idle", "working", "gone"])
        self.assertEqual(h.read(pane, 5), "a\nb")  # Herdr drops the final newline
        h.prompt(pane, "text as an argument")
        self.assertEqual(self.prompts(), ["text as an argument"])
        h.prompt(pane, "-starts with a dash")
        self.assertEqual(self.prompts()[1], " -starts with a dash")

    def test_herdr_adapter_pane_without_an_agent_is_an_error_not_idle(self):
        h = self.fake()
        self.set_scenario(statuses=["noagent"])
        pane = self.start(h)
        with self.assertRaises(HerdrError) as cm:
            h.status(pane)
        self.assertIn("no agent", str(cm.exception))

    def test_herdr_adapter_start_waits_for_detection_then_gives_up(self):
        self.set_scenario(start_unknown_polls=2)
        self.assertEqual(self.start(self.fake()), "w1:p1")
        (self.hd / "state.json").unlink()
        self.set_scenario(start_unknown_polls=1000)
        with self.assertRaises(HerdrError) as cm:
            self.start(self.fake())
        self.assertIn("not a recognised agent", str(cm.exception))
        (self.hd / "state.json").unlink()
        self.set_scenario(start_status="blocked")
        with self.assertRaises(HerdrError) as cm:
            self.start(self.fake())
        self.assertIn("blocked at startup", str(cm.exception))

    def test_herdr_adapter_types_the_prompt_when_herdr_does_not_recognise_the_agent(self):
        h = self.fake()
        self.set_scenario(unknown_agent=True, statuses=["idle"])
        pane = self.start(h)
        calls = [c[:2] for c in self.herdr_calls() if c[:2] in (["agent", "prompt"], ["pane", "run"])]
        self.assertEqual(calls, [["pane", "run"], ["agent", "prompt"], ["pane", "run"]])
        self.assertIn("/f", (self.hd / "initial_prompt.txt").read_text())
        h.prompt(pane, "second")
        self.assertEqual(self.prompts(), ["second"])

    def test_herdr_failure_in_runner_is_left_for_a_human_never_success(self):
        env, repo = self.setup_repo(items=self.only_item())
        self.set_scenario(garbage=True)
        code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 1, out)
        self.assertIn("ATTENTION 0001", out)
        self.assertIn("herdr:", out)
        self.assertNotIn(f"refs/heads/{BRANCH}", self.remote_heads(env))
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml"])

    # ---- secrets ------------------------------------------------------------------------------------------
    def test_no_secret_or_env_in_logs_or_brief(self):
        # 0001 passes; 0003 fails verification (the fake harness writes outside its lane), so the
        # verify output reaches the log and the pane prompt too.
        env, repo = self.setup_repo(items=[{"id": "0001", "deps": [], "owns": ["src/a/**"]},
                                           {"id": "0003", "deps": [], "owns": ["src/c/**"]}])
        secrets = {"TS_AUTHKEY": "tskey-auth-SECRETVALUE1", "ANTHROPIC_API_KEY": "sk-ant-SECRETVALUE2",
                   "GITHUB_TOKEN": "ghp_SECRETVALUE3"}
        self.set_scenario(statuses=["working", "idle"], after_prompt=["working", "idle"])
        with mock.patch.dict(os.environ, secrets):
            code, out = self.run_runner(repo, "--once")
        self.assertEqual(code, 1, out)
        self.assertIn(f"refs/heads/{BRANCH}", self.remote_heads(env))
        self.assertIn("ATTENTION 0003", out)
        blobs = [out, (self.hd / "calls.jsonl").read_text(), *self.prompts()]
        for item in ("0001", "0003"):
            blobs.append((self.tmp / "trees" / item / ".adlc" / "brief.md").read_text())
            blobs.append((self.tmp / "trees" / item / ".adlc" / "state.json").read_text())
        blobs.append(git(env.remote, "log", "--all", "-p").stdout)
        for text in blobs:
            for value in secrets.values():
                self.assertNotIn(value, text)
            self.assertNotIn("SECRETVALUE", text)
            self.assertNotIn("PATH=", text)
        # credentials embedded in a remote URL never reach the compare URL or messages
        url = gitops.compare_url("https://user:ghp_TOKEN@github.com/owner/repo.git", "main", BRANCH)
        self.assertEqual(url, f"https://github.com/owner/repo/compare/main...{BRANCH}?expand=1")
        self.assertEqual(gitops.compare_url("git@github.com:owner/repo.git", "main", BRANCH), url)
        self.assertIsNone(gitops.compare_url("/srv/git/repo.git", "main", BRANCH))
        self.assertNotIn("TOKEN", repr(gitops.compare_url("ssh://git:tok@github.com/o/r.git", "main", "b")))

    # ---- command line ---------------------------------------------------------------------------------------
    def test_script_runs_as_a_subprocess(self):
        env, repo = self.setup_repo()
        p = subprocess.run([sys.executable, str(RUNNER), "--dry-run", "--agent", HOST,
                            "--workdir", str(self.tmp / "t")], cwd=str(repo), capture_output=True, text=True)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("would claim 0001", p.stdout)
        p = subprocess.run([sys.executable, str(RUNNER), "--dry-run"], cwd=str(self.tmp), capture_output=True, text=True)
        self.assertEqual(p.returncode, 2)
        self.assertIn("not inside a git repository", p.stderr)


class ProvisionTests(unittest.TestCase):
    def test_provision_script_parses_with_bash_n(self):
        script = SCRIPTS.parent / "adlc" / "host" / "provision.sh"
        p = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True)
        self.assertEqual(p.returncode, 0, p.stderr)

    def test_provision_refuses_without_root_or_variables(self):
        script = SCRIPTS.parent / "adlc" / "host" / "provision.sh"
        if os.geteuid() == 0:
            self.skipTest("running as root: the script would proceed past its guard")
        p = subprocess.run(["bash", str(script)], capture_output=True, text=True, env={"PATH": os.environ["PATH"]})
        self.assertNotEqual(p.returncode, 0)

    def test_service_unit_is_installed_but_not_enabled_by_the_script(self):
        text = (SCRIPTS.parent / "adlc" / "host" / "provision.sh").read_text()
        body = text.split("next_steps() {")[0] + text.split("\nmain() {")[1]  # the printed instructions may mention it
        self.assertNotRegex(body, r"systemctl\s+enable[^\n]*adlc-(runner|herdr)")
        self.assertIn("systemctl enable --now adlc-herdr adlc-runner", text)
        self.assertNotRegex(text, r"set\s+-\w*x")
        unit = (SCRIPTS.parent / "adlc" / "host" / "adlc-runner.service").read_text()
        self.assertIn("ExecStart=", unit)
        self.assertNotIn("WantedBy=graphical", unit)
        self.assertIn("Requires=adlc-herdr.service", unit)
        herdr_unit = (SCRIPTS.parent / "adlc" / "host" / "adlc-herdr.service").read_text()
        self.assertIn("ExecStart=/home/@ADLC_USER@/.local/bin/herdr server", herdr_unit)
        self.assertNotIn("WantedBy=graphical", herdr_unit)


if __name__ == "__main__":
    unittest.main()
