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
| Implemented | Agent reports; lease kept alive while working | `scripts/adlc heartbeat <id>` |
| Verified | Only owned files changed; format, lint and tests pass | `scripts/adlc verify <id>` |
| Reviewed | Reviewer agent has no blocking findings | PR review |
| Landed | Human merges; done record written with commit and test count | `scripts/adlc land <id>` |

A claim is a lease. If an agent dies, its claim expires and `scripts/adlc reap` returns the
item to ready. Nothing is lost because unfinished work lives on the agent's branch.

**Status is derived, never stored**: a done record means landed; an unexpired claim means
claimed; landed dependencies mean ready; otherwise blocked. `docs/LEDGER.md`'s table is
generated from these files (`scripts/adlc ledger`).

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
- **Runner loop** (to be specified as 0025): ask `adlc ready`, claim, create the worktree,
  start the item's harness in a Herdr pane with `adlc brief` as the prompt, heartbeat while
  the pane is working, run `adlc verify` when it goes idle, push the branch and open the PR,
  or leave the pane blocked for a human if verification fails twice.

## 6. Admin setup (proposal)

1. Create the host from the provisioning script (installs Tailscale, Herdr, the Rust
   toolchain, a build cache and the harness CLIs; joins the tailnet with a tagged key).
2. SSH in over the tailnet and log in to each harness once. Login state stays on that host;
   it is never copied into images, the repo or other hosts.
3. Define harness profiles in `work/config.toml` (name, command, model tier). Work items
   refer to profiles by name.
4. Add the host to the employee's Herdr app (`herdr machine add <host>`).
5. Start the runner. From here the host works the queue; the employee watches in the app.

## 7. Open decisions for the owner

See `docs/adr/0005-agent-hosts.md`: which provider hosts the machines, one host per employee
versus shared hosts, and how hosts authenticate to the git remote.
