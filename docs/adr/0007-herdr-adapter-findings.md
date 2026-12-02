# ADR 0007: Herdr adapter findings (verified against a real Herdr)

- **Status:** accepted 2026-12-02 (a record of facts, spec 0028)
- **Date:** 2026-12-02

## Context

Spec 0025's runner talks to Herdr through `scripts/adlc_runner/herdr.py`, written from public
documentation. This record replaces those guesses with what a real Herdr did when run here.

## What was tested

- **Binary:** Herdr 0.9.5, protocol 22, release `v0.9.5` `herdr-linux-x86_64` (static-pie ELF, 30,285,672
  bytes), SHA-256 `14d9e8bc8b4a9e0118d77c32266f76d461f09b40342eb23752960bd89f59929d`, which equals the
  value in the release manifest `https://herdr.dev/latest.json`. The tag `v0.9.5` is commit
  `2ecf19a92fc3a7fff75b6ce3655ef04f4625ec01` (annotated tag object `7573e821...`).
- **Source:** `github.com/herdrdev/herdr` was cloned (depth 1, commit `e8d7d9705a7a`, 2026-11-20, a later
  commit whose `Cargo.toml` still says 0.9.5) and used only to read the documentation (`docs/next`,
  `skills/herdr/SKILL.md`) and a few source files. The documentation is from that later commit; every
  behaviour recorded below as verified was observed on the 0.9.5 release binary.
- **Why not built from source:** `cargo build --release` fetched the crates and then failed in the
  `ghostty-vt` build script: it needs Zig 0.16.0 and no `zig` is installed. Fetching and running a Zig
  toolchain tarball was not done (it was outside what this task was cleared to download), so the
  official release binary was used instead, after reading `https://herdr.dev/install.sh` (SHA-256
  `bf83668c944cff30b3365eee5a4fe15ff61a4b749ab0c73b98e7a203f70893dd`). The installer was **not run**; its
  three steps (fetch the manifest, download the named binary, check its SHA-256) were done by hand.
  `rust-toolchain.toml` in the clone pinned 1.96.1, which rustup installed beside the default; the
  default toolchain (`stable`) was unchanged.
- **Where it ran:** a Linux container with no terminal, as root. A headless server started with
  `herdr server` under `setsid`, in an isolated `HOME`, `XDG_CONFIG_HOME`, `XDG_RUNTIME_DIR`,
  `HERDR_CONFIG_PATH` and `HERDR_SESSION`. Unix socket paths are limited to about 100 bytes, so the root
  has to be short (a long scratch path failed with "local socket name length exceeds capacity of sun_path").
  Stop it with `herdr server stop`; no `herdr` process was left running. The server fetched agent
  detection manifests from the network into its own `HOME` on its own.
- **Agents:** none. The "agents" were `scripts/tests/test_herdr_real.py`'s shell scripts, and a script
  named `claude` that only prints `? for shortcuts` and echoes its input.

## The five methods, as verified

All control commands print one compact JSON object, `{"id":"cli:<group>:<verb>","result":{...}}`, and
exit 0. Errors are `{"error":{"code":...,"message":...},"id":...}` with exit 1, on stderr, except
`server_not_running`, which went to stdout. Syntax errors exit 2 with plain text. Ids: workspace
`w1`, pane `w1:p1`; closed ids are not reused.

| Method | Real call | Real output |
|---|---|---|
| `create_workspace(cwd, label)` | `herdr workspace create --cwd <dir> --label <text> --no-focus` | `{"id":"cli:workspace:create","result":{"root_pane":{"agent_status":"unknown","cwd":"<dir>","pane_id":"w1:p1",...},"tab":{...,"tab_id":"w1:t1"},"type":"workspace_created","workspace":{"label":"0028 test","pane_count":1,"workspace_id":"w1",...}}}` -> `result.workspace.workspace_id` |
| `start_agent(ws, command, prompt_file)` | `herdr pane list --workspace w1` (root pane = `panes[0].pane_id`); `herdr pane run w1:p1 <command>`; poll `herdr pane get w1:p1` until an agent is present; then the prompt call below | `pane run` prints nothing, exit 0. `pane get`: `{"id":"cli:pane:get","result":{"pane":{"agent":"demo","agent_status":"idle","cwd":...,"pane_id":"w1:p1",...},"type":"pane_info"}}` |
| `status(pane)` | `herdr pane get <pane>` | `result.pane.agent_status` in `idle, done, working, blocked, unknown`, plus `agent` when an agent is present. A missing pane: `{"error":{"code":"pane_not_found","message":"pane w9:p9 not found"},"id":"cli:pane:get"}`, exit 1 |
| `prompt(pane, text)` | `herdr agent prompt <pane> <text>`; for a program Herdr does not recognise as an agent, `herdr pane run <pane> <text>` | `{"id":"cli:agent:prompt","result":{"agent":{"agent":"claude","agent_status":"idle",...},"type":"agent_prompted"}}`; not recognised: `{"error":{"code":"agent_not_ready","message":"agent w1:p1 is not an active named agent"},...}`; blocked: code `agent_blocked` |
| `read(pane, lines)` | `herdr pane read <pane> --source recent-unwrapped --lines <n>` | plain UTF-8 text, ANSI stripped, **the final newline removed** (`start: brief.md\nready`) |

`agent start <name> --kind <kind> --pane <id>` exists but only for the 24 listed kinds (`claude`,
`codex`, ...), needs a name matching `[a-z][a-z0-9_-]{0,31}`, and a shell pane at its prompt. The
adapter uses `pane run` instead because a profile's `command` is an arbitrary string, and Herdr
detects a recognised agent that was started by hand. `agent prompt` and `agent send-keys` work on a pane
id for a recognised agent, with no name needed. `agent wait <pane> --until idle` also exists
and was not needed (the runner already polls). `pane run` accepts text beginning with `-`; `agent prompt`
does not (`unknown option`) and has no `--` form, so the adapter prefixes one space.

## How pane status works

- `agent_status` is `unknown` and there is **no `agent` field** for a bare shell and for any program that
  Herdr does not recognise and that does not report. A plain script run with `pane run` stayed `unknown`
  with no agent for its whole run and after it exited. `herdr agent list` lists only panes with an agent.
- **Recognised agents.** A program named `claude` was detected as agent `claude` within about a second
  (`pane get` -> `"agent":"claude"`), reported `unknown` for about three seconds, then `idle` through
  Herdr's default idle fallback (`herdr agent explain` -> `default_known_agent_idle_fallback`). Real
  detection (working, blocked) comes from per-agent screen manifests that this stand-in cannot trigger;
  `working` and `blocked` for a real Claude Code were **not** observed.
- **Self-reporting (works for anything).** The pane's environment has `HERDR_ENV=1`, `HERDR_PANE_ID`,
  `HERDR_BIN_PATH` and `HERDR_SOCKET_PATH`. The program calls
  `"$HERDR_BIN_PATH" pane report-agent "$HERDR_PANE_ID" --source <id> --agent <label> --state working|idle|blocked --seq <n>`
  whenever its state changes (`--seq` must increase; a timestamp works). The pane then shows
  `"agent":"<label>"` and the reported status, `herdr agent list` shows it, and `agent wait` works on it.
  `pane release-agent` ends it. Observed: `working` while handling a line, `blocked` while waiting for
  approval, `idle` at the prompt, and back to no agent after release. This is the documented "add
  Herdr support to your agent" protocol; the "OSC 7501" status protocol in the earlier notes was not found
  in the documentation or the source, and the reporting CLI above is what exists.
- **What the runner needs.** The runner's `idle` means "the agent finished its turn and is waiting". It
  needs (a) a recognised agent CLI, or a wrapper that reports state, and (b) a harness that stays
  alive at its prompt between turns. A harness that exits (for example `claude -p`) leaves a shell:
  no agent, status `unknown`, which the adapter raises as an error ("pane has no agent") so the item
  is left for a human instead of being verified.
- `done` is idle that nobody has looked at yet; the adapter reports both as `idle`. `unknown` with an
  agent present is mapped to `working` (Herdr is unsure, not finished).
- `agent prompt` is refused for a blocked agent (`agent_blocked`); the runner never prompts a blocked
  pane, and approvals are answered by a human in the pane (`pane run <pane> yes` worked from the CLI).
  `agent prompt --wait` needs an observed `working` or `blocked` within 5 s or fails with
  `agent_prompt_stalled`; the adapter does not use `--wait`.

## Server and panes

- A headless container can run the server: `herdr server` needs no pseudo-terminal, prints its socket
  paths, and serves the CLI. The CLI does **not** start one: with none running every command fails with
  `server_not_running`. Something must supervise `herdr server` (`adlc/host/adlc-herdr.service`).
- Panes (and the agents in them) are children of the server. `herdr server stop` ended them. A new
  `herdr server` restored the workspaces, tabs and panes (same ids, same cwd) as **fresh shells**: the
  harness process and its agent identity were gone and the pane read `unknown`, no agent. (Optional
  `pane_history` and native session resume for some agents are documented, not tested.)
- The server's environment, not the runner's, is what the panes inherit. `HOME` and `PATH` for the
  harness come from `adlc-herdr.service`.
- Closing a workspace removes its panes; `pane get` then answers `pane_not_found`, which the adapter
  reports as `gone`.

## Changes made

`herdr.py` now uses the commands above; `HerdrError` gained a `code`; the `Herdr` constructor gained
`start_timeout`, `poll`, `sleep` and `monotonic` (for tests). `start_agent` waits for an agent to appear
(90 s default) and fails with a clear error for a harness that is not recognised and does not report, or
that is blocked at startup. The brief is **announced by path** ("Your task is described in the file
.../brief.md ...") rather than pasted. Prompt text is now an argv argument, visible to other processes of
the same user on the host (Herdr has no stdin form); the runner sends only redacted verify output and
fixed text. `fake_herdr` reproduces the real shapes. The runner (`runner.py`) needed no change.

## Not verified here

SSH remotes and `herdr machine add`; the desktop and mobile apps; Tailscale; any real agent CLI (Claude
Code's working and blocked detection, login and update screens, how it takes a pasted prompt); running
the two systemd units; Herdr under a user with no login shell; a very long prompt through `pane run`
(the documented macOS limit does not apply on Linux but was not tested); the `done` state; `--machine`
forwarding; Windows and macOS; the effect of the runner and server using different `HERDR_SESSION`
values (use the default session on hosts).

## Consequences for `docs/ADLC.md` (not edited here)

1. Section 5/6 (runner): say the harness is started with `pane run` in the workspace's root pane and
   the brief is announced by file path, not "prompted with `adlc brief`".
2. Add a Herdr server service: the host runs `herdr server` under systemd (`adlc-herdr.service`) and
   the runner requires it; restarting it kills the agents (layout returns as plain shells).
3. State the harness requirement: a recognised agent CLI or a state-reporting wrapper
   (`pane report-agent`), kept alive between turns. One-shot commands are not supported.
4. Replace "status working/blocked/idle ... from output patterns or OSC 7501" with the real model:
   process-name and screen detection for known agents, `pane report-agent` for others, `unknown`
   otherwise; the runner treats a pane with no agent as needing a human.
5. `herdr machine add <host>` is SSH-based and talks to a running remote server; it can offer to
   install or replace Herdr on the remote (replacement stops its panes). Mark the Herdr app and
   machine steps as untested.
6. The installer (`herdr.dev/install.sh`) installs the latest release to `~/.local/bin/herdr` from a
   mutable manifest; a pinned installer hash does not pin the binary. Pin a version by installing
   from the release URL and checking the SHA-256 in `latest.json`, if that matters.
7. ADR 0005's description of Herdr ("panes report working, blocked, idle" and "OSC 7501") should
   point here.
