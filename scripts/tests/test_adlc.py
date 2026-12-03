"""Acceptance tests for spec 0024. Each test builds throwaway git repositories; no network."""
from __future__ import annotations

import json
import os
import stat
import subprocess
import sys
import tomllib
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path

from helpers import (ADLC, REAL_ROOT, GitTestCase, git, item_dict, write_file, write_item)

from adlc_lib import claims as claimlib
from adlc_lib import ledger as ledgerlib
from adlc_lib import tomlw
from adlc_lib.model import Item, derive_status, item_sort_key, load_world
from adlc_lib.util import AdlcError, glob_match, glob_problem, parse_time

T0 = "2026-12-02T10:00:00Z"
DONE = 'id = "{id}"\ncommit = "abc1234"\nlanded_at = "2026-12-02T10:00:00Z"\nagent = "a"\n'


def at(hours: float) -> str:
    return (parse_time(T0) + timedelta(hours=hours)).strftime("%Y-%m-%dT%H:%M:%SZ")


class DoctorTests(GitTestCase):
    def test_doctor_reports_each_problem_kind(self):
        env = self.make_env(items=[{"id": "0001", "owns": ["src/a/**"]}])
        repo = env.clone("w")
        self.assertEqual(self.ok(repo, "doctor").returncode, 0)
        items = repo / "work/items"
        write_item(repo, {"id": "0010", "owns": ["a/**"]})
        (repo / "docs/specs/0010-x.md").unlink()                                   # spec missing
        write_item(repo, {"id": "0011", "owns": ["a/**"], "deps": ["0999"]})       # unknown dependency
        write_item(repo, {"id": "0012", "owns": ["a/**"], "deps": ["0013"]})       # cycle
        write_item(repo, {"id": "0013", "owns": ["b/**"], "deps": ["0012"]})
        write_item(repo, {"id": "0014", "owns": ["a/**"], "harness": "nope"})      # undefined harness
        write_item(repo, {"id": "0015", "owns": ["a/**b"]})                        # malformed glob
        write_item(repo, {"id": "0016", "owns": ["/abs/**"]})                      # absolute glob
        write_item(repo, {"id": "0017", "owns": ["a/**"], "kind": "magic"})        # bad kind
        write_item(repo, {"id": "0018", "owns": ["a/**"], "deps": ["0018"]})       # self dependency
        (items / "0019.toml").write_text('id = "0019"\ntitle = "x"\n')             # missing keys
        (items / "0020.toml").write_text("this is = not toml [")                   # parse error
        text = (items / "0001.toml").read_text().replace('id = "0001"', 'id = "0777"')
        (items / "0021.toml").write_text(text)                                     # id != file name
        (items / "0001.toml").write_text(
            (items / "0001.toml").read_text() + 'typo_key = "x"\n')                # unknown key
        write_file(repo, "work/done/0555.toml",
                   'id = "0555"\ncommit = "abc"\nlanded_at = "2026-12-02T10:00:00Z"\nagent = "a"\n')
        write_file(repo, "work/done/0001.toml", 'id = "0001"\n')                   # incomplete done record
        p = self.adlc(repo, "doctor")
        self.assertEqual(p.returncode, 1)
        out = p.stdout
        for needle in ("0010.toml: spec file docs/specs/0010-x.md does not exist",
                       "0011.toml: dependency 0999 is not an item",
                       "dependency cycle among: 0012, 0013",
                       "0014.toml: harness 'nope' is not defined",
                       "0015.toml: owns: glob 'a/**b'",
                       "0016.toml: owns: glob '/abs/**'",
                       "0017.toml: kind 'magic'",
                       "0018.toml: depends on itself",
                       "0019.toml: missing required key 'spec'",
                       "0020.toml: invalid TOML",
                       "0021.toml: id '0777' does not match file name",
                       "0001.toml: unknown key 'typo_key'",
                       "work/done/0555.toml: refers to unknown item 0555",
                       "work/done/0001.toml: missing or invalid key 'commit'"):
            self.assertIn(needle, out)
        for line in out.strip().splitlines():
            self.assertTrue(line.strip())  # one problem per line

    def test_doctor_fails_clearly_on_bad_config_and_outside_repo(self):
        env = self.make_env()
        repo = env.clone("w")
        write_file(repo, "work/config.toml", 'claims_ref = "main"\nlease_minutes = 0\n[harness.x]\ncommand = "c"\n')
        out = self.adlc(repo, "doctor").stdout
        self.assertIn("claims_ref must be a full ref name", out)
        self.assertIn("lease_minutes must be a positive integer", out)
        self.assertIn("harness.x: missing model_tier", out)
        p = self.adlc(self.tmp, "doctor")  # self.tmp is not inside a repository
        self.assertEqual(p.returncode, 2)
        self.assertIn("not inside a git repository", p.stderr)

    def test_doctor_passes_on_this_repository(self):
        p = subprocess.run([sys.executable, str(ADLC), "doctor"], cwd=str(REAL_ROOT / "docs"),
                           capture_output=True, text=True)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)


class StatusTests(unittest.TestCase):
    def test_status_derivation(self):
        def item(i, deps=()):
            return Item(i, i, "s", "1", "code", tuple(deps), ("x/**",), (), "h")
        items = {i.id: i for i in (item("A"), item("B", ["A"]), item("C"), item("D"), item("E", ["A"]))}
        now = parse_time(T0)
        live = claimlib.Claim("C", "ag", now, now + timedelta(hours=1), "b")
        stale = claimlib.Claim("D", "ag", now - timedelta(hours=5), now - timedelta(hours=1), "b")
        st = derive_status(items, {"A"}, {"C": live, "D": stale, "E": claimlib.Claim("E", "x", now, now + timedelta(hours=1), "b")}, now)
        self.assertEqual(st, {"A": "landed", "B": "ready", "C": "claimed", "D": "ready", "E": "claimed"})
        self.assertEqual(derive_status(items, set(), {}, now)["B"], "blocked")
        # a landed item stays landed even if a stale claim lingers
        self.assertEqual(derive_status(items, {"C"}, {"C": live}, now)["C"], "landed")
        # claim expires exactly at expires_at
        self.assertEqual(derive_status(items, set(), {"C": live}, live.expires_at)["C"], "ready")

    def test_wave_ordering(self):
        mk = lambda i, w: Item(i, i, "s", w, "code", (), ("x",), (), "h")  # noqa: E731
        order = sorted([mk("0003", "4b"), mk("0001", "10"), mk("0002", "4"), mk("0009", "A1"), mk("0004", "5")],
                       key=item_sort_key)
        self.assertEqual([i.wave for i in order], ["4", "4b", "5", "10", "A1"])


class ListReadyTests(GitTestCase):
    def test_list_ready_and_claimed(self):
        env = self.make_env()
        a = env.clone("a")
        self.ok(a, "claim", "0003", "--agent", "agent-a")
        out = json.loads(self.ok(a, "list", "--json").stdout)
        by_id = {r["id"]: r for r in out}
        self.assertEqual(by_id["0003"]["status"], "claimed")
        self.assertEqual(by_id["0003"]["claim"]["agent"], "agent-a")
        self.assertEqual(by_id["0002"]["status"], "blocked")
        self.assertEqual(by_id["0001"]["status"], "ready")
        ready = json.loads(self.ok(a, "ready", "--json").stdout)
        self.assertEqual([r["id"] for r in ready], ["0001", "0004", "0005"])
        only = self.ok(a, "list", "--status", "claimed").stdout
        self.assertIn("0003", only)
        self.assertNotIn("0001", only)
        # offline uses what was last fetched, and a second clone sees the claim after fetching
        self.assertIn("claimed", self.ok(a, "list", "--offline", "--status", "claimed").stdout)
        b = env.clone("b")
        self.assertIn("0003", self.ok(b, "list", "--status", "claimed").stdout)

    def test_claim_refused_when_blocked_landed_or_unknown(self):
        env = self.make_env()
        a = env.clone("a")
        p = self.adlc(a, "claim", "0002", "--agent", "x")
        self.assertEqual(p.returncode, 3)
        self.assertIn("waiting for 0001", p.stderr)
        self.assertEqual(self.adlc(a, "claim", "0999", "--agent", "x").returncode, 2)
        self.assertEqual(self.adlc(a, "claim", "../evil", "--agent", "x").returncode, 2)
        self.ok(a, "land", "0001", "--commit", "HEAD", "--agent", "x")
        self.assertEqual(self.adlc(a, "claim", "0001", "--agent", "x").returncode, 3)
        self.ok(a, "claim", "0002", "--agent", "x")  # dependency now landed
        self.assertEqual(self.claims_on_remote(env), ["claims/0002.toml"])


class ClaimTests(GitTestCase):
    def test_claim_is_atomic_across_two_clones(self):
        env = self.make_env()
        a, b = env.clone("a"), env.clone("b")
        for item in ("0001", "0003", "0004"):
            procs = [subprocess.Popen([sys.executable, str(ADLC), "claim", item, "--agent", ag],
                                      cwd=str(repo), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                     for repo, ag in ((a, "agent-a"), (b, "agent-b"))]
            results = []
            for p in procs:
                out, err = p.communicate()
                results.append((p.returncode, out, err))
            codes = sorted(r[0] for r in results)
            self.assertEqual(codes, [0, 3], f"{item}: {results}")
            winner = next(r for r in results if r[0] == 0)
            claim = tomllib.loads(winner[1])
            self.assertEqual(claim["id"], item)
            self.assertIn(claim["agent"], ("agent-a", "agent-b"))
            loser = next(r for r in results if r[0] == 3)
            self.assertIn("already claimed by", loser[2])
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml", "claims/0003.toml", "claims/0004.toml"])
        # the remote's claims history is linear: every commit has at most one parent
        revs = git(env.remote, "rev-list", "--parents", "refs/heads/adlc/claims").stdout.splitlines()
        self.assertTrue(all(len(r.split()) <= 2 for r in revs))
        self.assertEqual(len(revs), 3)

    def test_claim_does_not_touch_worktree_index_or_branch(self):
        env = self.make_env()
        a = env.clone("a")
        write_file(a, "README.md", "dirty edit\n")          # unstaged change
        write_file(a, "staged.txt", "staged\n")
        git(a, "add", "staged.txt")                          # staged addition
        write_file(a, "untracked.txt", "u\n")                # untracked
        def snapshot():
            # work/started/ is the start record that claim writes (spec 0046); nothing else may change
            files = {str(p.relative_to(a)): (p.read_bytes(), p.stat().st_mtime_ns)
                     for p in sorted(a.rglob("*")) if p.is_file() and ".git" not in p.relative_to(a).parts
                     and p.relative_to(a).parts[:2] != ("work", "started")}
            return {
                "files": files,
                "index": (a / ".git/index").read_bytes(),
                "head": git(a, "rev-parse", "HEAD").stdout,
                "branch": git(a, "symbolic-ref", "HEAD").stdout,
                # remote-tracking refs for the claims ref (refs/remotes/<remote>/adlc/**) may appear; nothing else may move
                "heads": [l for l in git(a, "for-each-ref", "refs/heads", "refs/remotes").stdout.splitlines()
                          if "/adlc/" not in l],
                "main_on_remote": git(env.remote, "rev-parse", "refs/heads/main").stdout,
            }
        before = snapshot()
        self.ok(a, "claim", "0001", "--agent", "agent-a")
        after = snapshot()
        self.assertEqual(before, after)
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml"])
        # no local branch was created for the claims ref; only the cache ref under refs/adlc
        self.assertNotIn("adlc/claims", git(a, "for-each-ref", "refs/heads").stdout)
        self.assertIn("refs/adlc/claims-cache", git(a, "for-each-ref", "refs/adlc").stdout)
        # the claim's base is the default branch commit
        claim = tomllib.loads(git(env.remote, "show", "refs/heads/adlc/claims:claims/0001.toml").stdout)
        self.assertEqual(claim["base"], git(env.remote, "rev-parse", "refs/heads/main").stdout.strip())
        self.assertEqual(set(claim), {"id", "agent", "claimed_at", "expires_at", "base"})

    def test_claim_retries_when_ref_moves_for_another_item(self):
        env = self.make_env()
        a, b = env.clone("a"), env.clone("b")
        world = load_world(a)
        calls: list[int] = []

        def hook(attempt: int) -> None:
            calls.append(attempt)
            if attempt == 0:  # another agent claims a different item between our fetch and our push
                self.ok(b, "claim", "0003", "--agent", "agent-b")

        now = parse_time(T0)
        claim = claimlib.claim_item(a, world.config, "0001", "agent-a", now, "basecommit", before_push=hook)
        self.assertEqual(claim.agent, "agent-a")
        self.assertEqual(calls, [0, 1])
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml", "claims/0003.toml"])
        revs = git(env.remote, "rev-list", "--parents", "refs/heads/adlc/claims").stdout.splitlines()
        self.assertEqual(len(revs), 2)

    def test_claim_loses_when_same_item_taken_during_race(self):
        env = self.make_env()
        a, b = env.clone("a"), env.clone("b")
        world = load_world(a)

        def hook(attempt: int) -> None:
            if attempt == 0:
                self.ok(b, "claim", "0001", "--agent", "agent-b")

        with self.assertRaises(AdlcError) as cm:
            claimlib.claim_item(a, world.config, "0001", "agent-a", parse_time(T0), "base", before_push=hook)
        self.assertEqual(cm.exception.code, 3)

    def test_claim_gives_up_after_retries(self):
        env = self.make_env()
        a, b = env.clone("a"), env.clone("b")
        world = load_world(a)
        moves = []

        def hook(attempt: int) -> None:  # the ref moves before every push; use unique ids via re-claim
            item = f"9{len(moves):03d}"
            moves.append(item)
            write_item(b, {"id": item, "owns": ["z/**"]})
            self.ok(b, "claim", item, "--agent", "b")

        with self.assertRaises(AdlcError) as cm:
            claimlib.claim_item(a, world.config, "0001", "agent-a", parse_time(T0), "base", before_push=hook)
        self.assertEqual(cm.exception.code, 4)
        self.assertEqual(len(moves), claimlib.MAX_RETRIES + 1)

    def test_claim_works_with_sha256_repositories(self):
        probe = subprocess.run(["git", "init", "-q", "--object-format=sha256", str(self.tmp / "probe")],
                               capture_output=True)
        if probe.returncode != 0:
            self.skipTest("this git cannot create sha256 repositories")
        env = self.make_env(fmt="sha256")
        a, b = env.clone("a"), env.clone("b")
        self.assertEqual(git(a, "rev-parse", "--show-object-format").stdout.strip(), "sha256")
        self.ok(a, "claim", "0001", "--agent", "agent-a")
        self.assertEqual(self.adlc(b, "claim", "0001", "--agent", "agent-b").returncode, 3)
        claim = tomllib.loads(git(env.remote, "show", "refs/heads/adlc/claims:claims/0001.toml").stdout)
        self.assertEqual(len(claim["base"]), 64)

    def test_heartbeat_release_reap_holder_rules(self):
        env = self.make_env()
        a, b = env.clone("a"), env.clone("b")
        self.ok(a, "claim", "0001", "--agent", "a", "--now", T0)
        # only the holder may heartbeat
        p = self.adlc(b, "heartbeat", "0001", "--agent", "b", "--now", at(1))
        self.assertEqual(p.returncode, 3)
        p = self.ok(a, "heartbeat", "0001", "--agent", "a", "--now", at(1))
        self.assertEqual(tomllib.loads(p.stdout)["expires_at"], at(5))
        self.assertEqual(tomllib.loads(p.stdout)["claimed_at"], T0)
        self.assertEqual(self.adlc(a, "heartbeat", "0003", "--agent", "a", "--now", at(1)).returncode, 3)
        # only the holder may release, unless forced
        self.assertEqual(self.adlc(b, "release", "0001", "--agent", "b").returncode, 3)
        self.assertEqual(self.claims_on_remote(env), ["claims/0001.toml"])
        self.ok(b, "release", "0001", "--agent", "b", "--force")
        self.assertEqual(self.claims_on_remote(env), [])
        self.assertEqual(self.adlc(a, "release", "0001", "--agent", "a").returncode, 3)  # nothing to release
        self.ok(a, "claim", "0001", "--agent", "a", "--now", T0)
        self.ok(a, "release", "0001", "--agent", "a")
        # reap removes only expired claims; an expired claim may also be replaced
        self.ok(a, "claim", "0003", "--agent", "a", "--now", T0)          # expires at T0+4h
        self.ok(a, "claim", "0004", "--agent", "a", "--now", at(3))       # expires at T0+7h
        self.assertIn("nothing to reap", self.ok(b, "reap", "--now", at(2)).stdout)
        out = self.ok(b, "reap", "--now", at(5)).stdout
        self.assertIn("reaped 0003", out)
        self.assertNotIn("0004", out)
        self.assertEqual(self.claims_on_remote(env), ["claims/0004.toml"])
        self.assertEqual(self.adlc(b, "claim", "0004", "--agent", "b", "--now", at(6)).returncode, 3)
        self.ok(b, "claim", "0004", "--agent", "b", "--now", at(8))        # expired, replaced
        self.assertEqual(tomllib.loads(git(env.remote, "show", "refs/heads/adlc/claims:claims/0004.toml").stdout)["agent"], "b")
        # an expired claim shows as ready again
        rows = json.loads(self.ok(a, "list", "--json", "--now", at(20)).stdout)
        self.assertEqual({r["id"]: r["status"] for r in rows}["0004"], "ready")


class LaneTests(GitTestCase):
    def test_glob_semantics(self):
        self.assertTrue(glob_match("crates/x/**", "crates/x/a/b/c.rs"))
        self.assertTrue(glob_match("crates/x/**", "crates/x/a.rs"))
        self.assertFalse(glob_match("crates/x/**", "crates/x"))
        self.assertFalse(glob_match("crates/x/**", "crates/xy/a.rs"))
        self.assertTrue(glob_match("**/a.rs", "a.rs"))
        self.assertTrue(glob_match("**/a.rs", "p/q/a.rs"))
        self.assertTrue(glob_match("a/**/b.rs", "a/b.rs"))
        self.assertTrue(glob_match("a/**/b.rs", "a/x/y/b.rs"))
        self.assertTrue(glob_match("docs/*.md", "docs/a.md"))
        self.assertFalse(glob_match("docs/*.md", "docs/sub/a.md"))
        self.assertTrue(glob_match("tests/ingest_*.rs", "tests/ingest_one.rs"))
        self.assertFalse(glob_match("tests/ingest_*.rs", "tests/ingest_/x.rs"))
        self.assertTrue(glob_match("a?c", "abc"))
        self.assertFalse(glob_match("a?c", "a/c"))
        self.assertTrue(glob_match("a.b", "a.b"))
        self.assertFalse(glob_match("a.b", "axb"))
        for bad in ("", "/x", "a/", "a//b", "a/**b", "a/[x]", "../x", "a/./b"):
            self.assertIsNotNone(glob_problem(bad), bad)
        for good in ("a/**", "**/x", "a/*.rs", "Cargo.lock", "a/b?"):
            self.assertIsNone(glob_problem(good), good)

    def test_lane_globs_untracked_deleted_renamed_and_shared_paths(self):
        env = self.make_env(items=[
            {"id": "0001", "owns": ["src/a/**", "docs/*.md"]},
            {"id": "0002", "owns": ["src/z/**"]}])
        repo = env.clone("w")
        for f in ("src/a/keep.rs", "src/a/old.rs", "src/c/gone.rs", "src/c/r.rs", "src/c/staged_old.rs"):
            write_file(repo, f)
        git(repo, "add", "-A")
        git(repo, "commit", "-q", "-m", "base files")
        base = git(repo, "rev-parse", "HEAD").stdout.strip()
        # in-lane: modified tracked, untracked deep file, shared path, own done record, deleted file
        write_file(repo, "src/a/keep.rs", "changed\n")
        write_file(repo, "src/a/deep/n/new.rs")
        write_file(repo, "Cargo.lock", "newer lock\n")
        write_file(repo, "work/done/0001.toml", DONE.format(id="0001"))
        (repo / "src/a/old.rs").unlink()
        # outside: untracked, deleted tracked, rename into the lane (old path is outside),
        # rename out of the lane (new path is outside), staged rename, * not crossing /
        write_file(repo, "src/b/x.rs")
        (repo / "src/c/gone.rs").unlink()
        (repo / "src/c/r.rs").rename(repo / "src/a/r.rs")
        git(repo, "mv", "src/c/staged_old.rs", "src/a/staged_new.rs")
        write_file(repo, "docs/sub/deep.md")
        write_file(repo, "docs/ok.md")
        write_file(repo, "work/done/0002.toml", DONE.format(id="0002"))
        p = self.adlc(repo, "lane", "0001", "--base", base)
        self.assertEqual(p.returncode, 1, p.stdout + p.stderr)
        outside = {line.split("outside lane: ")[1] for line in p.stdout.splitlines() if "outside lane: " in line}
        self.assertEqual(outside, {"src/b/x.rs", "src/c/gone.rs", "src/c/r.rs", "src/c/staged_old.rs",
                                   "docs/sub/deep.md", "work/done/0002.toml"})
        for good in ("src/a/keep.rs", "src/a/deep/n/new.rs", "Cargo.lock", "work/done/0001.toml",
                     "src/a/old.rs", "src/a/r.rs", "src/a/staged_new.rs", "docs/ok.md"):
            self.assertIn(f"ok      {good}", p.stdout)
        # both ends of a rename are reported as changes
        self.assertIn("src/c/r.rs", p.stdout)
        self.assertIn("src/a/r.rs", p.stdout)
        # a clean lane passes (item 0002 owns src/z only; nothing of its own changed -> still outside files)
        clean = env.clone("clean")
        write_file(clean, "src/a/fine.rs")
        write_file(clean, "Cargo.lock", "x\n")
        self.ok(clean, "lane", "0001", "--base", "HEAD")
        self.assertEqual(self.adlc(clean, "lane", "0002", "--base", "HEAD").returncode, 1)
        # works from a subdirectory
        (clean / "src").mkdir(exist_ok=True)
        self.ok(clean / "src", "lane", "0001", "--base", "HEAD")

    def test_lane_defaults_to_the_claims_base(self):
        env = self.make_env()
        repo = env.clone("w")
        self.ok(repo, "claim", "0001", "--agent", "a")
        write_file(repo, "src/b/oops.rs")
        git(repo, "add", "-A")
        git(repo, "commit", "-q", "-m", "work")  # committed work still counts against the claim base
        write_file(repo, "src/a/fine.rs")
        p = self.adlc(repo, "lane", "0001")
        self.assertEqual(p.returncode, 1)
        self.assertIn("outside lane: src/b/oops.rs", p.stdout)
        self.assertNotIn("outside lane: src/a/fine.rs", p.stdout)
        # without a claim it falls back to the merge-base with the default branch
        other = env.clone("other")
        write_file(other, "src/b/oops2.rs")
        p = self.adlc(other, "lane", "0001")
        self.assertEqual(p.returncode, 1)
        self.assertIn("outside lane: src/b/oops2.rs", p.stdout)


class VerifyTests(GitTestCase):
    def fake_cargo(self, fail: str | None) -> dict[str, str]:
        bin_dir = self.tmp / "bin"
        bin_dir.mkdir(exist_ok=True)
        script = bin_dir / "cargo"
        script.write_text(
            '#!/bin/sh\nif [ "$1" = "test" ]; then echo "test result: ok. 5 passed; 0 failed"; fi\n'
            f'if [ "$1" = "{fail or "-"}" ]; then echo "boom" >&2; exit 1; fi\nexit 0\n')
        script.chmod(script.stat().st_mode | stat.S_IEXEC)
        return {"PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}"}

    def test_verify_runs_lane_then_cargo(self):
        env = self.make_env(items=[{"id": "0001", "owns": ["src/a/**"], "crates": ["ko-a", "ko-b"]}])
        repo = env.clone("w")
        write_file(repo, "src/a/f.rs")
        p = self.ok(repo, "verify", "0001", "--base", "HEAD", extra_env=self.fake_cargo(None))
        self.assertIn("10 tests passed across 2 crate(s)", p.stdout)
        p = self.adlc(repo, "verify", "0001", "--base", "HEAD", extra_env=self.fake_cargo("clippy"))
        self.assertEqual(p.returncode, 1)
        self.assertIn("FAIL  ko-a clippy", p.stdout)
        write_file(repo, "src/out/f.rs")
        p = self.adlc(repo, "verify", "0001", "--base", "HEAD", extra_env=self.fake_cargo(None))
        self.assertEqual(p.returncode, 1)
        self.assertNotIn("tests passed", p.stdout)  # lane failure stops before cargo
        p = self.adlc(repo, "verify", "0001", "--base", "HEAD", "--no-cargo")
        self.assertEqual(p.returncode, 1)
        (repo / "src/out/f.rs").unlink()
        self.assertIn("cargo skipped", self.ok(repo, "verify", "0001", "--base", "HEAD", "--no-cargo").stdout)


class BriefTests(GitTestCase):
    def test_brief_is_deterministic_and_has_no_env(self):
        env = self.make_env(items=[{"id": "0001", "owns": ["src/a/**", "docs/x.md"], "crates": ["ko-a"],
                                    "deps": []}])
        repo = env.clone("w")
        secret = "hunter2-very-secret-value"
        os.environ["ADLC_TEST_SECRET"] = secret
        os.environ["ANTHROPIC_API_KEY"] = secret
        self.addCleanup(os.environ.pop, "ADLC_TEST_SECRET", None)
        self.addCleanup(os.environ.pop, "ANTHROPIC_API_KEY", None)
        first = self.ok(repo, "brief", "0001").stdout
        (repo / "sub").mkdir()
        second = self.ok(repo / "sub", "brief", "0001").stdout
        self.assertEqual(first, second)
        self.assertNotIn(secret, first)
        self.assertNotIn(str(repo), first)
        self.assertNotIn(str(Path.home()), first)
        for needle in ("AGENTS.md", "docs/specs/0001-x.md", "  - src/a/**", "  - docs/x.md", "  - Cargo.lock",
                       "scripts/adlc lane 0001", "cargo clippy -p ko-a --all-targets -- -D warnings",
                       "cargo test -p ko-a", "Final report format"):
            self.assertIn(needle, first)
        self.assertEqual(self.adlc(repo, "brief", "9999").returncode, 2)


class LandTests(GitTestCase):
    def test_land_writes_done_and_releases_claim(self):
        env = self.make_env()
        repo = env.clone("w")
        other = env.clone("o")
        head_before = git(repo, "rev-parse", "HEAD").stdout.strip()
        self.ok(repo, "claim", "0001", "--agent", "agent-a")
        self.ok(other, "claim", "0003", "--agent", "agent-b")
        self.assertEqual(self.adlc(repo, "land", "0003", "--commit", "HEAD", "--agent", "agent-a").returncode, 3)
        self.assertFalse((repo / "work/done/0003.toml").exists())
        self.assertEqual(self.adlc(repo, "land", "0001", "--commit", "deadbeefdeadbeef", "--agent", "agent-a").returncode, 2)
        p = self.ok(repo, "land", "0001", "--commit", head_before[:10], "--agent", "agent-a", "--tests", "7",
                    "--notes", 'it "works"\nmostly', "--now", T0)
        self.assertIn("released claim", p.stdout)
        rec = tomllib.loads((repo / "work/done/0001.toml").read_text())
        self.assertEqual(rec, {"id": "0001", "commit": head_before[:10], "landed_at": T0, "agent": "agent-a",
                               "tests_passed": 7, "notes": 'it "works"\nmostly'})
        self.assertEqual(self.claims_on_remote(env), ["claims/0003.toml"])  # 0001 released, 0003 kept
        # nothing was committed or staged
        self.assertEqual(git(repo, "rev-parse", "HEAD").stdout.strip(), head_before)
        self.assertEqual(git(repo, "status", "--porcelain").stdout.strip(), "?? work/done/")
        rows = {r["id"]: r for r in json.loads(self.ok(repo, "list", "--json", "--offline").stdout)}
        self.assertEqual(rows["0001"]["status"], "landed")
        self.assertEqual(rows["0001"]["commit"], head_before[:10])
        self.assertEqual(rows["0002"]["status"], "ready")  # dependency landed
        self.assertEqual(self.adlc(repo, "land", "0001", "--commit", "HEAD", "--agent", "agent-a").returncode, 3)
        # the done record passes doctor
        self.ok(repo, "doctor")


class LedgerTests(GitTestCase):
    LEDGER = ("# Build ledger\n\nintro text\n\n## Waves\n\n| w |\n|---|\n| 0 |\n\n## Specs\n\n"
              "<!-- adlc:begin -->\nstale\n<!-- adlc:end -->\n\n## Log\n\n- 2026-12-02 - entry | with pipe\n")

    def test_ledger_generation_and_check(self):
        env = self.make_env(ledger=self.LEDGER)
        repo = env.clone("w")
        path = repo / "docs/LEDGER.md"
        self.assertEqual(self.adlc(repo, "ledger", "--check").returncode, 1)
        self.ok(repo, "ledger")
        text = path.read_text()
        head, rest = self.LEDGER.split("<!-- adlc:begin -->")
        tail = rest.split("<!-- adlc:end -->")[1]
        self.assertTrue(text.startswith(head) and text.endswith(tail))  # hand-written parts untouched
        self.assertIn("| ID | Title | Wave | Kind | Harness | Status | Commit |", text)
        self.assertIn("| 0001 | Item 0001 | 1 | code | h | ready |  |", text)
        self.assertIn("| 0002 | Item 0002 | 1 | code | h | blocked |  |", text)
        self.assertNotIn("stale", text)
        self.ok(repo, "ledger", "--check")
        before = path.read_text()
        self.ok(repo, "ledger")
        self.assertEqual(path.read_text(), before)  # idempotent
        # a landing changes the generated block only
        self.ok(repo, "land", "0001", "--commit", "HEAD", "--agent", "a", "--now", T0)
        self.assertEqual(self.adlc(repo, "ledger", "--check").returncode, 1)
        self.ok(repo, "ledger")
        new = path.read_text()
        self.assertIn("| landed | " + git(repo, "rev-parse", "HEAD").stdout.strip() + " |", new)
        self.assertIn("| 0002 | Item 0002 | 1 | code | h | ready |  |", new)
        self.assertTrue(new.startswith(head) and new.endswith(tail))
        # a title with a pipe is escaped; claims never appear in the generated table
        item = (repo / "work/items/0003.toml")
        item.write_text(item.read_text().replace('title = "Item 0003"', 'title = "A | B"'))
        self.ok(repo, "claim", "0003", "--agent", "a")
        self.ok(repo, "ledger")
        self.assertIn("| 0003 | A \\| B | 1 | code | h | ready |  |", path.read_text())
        # markers missing is an error, not a silent rewrite
        path.write_text("# no markers\n")
        p = self.adlc(repo, "ledger")
        self.assertEqual(p.returncode, 1)
        self.assertIn("adlc:begin", p.stderr)
        self.assertEqual(path.read_text(), "# no markers\n")


class TomlTests(unittest.TestCase):
    def test_roundtrip(self):
        data = {"id": "0001", "n": 3, "flag": True, "text": 'q"uote\\ back\nnl\ttab\x01',
                "list": ["a", "b"], "long": [f"crates/some/long/path/{i}/**" for i in range(8)], "empty": [],
                "harness": {"a": {"command": "c", "model_tier": "t"}, "b": {"command": "d"}}}
        self.assertEqual(tomllib.loads(tomlw.dumps(data)), data)


if __name__ == "__main__":
    unittest.main()
