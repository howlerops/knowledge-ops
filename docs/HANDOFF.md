# Handoff: state of the build and what the next session should do first

Written by the lead on 2026-12-02 for the next session, which will have an Anthropic key.
Read `AGENTS.md`, `docs/PLAN.md`, `docs/ADLC.md` and `docs/LEDGER.md` for the rest.

## First task: evaluate the product's default model

The default model is Claude `claude-fable-5-2` (ADR 0009) and **it has never been run**. No
Anthropic key can be used from the session that built this: the platform never attaches a
saved secret to requests to Anthropic's hosts. Every real-model result so far is on OpenAI
and Z.ai models.

In a session whose environment has `ANTHROPIC_API_KEY` set as an environment variable:

    cargo build -p ko-api --bin ko-server
    python3 evals/bench.py --server-bin target/debug/ko-server --label anthropic \
        --model claude-fable-5-2 --runs 3 -- KO_PROVIDER=anthropic
    python3 evals/compare.py          # rewrites evals/MODELS.md and evals/summary.json

Then read the failures in `evals/MODELS.md`. A check that fails in one run and passes in
another is a weakness to fix, not noise. Before trusting any failure, read its `detail` in the
result file: twice on 2026-12-02 a "model failure" turned out to be a flawed eval question or
a bug in our own rule (see `evals/results/superseded/README.md`).

## What works, and how it was verified

| Area | Verified by |
|---|---|
| Engine (ledger, branches, merge, policy, beliefs, conflicts, packs, ingest, interviews, answering, chat with memory) | `./scripts/check.sh`: 477 Rust tests, three end-to-end demos over HTTP (`m1_demo`, `m2_demo`, `m3_demo`) with a scripted model |
| Real models through the whole pipeline | `evals/`: 33 checks in three scenarios, three runs per model; see `evals/MODELS.md` |
| Persistent storage | `backends/omnigraph`: 23/23 store conformance cases; `restart_keeps_knowledge` |
| Web UI | `node apps/ui/tests/run.mjs` (mock API) and `run-real.mjs` (real server, scripted model); screenshots in `apps/ui/docs/` |
| Real UI + real server + real model in a browser | Done once by hand on 2026-12-02 (`apps/ui/docs/live-flagship-*.png`) |
| Agent lifecycle tooling | `scripts/adlc` (work items, atomic claims, lane checks, ledger), 54 Python tests; Herdr adapter verified against a real Herdr 0.9.5 |

## Not verified: do not describe these as working

- **Claude**, as above.
- **Connectors against live services.** Slack, Notion, Google Drive, Jira and Linear are
  tested only against in-process mocks written from memory of each API. GitHub's request
  shape follows a pinned API version but has not been run live either. Known Jira risks:
  JQL dates are read in the user's time zone; an unbounded first query may be rejected.
- **The agent-host runner on a real host**: no SSH remote, Tailscale, Herdr app, systemd
  unit or real agent CLI has been exercised. `adlc/host/provision.sh` has only been
  syntax-checked.
- **`ko-server-omnigraph` as a process**: built, never launched. Object storage (S3, R2)
  and per-tenant credentials untested; local disk only.
- **Voice**: not built.

## Known gaps (none are hidden behind passing tests)

- **Sign-in is a dev token.** No OIDC, SAML or SCIM. The UI holds the token in memory.
- **Secrets are in memory.** Provider keys entered in Settings are lost on restart; there is
  no production secret store.
- **Model settings are not wired into `ko-server-omnigraph`** (it returns 501 for them).
- **DNS rebinding** on a tenant-supplied model URL is narrowed, not closed (the HTTP client
  resolves again when it connects). Needs a filtering resolver and no redirects in
  `ko-models`.
- **Retrieval is lexical.** No vector search yet; embeddings are a local hash.
- **Merge, diff and search on the Omnigraph backend load whole snapshots.**
- **No erasure** (crypto-shredding is planned, not built); chat delete removes nodes from
  the head only.
- **Memory content rules** have a keyword filter and a prompt; it is deliberately blunt.
- **Unanswered questions go on a tenant-wide agenda** with the asker's wording.
- **`scripts/adlc lane`** compares against the default branch, so on this long-lived branch
  it reports every earlier item as out of lane. Pass `--base <commit>` or merge to `main`.
- **Tenant crash repair**: a crash between registering a tenant and bootstrapping its graph
  leaves it in `Provisioning`; the next start reports an error instead of repairing.
- **UI**: the nsh toolchain was built from source into scratch space in the build session
  (the released CLI could not fetch its web component through that environment's proxy). A
  new session must rebuild it following `docs/adr/0008-ui-build-notes.md` before it can
  change the UI. Three screens (sign-in, open questions, collapsed rail) have had no
  visual review.

## Suggested order after the Claude eval

1. Merge this branch to `main` through a pull request, so lane checks and CI mean something.
2. Real sign-in (OIDC) and cookie sessions; then a persistent secret store.
3. Wire model settings and the file registry's settings into `ko-server-omnigraph`, launch
   it for real, and run the evals against it (they have only run on the in-memory store).
4. One real agent host (ADR 0005, ADR 0007): provision, log in to a harness, run one item.
5. Run each connector against its real service with a read-only token.
6. Vector search behind the existing `search` contract, measured with the evals.

## How this was built

Thirty-eight specs, each implemented by a cheaper worker agent against acceptance tests and
verified by the lead before landing. Four of the lead's own spec decisions were wrong and
were caught by agents, end-to-end tests or real-model runs; each is recorded in
`docs/LEDGER.md`. The lesson that held throughout: nothing was actually known to work until
it ran for real, and every time something first ran for real it found faults that green
tests had missed.
