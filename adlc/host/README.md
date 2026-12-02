# ADLC agent host: admin runbook

Spec 0025, design in `docs/ADLC.md` sections 5 and 6 and `docs/adr/0005-agent-hosts.md`.

## What has and has not been tested

**Nothing here has run on a real host.** Tested: the runner (`scripts/adlc-runner`) against
throwaway git repositories, a fake `herdr` executable and a fake harness; `provision.sh` only
with `bash -n`. **Unverified:** every Herdr command and output shape the adapter assumes (list
in `scripts/adlc_runner/herdr.py`), the Herdr installer URL and what it does, Tailscale auth-key
handling, the sshd restrictions, the systemd unit, harness behaviour in a Herdr pane (does the
pane report `idle` when the agent stops?), and the Herdr app attaching over the tailnet. Do the
first run on one disposable VM and expect to fix things; the ADR's "one-host proof" is that run.

## 1. Provision

On a fresh Debian or Ubuntu VM, as root, with your public key already in `/root/.ssh/authorized_keys`:

    export TS_AUTHKEY=...                 # single-use, tagged, from the Tailscale admin console
    export REPO_URL=git@github.com:OWNER/knowledge-ops.git
    export HERDR_INSTALL_SHA256=...       # SHA-256 of the installer you downloaded and read
    ./provision.sh

Optional: `ADLC_USER` (default `agent`), `HERDR_INSTALL_URL`. The script is idempotent; it
creates the user, installs build tools, Rust (stable, rustfmt, clippy), Tailscale (joined as
`agent-<id>`, Tailscale SSH off), restricts sshd to loopback and the tailnet address with
passwords off, installs Herdr only if the installer hash matches, clones the repository to
`~/work/repo` and installs `adlc-runner.service` **without enabling it**.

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

On each employee's device: `herdr machine add <host>.<tailnet>` (or via the app). Confirm
you can see the host's panes. Tailscale ACLs (who may reach which host) are set in the
Tailscale console and are not managed here.

## 4. Start the runner

    cd ~/work/repo && scripts/adlc-runner --dry-run     # prints what it would do, changes nothing
    sudo systemctl enable --now adlc-runner
    journalctl -u adlc-runner -f

`scripts/adlc-runner --once` processes what is ready now and exits. The claim agent name is
`<hostname>/<item id>`; branches are `work/<id>-<hostname>`; worktrees are `~/work/worktrees/<id>`.
When an item verifies, the runner commits, pushes the branch and prints a compare URL: open the
pull request from it. The claim stays until the lead runs `adlc land` after the merge.

## 5. When a pane needs attention

The runner prints one line: `ATTENTION <id>: pane <pane> (workspace <ws>) in <worktree> needs a
human: <reason>`. Reasons: verification failed twice, the pane was blocked for 15 minutes, the
pane disappeared, Herdr returned something unexpected, or push failed. Attach with the Herdr
app, unblock the agent or finish by hand in the worktree. To hand it back: from the worktree run
`../../repo/scripts/adlc verify <id>`, commit, and push `work/<id>-<hostname>` yourself. The
runner keeps the claim alive for 24 hours after parking, then lets it lapse; to give the item up
earlier run `scripts/adlc release <id> --agent <hostname>/<id>` (or `--force`). A restarted
runner adopts worktrees whose claim it holds and re-attaches to the recorded pane, or starts a
new agent if the pane is gone.

## 6. Retire a host

1. `sudo systemctl disable --now adlc-runner` (waits up to 5 minutes for running panes).
2. For each worktree still in progress: push or discard it, then `adlc release <id> --agent <hostname>/<id>`.
3. Log out of every harness on the host and remove the user's harness state.
4. Remove the machine from the Herdr app and from the tailnet (Tailscale console), revoke its
   git deploy key, then snapshot or delete the VM.
