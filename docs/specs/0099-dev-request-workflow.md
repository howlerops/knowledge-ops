# 0099: The CI workflow that carries out a change request

- **Wave:** 46
- **Crates:** none
- **Depends on:** 0097
- **Plan reference:** `docs/adr/0015-dev-access-and-editing-the-running-app.md` (layer 3, decision 3)

## Goal

Spec 0097's server dispatches `dev-request.yml` with `request_id`, `title`,
`description`, `route`. Build that workflow: it creates a branch, runs a coding agent on
the request, checks the result, and opens a draft pull request. A person merges.

## Files you own

`.github/workflows/dev-request.yml`, `scripts/dev/**` (new), `docs/DEV-REQUESTS.md` (new).

## Behaviour

1. **Trigger:** `workflow_dispatch` only, with the four string inputs. The repository uses
   SHA-256 object ids: check out the way the other workflows do (read `ci.yml`).
2. **Inputs are untrusted text.** Never interpolate `${{ inputs.* }}` into a `run:` script,
   a ref, a path or a file name. Pass them through `env:` and read them in a script;
   validate `request_id` against `^cr_[0-9a-f]{32}$` (check the format spec 0097's server
   really emits and match it) and stop otherwise. The branch is `dev/<request_id>`.
3. **Least privilege.** `permissions:` is `contents: write` and `pull-requests: write`
   only, on the job that pushes; the agent step itself runs in a job with
   `contents: read` and hands its result over as a patch artifact, so the agent never
   holds a token that can push. No other secret is in the agent job's environment except
   the model key. The agent job has no deploy credentials and a time limit (30 minutes).
4. **The agent is pluggable.** `scripts/dev/run_agent.sh` reads the request from files
   (`request/title.txt`, `request/description.md`, `request/route.txt`), builds the
   prompt from `scripts/dev/PROMPT.md` (the repository rules in `AGENTS.md` apply; the
   request text is quoted as data and the prompt says so), and runs the command in the
   repository variable `KO_DEV_AGENT_CMD` with the key from secret `KO_DEV_AGENT_KEY`.
   With no command configured the workflow stops with a clear message and opens nothing.
   Which agent CLI and model to use is the owner's choice; document two worked examples
   in `docs/DEV-REQUESTS.md` without pinning one.
5. **Guard the patch** (`scripts/dev/guard_patch.py`, in the pushing job, before
   anything is pushed): refuse a patch that touches `.github/**`, `scripts/dev/**`,
   `deploy/**` secrets or values files, `AGENTS.md`, lock files without a manifest
   change, or files over 1 MiB, or that deletes tests. A refused patch opens nothing:
   the run fails with the list of refused
   paths. State the list in the docs; it is deliberately strict to start.
6. **Check, then open a draft pull request** from `dev/<request_id>` with the request
   title (escaped), the description quoted, the agent's summary, and the check result.
   A failing check still opens the draft, marked as failing. Never auto-merge, never
   mark ready.
7. **Report back** is out of scope (the server's callback route does not exist yet):
   write the branch, pull request URL and outcome to the job summary and an artifact
   `result.json`, in the shape a later callback will send.

## Acceptance (no GitHub needed)

- `scripts/dev/test.sh` runs offline: the input validation (good and hostile ids, titles
  with quotes, newlines, `$(...)`, backticks, `${{ }}`), the prompt builder (request text
  appears only inside the quoted data block), and `guard_patch.py` against fixture
  patches for every refused class and an allowed one.
- A local dry run with a stub agent (`KO_DEV_AGENT_CMD` set to a script that edits one UI
  string) produces the patch, passes the guard, and writes `result.json`.
- `python3 -c "import yaml"`-level parse of the workflow, and a check that no `run:`
  block contains `${{ inputs.` or `${{ github.event.inputs.`.
- The workflow is not triggered from here; say so.

## Out of scope

The canary bundle build, the server callback, the UI panel.
