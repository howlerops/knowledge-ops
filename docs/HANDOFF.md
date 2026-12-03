# Handoff: state of the build and what the next session should do first

Rewritten by the lead on 2026-12-03, after spec 0055; eval figures updated after spec 0058. Read `AGENTS.md`, `docs/PLAN.md`,
`docs/ADLC.md` and `docs/LEDGER.md` for the rest.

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

A full run is 12 scenarios and 163 checks in one tenant; it takes about 7 minutes on a small
model and 22 to 28 on a large one (three runs of a large model fit one two-hour background
task). Copy the server binary out of `target/` first if agents are building.

Then read the failures in `evals/MODELS.md`. A check that fails in one run and passes in
another is a weakness to fix, not noise. Before trusting any failure, read its `detail` in
the result file, and before changing code, capture the model requests: three times a
scripted test passed while real models failed, because the scripted model did not have the
shape of the real one (`evals/results/superseded/README.md`).

## What works, and how it was verified

| Area | Verified by |
|---|---|
| Engine (ledger, branches, merge, policy, beliefs, conflicts, packs, ingest, interviews, answering, chat with memory, uploaded files, erasure, hybrid retrieval) | `./scripts/check.sh`: about 810 Rust tests with scripted models, three end-to-end demos over HTTP |
| Real models through the whole pipeline | `evals/`: 163 checks in 12 scenarios; see `evals/MODELS.md`. On the 0058 build: gpt-6.2-astra 163 of 163 in all three runs, glm-5.4 163, 163, 162, gpt-5.4-mini 156, 162, 163 |
| Persistent storage | `backends/omnigraph`: store conformance cases; `restart_keeps_knowledge` |
| Web UI | `node apps/ui/tests/run.mjs` (87 tests, mock API) and `run-real.mjs` (22 tests, real server, scripted model); screenshots in `apps/ui/docs/` |
| Real UI + real server + real model in a browser | Done once by hand on 2026-12-02 (`apps/ui/docs/live-flagship-*.png`), before most of the current screens existed |
| Agent lifecycle tooling | `scripts/adlc`, 65 Python tests; Herdr adapter verified against a real Herdr 0.9.5 |

## Not verified: do not describe these as working

- **Claude**, as above.
- **Postgres control plane** (`ko-control-pg`: registry, meter, queue, sessions). Its tests
  need `KO_TEST_DATABASE_URL`, which was never set; they have not run against a database.
- **Container images and the Kubernetes manifests** (`deploy/`): never built or applied.
- **OIDC sign-in and SCIM against a real identity provider.** Tested against an in-process
  provider only.
- **Slack surface against Slack.** Signature checks, events and file handling are tested
  with recorded shapes. One bot token serves all tenants.
- **Speech providers through the voice endpoint.** Voice is file upload only (the UI
  framework has no microphone); playback is limited to five seconds.
- **Embeddings provider at scale.** Hybrid retrieval is tested with a deterministic index.
- **Connectors against live services** (Slack, Notion, Google Drive, Jira, Linear, GitHub):
  in-process mocks only.
- **PDF extraction on real-world files**; images and scanned PDFs give no text (no OCR).
- **The agent-host runner on a real host**, and **`ko-server-omnigraph` on object storage**
  (S3, R2): local disk only.

## Known gaps (none are hidden behind passing tests)

- **Open eval faults after 0058** (spec 0059, in progress when this was written; all seen
  on gpt-5.4-mini unless said): a later question made the memory step delete stored
  preferences; the third side of a disagreement was once left out of the conflict; a claim
  from a Spanish reply was once stored in Spanish; on glm-5.4 "Rotterdam" and "Rotterdam
  depot" were both stored as depots. A question asking for a definition is always "not
  answerable from the records", which is safe and blunt.
- **The model rate limiter is shared per provider and model name across the process**, so
  one tenant's burst slows another tenant using the same model. A per-tenant limiter needs
  a change in `ko-worker`. `Retry-After` given as a date (not seconds) is ignored.
- **Erasure is complete through every read path, not in raw storage.** Erased claims read
  `[erased]` in views and diffs at every commit; store history and backups keep the old
  bytes until compaction. The full fix is sealing claim statements under per-source keys.
  The settle marker records that settling was queued, not that it ran.
- **A withdrawn conflict** is stored as `Dismissed` with a `closed_reason` property; the API
  and UI do not yet say "a side was withdrawn". **Pause** is a flag, not a kernel status.
- **File download needs a cookie session**; it does not work with a developer token.
- **A label the uploader is not cleared for hides the file from the uploader.**
- **DNS rebinding** on a tenant-supplied model URL is narrowed, not closed.
- **Merge, diff and search on the Omnigraph backend load whole snapshots.**
- **Memory content rules** are a keyword filter and a prompt; deliberately blunt.
- **`scripts/adlc lane`** compares against the default branch, so on this long-lived branch
  pass `--base <commit>` or `--owned-only`.
- **UI toolchain**: nsh was built from source into scratch space. A new session must
  rebuild it following `docs/adr/0008-ui-build-notes.md` before it can change the UI.
  No drag and drop, no save-file dialog, no microphone.
- **Disk**: build with `CARGO_INCREMENTAL=0`; see the ledger log for what to delete.

## Suggested order

1. The Claude eval above, then whatever spec 0059 left open.
2. Merge this branch to `main` through a pull request, so lane checks and CI mean something.
3. Run the Postgres tests against a real database; build the images; apply `deploy/` to a
   cluster with object storage.
4. One real identity provider, one real Slack workspace, one connector with a read-only
   token.
5. Seal claim statements under per-source keys.
6. One real agent host (ADR 0005, ADR 0007).

## How this was built

Fifty-nine specs, each implemented by a cheaper worker agent against acceptance tests and
verified by the lead before landing. The lesson that held throughout: nothing was known to
work until it ran for real, and every time something first ran for real it found faults
that green tests had missed. The eval history in `evals/results/superseded/README.md` is the
record of that.
