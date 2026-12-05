# ADLC agent host: admin runbook

Spec 0025, design in `docs/ADLC.md` sections 5 and 6 and `docs/adr/0005-agent-hosts.md`.

## What has and has not been tested

**Nothing here has run on a real host.** Spec 0028 checked the Herdr side against a real Herdr 0.9.5
(Linux x86_64 release binary) run headless in a container, with local scripts standing in for
agents: the five adapter commands, pane status, the server's behaviour when stopped and restarted
(`scripts/tests/test_herdr_real.py`, `docs/adr/0007-herdr-adapter-findings.md`). The runner itself runs
against throwaway git repositories and a fake `herdr` that copies the real output shapes;
`provision.sh` has only had `bash -n`.

**Still unverified:** Tailscale auth-key handling, the sshd restrictions, both systemd units (the
Herdr server was started by hand), any real agent CLI in a pane (Claude Code's own idle, working
and blocked detection, login screens, update prompts), `herdr machine add` over SSH and the Herdr
desktop and mobile apps attaching over the tailnet. Do the first run on one disposable VM and
expect to fix things; the ADR's "one-host proof" is that run.

**What the harness must be.** A pane only reports `working`, `idle` or `blocked` if Herdr recognises the
program as an agent (Claude Code, Codex and about twenty others, by process name and screen) or the
program reports its own state with `herdr pane report-agent`. A plain script shows `unknown` for its
whole life and the runner will refuse to start it ("no agent was detected"). The harness must also
stay running at its prompt between turns: a one-shot command that exits leaves a bare shell, which
the runner reports as "pane has no agent" and leaves for a human.

## 1. Provision

On a fresh Debian or Ubuntu VM, as root, with your public key already in `/root/.ssh/authorized_keys`:

    export TS_AUTHKEY=...                 # single-use, tagged, from the Tailscale admin console
    export REPO_URL=git@github.com:OWNER/knowledge-ops.git
    export HERDR_INSTALL_SHA256=...       # SHA-256 of the installer you downloaded and read
    ./provision.sh

Optional: `ADLC_USER` (default `agent`), `HERDR_INSTALL_URL`. Get the hash by downloading
`https://herdr.dev/install.sh` yourself and reading it (it is short: it fetches
`https://herdr.dev/latest.json`, downloads the Linux binary named there, checks the SHA-256 listed
there and puts it in `~/.local/bin/herdr`). The pinned hash covers the installer, not the binary,
which is always the latest release; to pin a version, install Herdr by hand and the script skips
this step. The script is idempotent; it
creates the user, installs build tools, Rust (stable, rustfmt, clippy), Tailscale (joined as
`agent-<id>`, Tailscale SSH off), restricts sshd to loopback and the tailnet address with
passwords off, installs Herdr only if the installer hash matches, clones the repository to
`~/work/repo` and installs `adlc-herdr.service` (the Herdr server) and `adlc-runner.service`
**without enabling them**.

Git credentials: give the host a deploy key scoped to this repository that can push `work/*`
branches and the claims ref only (ADR 0005). The runner never pushes the default branch.

## 2. Log in to the harnesses

    ssh agent@<host>.<tailnet>
    claude            # complete the login; repeat for every harness in work/config.toml you want here

Logins stay on this host. Never copy them to an image or another host. Optional restrictions in
`~/.config/adlc/host.toml`:

    profiles = ["claude-code-standard"]   # only these profiles run here
    max_parallel = 2

A profile is available when its `command` (from `work/config.toml`) is on `PATH`.

## 3. Add the host to the Herdr app

On each employee's device: `herdr machine add <host>.<tailnet>` (or via the app). Herdr
reaches the host over plain SSH and talks to the Herdr server running there (`adlc-herdr`), which
must already be up; `machine add` checks the remote install and may offer to install or replace
it, which would stop running panes: decline a replacement while agents are working. Not tested
in spec 0028. Confirm you can see the host's panes. Tailscale ACLs (who may reach which host) are set in the
Tailscale console and are not managed here.

## 4. Start the runner

    cd ~/work/repo && scripts/adlc-runner --dry-run     # prints what it would do, changes nothing
    sudo systemctl enable --now adlc-herdr adlc-runner
    journalctl -u adlc-herdr -u adlc-runner -f

`scripts/adlc-runner --once` processes what is ready now and exits. The claim agent name is
`<hostname>/<item id>`; branches are `work/<id>-<hostname>`; worktrees are `~/work/worktrees/<id>`.
When an item verifies, the runner commits, pushes the branch and prints a compare URL: open the
pull request from it. The claim stays until the lead runs `adlc land` after the merge.

## 5. When a pane needs attention

The runner prints one line: `ATTENTION <id>: pane <pane> (workspace <ws>) in <worktree> needs a
human: <reason>`. Reasons: verification failed twice, the pane was blocked for 15 minutes, the
pane disappeared, the pane has no agent (the harness exited, was never recognised, or the Herdr
server was restarted: a restart brings panes back as plain shells), Herdr returned something
unexpected, or push failed. Attach with the Herdr
app, unblock the agent or finish by hand in the worktree. To hand it back: from the worktree run
`../../repo/scripts/adlc verify <id>`, commit, and push `work/<id>-<hostname>` yourself. The
runner keeps the claim alive for 24 hours after parking, then lets it lapse; to give the item up
earlier run `scripts/adlc release <id> --agent <hostname>/<id>` (or `--force`). A restarted
runner adopts worktrees whose claim it holds and re-attaches to the recorded pane, or starts a
new agent if the pane is gone. Do not restart `adlc-herdr` while agents are working: it kills them.

## 6. Retire a host

1. `sudo systemctl disable --now adlc-runner` (waits up to 5 minutes for running panes).
2. For each worktree still in progress: push or discard it, then `adlc release <id> --agent <hostname>/<id>`.
3. Log out of every harness on the host and remove the user's harness state.
4. Remove the machine from the Herdr app and from the tailnet (Tailscale console), revoke its
   git deploy key, then snapshot or delete the VM.
