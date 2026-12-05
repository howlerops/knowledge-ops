# Agent development lifecycle (ADLC)

How work in this repository goes from an idea to merged code when the people doing the work
are coding agents running on many machines. Status: the repo side (sections 2 to 4) is
specified in `docs/specs/0024-adlc-work-items.md`; the host side (sections 5 to 7) is a
proposal in `docs/adr/0005-agent-hosts.md` awaiting the owner's decision, and nothing in it
has been run against real infrastructure yet.

## 1. Principles

1. **The repository is the source of truth.** Work items, claims, results and the ledger
   live in git. No queue or database outside the repo decides who does what.
2. **A spec is the unit of work.** One spec, one work item, one branch, one pull request.
   The task is always "make this spec's acceptance tests pass".
3. **Rules are checked by machines, not by instruction.** An agent that edits outside its
   lane, skips verification or lands without a record fails a command, not a code review.
4. **Any harness, chosen per task.** Each work item names a harness profile. Profiles are
   defined by the admin; agents and tasks never carry credentials.
5. **Humans approve; agents do everything else.** A person approves specs and merges. A
   person can attach to any running agent and unblock it.

## 2. Roles

| Role | Who | Does |
|---|---|---|
| Owner / admin | Human | Approves specs, ADRs and merges. Defines harness profiles, sets up hosts and logins. |
| Lead | Agent on the strongest model | Writes specs with acceptance tests, sequences waves, reviews reports, fixes spec mistakes. |
| Worker | Agent on a cheaper model | Claims one ready item, implements it in its lane, verifies, reports honestly. |
| Reviewer | Agent, different from the worker | Checks the PR against the spec, the plan and the ADRs. |

## 3. Lifecycle of a work item

```
 spec written ──> item file ──> ready ──> claimed ──> implemented ──> verified ──> PR
 (lead, PR)       work/items    deps      atomic      in a          adlc verify   review
                                landed    git push    worktree      + lane check  agent
                                                                                    │
                    landed <── done record <── merged <── human approval <──────────┘
                    work/done                  main
```

| Stage | Gate to leave it | Command |
|---|---|---|
| Spec | Human approves the spec PR | `scripts/adlc doctor` |
| Ready | All `depends_on` items are landed | `scripts/adlc ready` |
| Claimed | Claim pushed to the claims ref; exactly one winner | `scripts/adlc claim <id> --agent <name>` |
| Started | Start commit recorded in this working tree (`claim` does it) | `scripts/adlc start <id> --agent <name>` |
| Implemented | Agent reports; lease kept alive while working | `scripts/adlc heartbeat <id>` |
| Verified | Only owned files changed; format, lint and tests pass | `scripts/adlc verify <id>` |
| Reviewed | Reviewer agent has no blocking findings | PR review |
| Landed | Human merges; done record written with commit and test count | `scripts/adlc land <id>` |

A claim is a lease. If an agent dies, its claim expires and `scripts/adlc reap` returns the
item to ready. Nothing is lost because unfinished work lives on the agent's branch.

**Status is derived, never stored**: a done record means landed; an unexpired claim means
claimed; landed dependencies mean ready; otherwise blocked. `docs/LEDGER.md`'s table is
generated from these files (`scripts/adlc ledger`).

**Lanes on a long-lived branch.** `lane` and `verify` compare against the commit an item was
started from. `start` (and `claim`) writes `work/started/<id>.toml` with HEAD at that moment.
That record is local state: it is never committed, and `land` removes it. Without a record,
the base is the claim's base, then the merge-base with the default branch. `--base REF` overrides
both.

**Shared working tree.** Several agents may share one checkout. `lane <id> --owned-only` (or
`--mine <path>...`, which implies it) classifies each changed file:

- in your lane, or a shared path: ok;
- inside the lane of another item that is started or claimed: "other", noted, not a failure;
- in no active item's lane: a failure.

`--mine` paths must be inside your lane, or the check fails. Without `--owned-only` the strict
rule applies and any file outside your lane fails. Start records are never counted as changes.

`verify` also runs the item's optional `verify` list (commands such as
`node apps/ui/tests/run.mjs`) after the cargo steps. Each is reported ok or FAIL. `--no-cargo`
skips only the cargo steps.

`scripts/adlc status` prints one screen: counts by status, what is claimed or started here and
for how long, what is ready, and what is blocked and on which items.

## 4. What a worker is told

`scripts/adlc brief <id>` prints the whole prompt for a work item: the rules in `AGENTS.md`,
the spec path, the paths it owns, the commands that must pass and the report format. The
lead does not hand-write prompts, and every worker on every host gets the same contract.

Lessons from building the first 24 specs this way, now encoded in the lifecycle:

- **Contracts first.** A spec's "Public API" section lets agents on higher layers start
  before lower layers are finished. Additions are free; signature changes need the lead.
- **Disjoint lanes make parallelism safe.** Up to eight agents shared one checkout without
  a merge conflict because each spec lists the files it owns. `adlc lane` now enforces it.
- **End-to-end tests find spec mistakes.** The M1 demo test found a wrong scoping rule that
  every unit test had passed. Each milestone ends with one scenario test over the real API.
- **"Do not weaken the test; report the gap" is the most valuable instruction.** Three real
  defects surfaced because an agent kept a failing assertion and explained it.
- **The lead verifies independently.** Every landing commit followed a re-run of lint and
  tests by the lead, not the worker's word.

## 5. Agent hosts (proposal)

An **agent host** is a persistent Linux machine that an admin sets up once and that then
works through the shared queue unattended.

```
                         git remote (work items, claims ref, branches, PRs)
                               ▲                ▲                 ▲
                               │                │                 │
   ┌───────── tailnet ─────────┼────────────────┼─────────────────┼──────────┐
   │                           │                │                 │          │
   │   agent host A        agent host B     agent host C      ...            │
   │   ┌──────────────┐                                                      │
   │   │ runner loop  │  adlc ready -> claim -> worktree -> start agent      │
   │   │ Herdr server │  one pane per task; status working/blocked/idle      │
   │   │ harness CLIs │  logged in once by the admin; state on local disk    │
   │   │ build cache  │  persists between tasks                              │
   │   └──────────────┘                                                      │
   │        ▲                                                                │
   │        │ SSH over the tailnet                                           │
   │   employee's Herdr app (desktop or phone): watch, read, unblock         │
   └─────────────────────────────────────────────────────────────────────────┘
```

- **Why persistent machines, not per-task containers.** Subscription logins for agent
  harnesses are interactive and their state lives on disk; build caches for this workspace
  are large; and Herdr attaches to a server over SSH. All three want a machine that
  survives between tasks. Small ephemeral container platforms were ruled out on size
  (Cloudflare 4 vCPU / 12 GiB / 20 GB; Daytona and E2B smaller still).
- **One host per employee** by default. The employee's logins, agents and work stay on
  their host; the tailnet ACL lets each person reach only their own host; the admin reaches
  all of them.
- **Isolation between tasks on a host**: one git worktree and one Herdr pane per task.
- **Two services per host**: a Herdr server and the runner, which requires it. Herdr's
  CLI does not start a server, and stopping the server kills its panes and agents (the
  layout returns after a restart as plain shells), so the server is supervised and left
  alone.
- **Runner loop** (specs 0025, 0028): ask `adlc ready`, claim, create the worktree, create a
  Herdr workspace for it, start the item's harness in the workspace's root pane and tell it
  where its brief file is, heartbeat while the pane is working, run `adlc verify` when it
  goes idle, push the branch and print the pull-request link, or leave the pane for a human
  if verification fails twice or the pane stays blocked.
- **What a harness must be** (verified, ADR 0007). Herdr reports a pane as working, blocked
  or idle only when it knows an agent is in it. That means either a CLI Herdr recognises by
  process name and screen (Claude Code, Codex and about twenty others), or a wrapper that
  reports its own state with `herdr pane report-agent`. The harness must stay running at its
  prompt between turns: a one-shot command that exits leaves a bare shell, which the runner
  treats as "needs a human", never as done. A blocked agent cannot be prompted from outside;
  a person answers it in the pane.

## 6. Admin setup

1. Create the host from the provisioning script (installs Tailscale, Herdr, the Rust
   toolchain, a build cache and the harness CLIs; joins the tailnet with a tagged key).
2. SSH in over the tailnet and log in to each harness once. Login state stays on that host;
   it is never copied into images, the repo or other hosts.
3. Define harness profiles in `work/config.toml` (name, command, model tier). Work items
   refer to profiles by name.
4. Add the host to the employee's Herdr app (`herdr machine add <host>`). Untested: it is
   SSH-based, and it can offer to install or replace Herdr on the remote, which would stop
   running panes; decline that on a working host.
5. Enable both services (`systemctl enable --now adlc-herdr adlc-runner`). From here the
   host works the queue; the employee watches in the app.

Pin the Herdr version: the installer reads a mutable "latest" manifest, so the provisioning
script takes the release URL and the binary's SHA-256 rather than trusting the installer.

## 7. Next proof

One real host: provision it, log in to one harness, run the runner on one work item, attach
from the Herdr app over the tailnet. Everything above that is marked untested gets checked
there, and ADR 0007 lists exactly what to look at.
