"""Acceptance tests for spec 0046 (ADLC fixes found in use). Throwaway git repositories; no network."""
from __future__ import annotations

import shlex
import sys
import tomllib
import unittest
from pathlib import Path

from helpers import GitTestCase, git, write_file

from adlc_lib import tomlw
from adlc_runner import gitops

T0 = "2026-12-02T10:00:00Z"
T1 = "2026-12-02T11:00:00Z"
T2 = "2026-12-02T12:00:00Z"
PY = shlex.quote(sys.executable)


def set_item_key(repo: Path, item_id: str, key: str, value) -> None:
    """Change one key of a work item and commit it, so the change is not lane work."""
    path = repo / "work/items" / f"{item_id}.toml"
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    data[key] = value
    path.write_text(tomlw.dumps(data), encoding="utf-8")
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", f"item {item_id}")


def started_record(repo: Path, item_id: str) -> dict:
    return tomllib.loads((repo / "work/started" / f"{item_id}.toml").read_text(encoding="utf-8"))


class StartBaseTests(GitTestCase):
    def test_lane_uses_the_start_commit_not_the_default_branch(self):
        env = self.make_env()
        repo = env.clone("w")
        write_file(repo, "src/b/old.rs")                       # committed before the item starts
        git(repo, "add", "-A")
        git(repo, "commit", "-q", "-m", "earlier work on this branch")
        write_file(repo, "src/a/mine.rs")                      # the item's own change
        p = self.adlc(repo, "lane", "0001")
        self.assertEqual(p.returncode, 1, p.stdout)            # no start record: merge-base includes old.rs
        self.assertIn("outside lane: src/b/old.rs", p.stdout)
        head = git(repo, "rev-parse", "HEAD").stdout.strip()
        self.ok(repo, "start", "0001", "--agent", "a", "--now", T0)
        rec = started_record(repo, "0001")
        self.assertEqual(set(rec), {"id", "agent", "started_at", "base"})
        self.assertEqual(rec["base"], head)
        p = self.ok(repo, "lane", "0001")                      # start record is adlc state, not a change
        self.assertIn("(started", p.stdout)
        self.assertIn("ok      src/a/mine.rs", p.stdout)
        self.assertIn("ok      work/started/0001.toml", p.stdout)   # adlc state is never a failure
        self.assertNotIn("src/b/old.rs", p.stdout)                # committed before the start: not counted
        # an explicit --base still wins over the record
        self.assertEqual(self.adlc(repo, "lane", "0001", "--base", "HEAD~1").returncode, 1)

    def test_start_rules_same_agent_other_agent_force_and_landed(self):
        env = self.make_env()
        repo = env.clone("w")
        self.ok(repo, "start", "0001", "--agent", "a", "--now", T0)
        self.ok(repo, "start", "0001", "--agent", "a", "--now", T1)   # same agent keeps the first record
        self.assertEqual(started_record(repo, "0001")["started_at"], T0)
        p = self.adlc(repo, "start", "0001", "--agent", "b")
        self.assertEqual(p.returncode, 3)
        self.assertIn("was started by a", p.stderr)
        self.ok(repo, "start", "0001", "--agent", "b", "--force", "--now", T2)
        self.assertEqual(started_record(repo, "0001")["agent"], "b")
        self.ok(repo, "land", "0001", "--commit", "HEAD", "--agent", "b")
        self.assertFalse((repo / "work/started/0001.toml").exists())   # land removes the record
        self.assertEqual(self.adlc(repo, "start", "0001", "--agent", "b").returncode, 3)  # landed

    def test_claim_writes_the_start_record_and_survives_a_refused_record(self):
        env = self.make_env()
        repo = env.clone("w")
        head = git(repo, "rev-parse", "HEAD").stdout.strip()
        self.ok(repo, "claim", "0001", "--agent", "a", "--now", T0)
        self.assertEqual(started_record(repo, "0001")["base"], head)
        # another agent's start record already in this tree: the claim still succeeds, with a warning
        self.ok(repo, "start", "0003", "--agent", "x", "--now", T0)
        p = self.ok(repo, "claim", "0003", "--agent", "a", "--now", T0)
        self.assertIn("warning", p.stderr)
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml", "claims/0003.toml"])
        self.assertEqual(started_record(repo, "0003")["agent"], "x")


class SharedTreeTests(GitTestCase):
    def test_owned_only_notes_other_active_items_and_fails_strays(self):
        env = self.make_env()
        repo = env.clone("w")
        self.ok(repo, "claim", "0001", "--agent", "a", "--now", T0)   # this agent's item
        self.ok(repo, "claim", "0003", "--agent", "c", "--now", T0)   # another agent, same tree
        write_file(repo, "src/a/mine.rs")
        write_file(repo, "src/c/theirs.rs")
        write_file(repo, "src/d/stray.rs")                            # 0004 is not active
        p = self.adlc(repo, "lane", "0001", "--owned-only")
        self.assertEqual(p.returncode, 1, p.stdout + p.stderr)
        outside = {line.split("outside lane: ")[1] for line in p.stdout.splitlines() if "outside lane: " in line}
        self.assertEqual(outside, {"src/d/stray.rs"})
        self.assertIn("other   src/c/theirs.rs  (lane of 0003)", p.stdout)
        # the default (strict) rule fails on the other item's file too
        strict = self.adlc(repo, "lane", "0001")
        self.assertIn("outside lane: src/c/theirs.rs", strict.stdout)
        (repo / "src/d/stray.rs").unlink()
        p = self.adlc(repo, "lane", "0001", "--owned-only")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("1 file(s) belong to other active items: noted, not failed", p.stdout)
        # --mine: a path claimed as yours must be inside your lane
        self.assertEqual(self.adlc(repo, "lane", "0001", "--mine", "src/a/mine.rs").returncode, 0)
        p = self.adlc(repo, "lane", "0001", "--mine", "src/c/theirs.rs")
        self.assertEqual(p.returncode, 1)
        self.assertIn("given with --mine but outside your lane", p.stdout)

    def test_items_that_are_not_active_do_not_excuse_a_file(self):
        env = self.make_env()
        repo = env.clone("w")
        self.ok(repo, "start", "0001", "--agent", "a", "--now", T0)
        write_file(repo, "src/c/loose.rs")                            # 0003 has no claim or start here
        p = self.adlc(repo, "lane", "0001", "--owned-only")
        self.assertEqual(p.returncode, 1)
        self.assertIn("outside lane: src/c/loose.rs", p.stdout)


class VerifyCommandTests(GitTestCase):
    def test_extra_verify_commands_run_and_are_reported(self):
        env = self.make_env(items=[{"id": "0001", "owns": ["src/a/**"]}])
        repo = env.clone("w")
        ok_cmd = f"{PY} -c 'import sys'"
        bad_cmd = f"{PY} -c 'import sys; sys.exit(3)'"
        set_item_key(repo, "0001", "verify", [ok_cmd])
        write_file(repo, "src/a/f.rs")
        p = self.ok(repo, "verify", "0001", "--base", "HEAD")
        self.assertIn("ok    " + ok_cmd, p.stdout)
        self.assertIn("verify 0001: ok, 1 extra command(s) passed", p.stdout)
        # --no-cargo skips cargo only; the listed commands still run
        self.assertIn("1 extra command(s) passed", self.ok(repo, "verify", "0001", "--base", "HEAD",
                                                          "--no-cargo").stdout)
        set_item_key(repo, "0001", "verify", [ok_cmd, bad_cmd])
        p = self.adlc(repo, "verify", "0001", "--base", "HEAD")
        self.assertEqual(p.returncode, 1)
        self.assertIn("FAIL  " + bad_cmd + " (exit 3)", p.stdout)   # every command is reported
        self.assertIn("ok    " + ok_cmd, p.stdout)
        self.assertIn("verify 0001: FAILED", p.stdout)

    def test_verify_list_is_validated_by_doctor(self):
        env = self.make_env(items=[{"id": "0001", "owns": ["src/a/**"]}])
        repo = env.clone("w")
        set_item_key(repo, "0001", "verify", "node x.mjs")
        p = self.adlc(repo, "doctor")
        self.assertEqual(p.returncode, 1)
        self.assertIn("0001.toml: verify must be a list of strings", p.stdout)
        set_item_key(repo, "0001", "verify", ["python3 -c 'unterminated"])
        self.assertIn("does not parse", self.adlc(repo, "doctor").stdout)
        set_item_key(repo, "0001", "verify", ["node apps/ui/tests/run.mjs"])
        self.ok(repo, "doctor")


class StatusAndDoctorTests(GitTestCase):
    def test_status_is_one_screen_of_state(self):
        env = self.make_env()
        a, b = env.clone("a"), env.clone("b")
        self.ok(a, "claim", "0003", "--agent", "agent-a", "--now", T0)
        self.ok(b, "claim", "0001", "--agent", "agent-b", "--now", T1)
        out = self.ok(a, "status", "--now", T2).stdout
        self.assertIn("0 landed, 2 claimed, 2 ready, 1 blocked", out)
        self.assertIn("  0003  claimed by agent-a for 2h00m; started here by agent-a for 2h00m", out)
        self.assertIn("  0001  claimed by agent-b for 1h00m", out)
        self.assertIn("ready (2): 0004, 0005", out)
        self.assertIn("blocked (1):\n  0002  waits for 0001", out)

    def test_doctor_accepts_start_records_and_rejects_bad_ones(self):
        env = self.make_env()
        repo = env.clone("w")
        self.ok(repo, "start", "0001", "--agent", "a", "--now", T0)
        self.ok(repo, "doctor")                                        # a valid work/started is fine
        write_file(repo, "work/started/0002.toml",
                   'id = "0009"\nagent = "a"\nstarted_at = "2026-12-02T10:00:00Z"\nbase = "abc"\n')
        write_file(repo, "work/started/0777.toml",
                   'id = "0777"\nagent = "a"\nstarted_at = "2026-12-02T10:00:00Z"\nbase = "abc"\n')
        p = self.adlc(repo, "doctor")
        self.assertEqual(p.returncode, 1)
        self.assertIn("work/started/0002.toml: id '0009' does not match file name 0002.toml", p.stdout)
        self.assertIn("work/started/0777.toml: refers to unknown item 0777", p.stdout)


class BriefAndRunnerTests(GitTestCase):
    def test_brief_mentions_start_base_and_owned_only(self):
        env = self.make_env(items=[{"id": "0001", "owns": ["src/a/**"]}])
        repo = env.clone("w")
        set_item_key(repo, "0001", "verify", ["node apps/ui/tests/run.mjs"])
        first = self.ok(repo, "brief", "0001").stdout
        self.assertEqual(first, self.ok(repo, "brief", "0001").stdout)
        for needle in ("scripts/adlc lane 0001 --owned-only", "scripts/adlc start 0001 --agent NAME",
                       "not yours", "node apps/ui/tests/run.mjs    # extra command"):
            self.assertIn(needle, first)

    def test_runner_git_helpers_ignore_start_records(self):
        env = self.make_env()
        repo = env.clone("w")
        self.ok(repo, "start", "0001", "--agent", "a", "--now", T0)
        self.assertFalse(gitops.is_dirty(repo))                       # only the start record is untracked
        write_file(repo, "src/a/f.rs")
        write_file(repo, "README.md", "changed\n")
        self.assertTrue(gitops.is_dirty(repo))
        gitops.commit_all(repo, "work")
        committed = git(repo, "show", "--name-only", "--format=", "HEAD").stdout.split()
        self.assertIn("src/a/f.rs", committed)
        self.assertNotIn("work/started/0001.toml", committed)
        self.assertTrue((repo / "work/started/0001.toml").exists())


if __name__ == "__main__":
    unittest.main()
