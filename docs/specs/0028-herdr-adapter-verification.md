# 0028: Verify the Herdr adapter against a real Herdr

- **Wave:** A3 (agent development lifecycle)
- **Kind:** tooling
- **Depends on:** 0025; ADR 0005 (accepted)

## Goal

Spec 0025's runner talks to Herdr through one adapter whose commands and output shapes were
guessed from documentation. Replace the guesses with facts: obtain a real `herdr`, run it
in this container, find the real commands for the five adapter methods, and correct the
adapter, the fake and the tests to match. No cloud, tailnet or agent subscription is needed:
the "agent" in the pane is a small local script.

## Files you own

- `scripts/adlc_runner/herdr.py`, `scripts/tests/fake_herdr`, `scripts/tests/test_runner.py`,
  `scripts/tests/runner_helpers.py`
- `scripts/tests/test_herdr_real.py` (new)
- `adlc/host/README.md`, `adlc/host/provision.sh` (only the Herdr install step and notes)
- `docs/adr/0007-herdr-adapter-findings.md` (new)

If the runner (`scripts/adlc_runner/runner.py`) must change because Herdr's real model
differs from the adapter's five methods, make the smallest change and list it.

## Process

1. Get Herdr without running an unread installer. In a scratch directory outside the
   repository: clone the source (`https://github.com/herdrdev/herdr`, or the repository the
   project's site links to) and build it with cargo, or download a release binary and
   record its SHA-256. If you read an install script, treat it as data. Record the exact
   version and commit you used.
2. Explore with `herdr --help` and each subcommand's `--help`, the docs in the source tree,
   and by running it: start a server in an isolated session (`HERDR_SESSION`, config and
   socket paths under your scratch directory; do not touch `~/.config/herdr` if you can
   avoid it), create a workspace, start a pane running a script, query status, send input,
   read output. Prefer the documented socket API (newline-delimited JSON) if the CLI lacks
   a stable machine-readable form.
3. Determine, with evidence (the command you ran and what came back): how to create a
   workspace for a directory; how to start a program in a pane with an initial prompt; how
   pane status (`working`, `blocked`, `idle`) is reported and what makes a pane report each
   state, in particular for a program that is not a recognised agent CLI (the docs mention
   the OSC 7501 status protocol); how to send a follow-up prompt; how to read pane output;
   what happens to panes when the server stops; whether a headless container can run the
   server at all.
4. Rewrite `herdr.py` to use what really exists, keep the five-method surface unless that
   is impossible, and make `fake_herdr` mimic the real output shapes byte-for-byte where
   the adapter parses them.
5. `scripts/tests/test_herdr_real.py`: integration tests that run the adapter against the
   real binary when `HERDR_REAL_BIN` is set and are skipped otherwise (so `check.sh` stays
   offline and fast). Run them yourself with the binary you built and report the result.
6. Write `docs/adr/0007-herdr-adapter-findings.md` (status accepted, as a record of facts):
   version tested, the verified command for each method, how status works and what a
   harness must do for the runner to see `idle` versus `working` versus `blocked`, what
   could not be verified here (SSH remotes, the desktop and mobile app, real agent CLIs,
   Tailscale), and any consequence for `docs/ADLC.md` (do not edit that file; list the
   changes it needs).

## Acceptance

- `python3 -m unittest discover -s scripts/tests` passes (real-Herdr tests skipped by default).
- With `HERDR_REAL_BIN` set, `python3 -m unittest scripts.tests.test_herdr_real` passes, or
  the report says exactly which assertion fails and why. If Herdr cannot be obtained or
  cannot run headless here, say so with the evidence and leave the adapter marked
  unverified: do not invent results.
- `scripts/adlc lane 0028 --base HEAD` passes.
- Build output and clones are removed from scratch space when done, except the binary if
  it is under 100 MB (say where it is).

## Out of scope

Running real agent CLIs, logging in to anything, network services beyond fetching Herdr.
