# 0025: ADLC, host side: runner loop and provisioning (scaffold)

- **Wave:** A2 (agent development lifecycle)
- **Kind:** tooling (no Rust crate)
- **Depends on:** 0024
- **Plan reference:** `docs/ADLC.md` sections 5 and 6; `docs/adr/0005-agent-hosts.md` (proposed)

## Goal

What runs on an agent host: a loop that takes ready work from the repo, runs the item's
harness in a Herdr pane inside its own git worktree, verifies the result and pushes a branch
for review; and the script that prepares a fresh Linux machine to be such a host.

**This is a scaffold.** No Herdr server, tailnet or cloud VM exists in the build environment.
Everything that talks to Herdr goes through one adapter with a documented, minimal command
surface, tested here against a fake `herdr` executable. The real Herdr CLI's exact flags and
output are **unverified** and the adapter is the only file that should need changing when
they are checked. Say so at the top of every file you write.

## Files you own

- `scripts/adlc-runner` (executable, Python 3.11+, standard library only)
- `scripts/adlc_runner/**`
- `scripts/tests/test_runner.py`, `scripts/tests/fake_herdr` (test double), and helpers
  under `scripts/tests/` that you add (do not change existing test files)
- `adlc/host/provision.sh`, `adlc/host/README.md`, `adlc/host/adlc-runner.service`
- `work/items/0025.toml` already exists (the lead wrote it); do not edit other `work/**`

Use `scripts/adlc` and `scripts/adlc_lib` as a library and CLI; do not modify them (report
anything you need changed).

## Runner behaviour

`scripts/adlc-runner [--once] [--agent NAME] [--max-parallel N] [--workdir DIR] [--dry-run]`

1. **Loop.** While running: reap nothing itself; ask for ready items (`adlc ready`), skip
   items whose harness profile is not available on this host (see 3), and start up to
   `--max-parallel` (default 1) tasks. `--once` processes what is ready now and exits when
   those tasks finish. Sleep 60 s between polls otherwise. SIGTERM stops taking new work
   and waits for running panes to go idle or 5 minutes, whichever is first.
2. **Agent name** defaults to `<hostname>` and is suffixed per task with the pane id, so a
   claim shows where the work is running.
3. **Harness profiles.** A profile from `work/config.toml` is available on this host if its
   `command` is on `PATH`. A host-local file `~/.config/adlc/host.toml` may restrict the
   host to named profiles (`profiles = ["claude-code-standard"]`) and set `max_parallel`.
4. **Per task:**
   a. `adlc claim <id> --agent <name>`; exit code 3 means someone else has it: move on.
   b. Create a worktree at `<workdir>/<id>` on a new branch `work/<id>-<host>` from the
      default branch's current head (fetch first). If the branch exists remotely, the
      worktree continues from it (resuming unfinished work).
   c. Write the brief (`adlc brief <id>`) to `<worktree>/.adlc/brief.md` (the directory is
      git-ignored by a local exclude, never committed).
   d. Start the harness through the Herdr adapter: a workspace for the worktree, one agent
      pane running the profile's command, prompted with the brief.
   e. While the pane reports `working`: `adlc heartbeat` every 10 minutes.
   f. When the pane reports `idle` (the agent stopped): run `adlc verify <id>` in the
      worktree. On success: commit any uncommitted changes with message
      `<id>: <title>` (the runner commits; workers are told not to), push the branch,
      print the compare URL for opening a pull request, and leave the claim in place (it is
      released by `adlc land` after the merge).
   g. On verify failure: prompt the same pane once with the verify output and the
      instruction to fix it without weakening tests, then wait and verify again. After a
      second failure, or if the pane reports `blocked` for more than 15 minutes, stop
      working that item, leave the pane and worktree for a human, and print one line saying
      which pane needs attention. The claim keeps being heartbeaten for up to 24 hours so
      nobody else takes a half-done item, then lapses.
5. **Never**: push to the default branch, force-push, delete a branch, write credentials
   to disk or logs, or echo the environment. Git authentication is whatever the host has.
6. `--dry-run` prints what it would do for each ready item and changes nothing.
7. All state needed to resume after a restart is derivable: claims (remote), branches
   (remote), worktrees (local). A restarted runner adopts worktrees whose claim it holds.

## Herdr adapter (`scripts/adlc_runner/herdr.py`)

One class, `Herdr`, with exactly these methods, each implemented by invoking the `herdr`
executable (path from `HERDR_BIN`, default `herdr`); the mapping to real Herdr commands is
written from Herdr's public docs and marked unverified in comments:

| Method | Intended Herdr command (unverified) |
|---|---|
| `create_workspace(cwd, label) -> workspace_id` | `herdr workspace create --cwd <cwd> --label <label>` |
| `start_agent(workspace_id, command, prompt_file) -> pane_id` | `herdr agent start ...` |
| `status(pane_id) -> "working" \| "blocked" \| "idle" \| "gone"` | `herdr agent list` / status query |
| `prompt(pane_id, text)` | `herdr agent prompt <pane> ...` |
| `read(pane_id, lines) -> str` | `herdr agent read <pane>` |

Parsing lives only in this file. Any unexpected output raises `HerdrError` with the raw
text, and the runner treats that as "leave it for a human", never as success.

## Provisioning (`adlc/host/provision.sh`)

Idempotent bash for a fresh Debian/Ubuntu machine, run as root, parameterised only by
environment variables documented at the top (`TS_AUTHKEY` read once and never written to
disk or echoed; `ADLC_USER`, default `agent`; `REPO_URL`):

- creates the unprivileged user; installs build essentials, git, Python 3, the Rust
  toolchain for that user (via rustup, pinned to `stable` with rustfmt and clippy);
- installs and starts Tailscale and joins the tailnet with `--ssh` disabled by default
  (plain OpenSSH on the tailnet interface, which is what Herdr documents), hostname
  `agent-<short id>`; sshd listens only on the tailnet interface and loopback, password
  login off;
- installs Herdr (download the installer to a file, print its SHA-256 and require the
  operator to pass the expected value in `HERDR_INSTALL_SHA256`; refuse to run it
  otherwise);
- clones the repository into `/home/<user>/work/repo`, installs
  `adlc/host/adlc-runner.service` as a systemd unit that is **installed but not enabled**;
- prints the remaining manual steps: log in to each harness as the agent user, add the host
  in the Herdr app, then `systemctl enable --now adlc-runner`.

It does not install or log in to any agent harness: that is the admin's interactive step.
Run `shellcheck` if available and `bash -n` in any case.

`adlc/host/README.md`: the admin runbook (provision, log in, add to Herdr app, start
runner, what to do when a pane needs attention, how to retire a host), stating plainly what
has not been tested on a real host.

## Acceptance tests

`python3 -m unittest scripts.tests.test_runner` (throwaway git repos as in 0024's tests; a
`fake_herdr` script that records calls and scripts pane status sequences; a fake harness
command that edits files in the worktree; `cargo` is not invoked: the tests run verify
with a stubbed `adlc verify` or `--no-cargo`):

- `test_dry_run_changes_nothing`
- `test_happy_path_claims_worktree_brief_agent_verify_push`
- `test_skips_items_whose_harness_is_unavailable`
- `test_lost_claim_race_moves_on`
- `test_verify_failure_reprompts_once_then_leaves_for_human`
- `test_blocked_pane_left_for_human_and_claim_kept`
- `test_never_pushes_default_branch` (the pushed ref is always `work/<id>-<host>`)
- `test_resume_adopts_existing_branch_and_worktree`
- `test_herdr_adapter_unexpected_output_is_error`
- `test_no_secret_or_env_in_logs_or_brief`
- `bash -n adlc/host/provision.sh` passes (as a test)

`scripts/check.sh` already discovers tests under `scripts/tests`.

## Out of scope

Creating cloud machines, Tailscale ACLs, opening pull requests through an API, the reviewer
agent, anything requiring a real Herdr server.
