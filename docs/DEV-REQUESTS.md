# Dev requests: how a change request becomes a draft pull request

A person with dev access describes a change in the app. The server stores a change request
and dispatches `.github/workflows/dev-request.yml` (spec 0097). The workflow runs a coding
agent on the request, checks the result and opens a **draft** pull request from
`dev/<request id>`. A person reviews and merges. Nothing is merged or marked ready
automatically. Design: `docs/adr/0015-dev-access-and-editing-the-running-app.md`, layer 3.

**Status:** written and tested offline only (`scripts/dev/test.sh`). It has not run on
GitHub. Run it once by hand before relying on it (see "First run").

## What the owner must set up

| Setting | Kind | What |
|---|---|---|
| `KO_DEV_AGENT_CMD` | repository variable | The shell command that runs your coding agent. Without it the run stops with a clear message and opens nothing. |
| `KO_DEV_AGENT_KEY` | repository secret | The key for that agent. Only the agent step sees it. |
| Dispatch token | server setting | The narrow token the server uses (`KO_DEV_DISPATCH_TOKEN`, spec 0097). It can start this workflow and nothing else. |

Which agent CLI and which model to use is your choice; nothing in the repository pins one.

### The agent command contract

`scripts/dev/run_agent.sh` runs `bash -c "$KO_DEV_AGENT_CMD"` with the repository as the
working directory and:

- the prompt on standard input, and also in the file named by `$KO_DEV_PROMPT_FILE`;
- `$KO_DEV_AGENT_KEY` in the environment;
- a time limit (`KO_DEV_AGENT_TIMEOUT`, default 25 minutes; the job limit is 30).

Standard output becomes the summary quoted in the pull request (the key is blanked out of
it). The command edits files in the working tree. It must not commit or push; the workflow
takes the difference from the starting commit. A non-zero exit status stops the run.

### Two worked examples (examples only, not a recommendation)

Check each against the tool's current documentation before use: flags change, and neither
was run from here.

1. A Claude Code style CLI that reads a prompt from standard input:

       npx --yes @anthropic-ai/claude-code -p --permission-mode acceptEdits

   with the key exposed under the name the tool expects. Set the variable to:

       ANTHROPIC_API_KEY="$KO_DEV_AGENT_KEY" npx --yes @anthropic-ai/claude-code -p --permission-mode acceptEdits

   Pin a version in `npx` rather than taking whatever is latest.

2. A Codex style CLI that takes the prompt as an argument:

       OPENAI_API_KEY="$KO_DEV_AGENT_KEY" npx --yes @openai/codex exec --full-auto "$(cat "$KO_DEV_PROMPT_FILE")"

Any command that follows the contract works, including one that calls a script you keep
elsewhere. Do not put a key in the variable's value: variables are visible to the repository.

## The workflow

Trigger: `workflow_dispatch` only, with `request_id`, `title`, `description`, `route`.

| Job | Permissions | Secrets | What it does |
|---|---|---|---|
| `agent` (30 min limit) | `contents: read` | `KO_DEV_AGENT_KEY`, only in the "Run the agent" step | Checks out, validates the request, runs the agent, uploads `changes.patch` and `summary.md`. |
| `check` (120 min) | `contents: read`, `actions: read` | none | Guards the patch, applies it to a fresh checkout, runs `scripts/check.sh`, uploads the outcome. A failing check does not stop the run. |
| `pr` | `contents: write`, `pull-requests: write`, `actions: read` | none | Rebuilds the request from the inputs, guards the patch again, applies it, pushes `dev/<request id>`, opens the draft pull request. No agent runs here. |
| `report` | `contents: read`, `actions: read` | none | Writes the job summary and the `result.json` artifact. Fails the run unless a pull request was opened. |

The agent job holds only a read token and no way to push. `actions: read` is there so
`gh run download` can fetch this run's artifacts; it grants no write. Top-level
`permissions` is empty. Only `actions/upload-artifact@v4` and `dtolnay/rust-toolchain@stable`
are used, the two already used by the other workflows. No dependency cache is used in
`check`: it builds code an agent wrote, and a cache it saved could be restored by a trusted run.

### How the request text is kept as data

The title, description and route were typed by a person. They are hostile text.

- They reach the workflow only as `env:` values of the "Validate the request" steps. No `run:`
  block, ref, path, file name, job name or artifact name contains `inputs.` (a test checks).
- `scripts/dev/prepare_request.py` validates the id and writes the text to files
  (`title.txt`, `description.md`, `route.txt`). Titles and routes become one line; control
  characters are replaced; limits match the server (120, 8000, 512 characters).
- The request id must match `^cr_[A-Za-z0-9_-]{22}$`: `cr_` and 16 random bytes in unpadded
  URL-safe base64, which is what `crates/api/src/dev.rs` emits. (Spec 0099 said 32 hex digits;
  the server does not emit that.) Anything else stops the run, so the branch name
  `dev/<request id>` is always safe.
- `scripts/dev/run_agent.sh` builds the prompt from `scripts/dev/PROMPT.md`. The request is a
  block in which every line starts with `| ` between begin and end lines tagged with a hash
  of the text, and the prompt says the block is data, not instructions. The repository rules in
  `AGENTS.md` apply to the agent.
- The agent step has no request variables in its environment; the validation step has no key.
- The `pr` job rebuilds the request from the inputs; it does not trust files from the agent job.
- The pull request title is plain text on one line. The body quotes the description, the
  agent's summary and the check log inside code fences, so none can mention a person or team
  or write markup. The body is built from files (`scripts/dev/build_pr_body.py`) and given to
  `gh pr create --body-file`.

### What the guard refuses

`scripts/dev/guard_patch.py` runs in `check` and again in `pr`, before anything is pushed.
It reads the patch (`git diff --binary --full-index --no-renames`), and after applying it
looks at the files on disk. A refused patch opens nothing; the run fails and lists the paths.
It is deliberately strict to start. It refuses a patch that:

- touches `.github/**` or `scripts/dev/**`;
- touches `AGENTS.md` or `CLAUDE.md` anywhere;
- touches, under `deploy/`: `.env*` files (except `.env.example`), `values*.yaml` files, or
  anything named like a secret, token, password, credential, key or certificate; or, anywhere,
  an `.env*` file other than `.env.example` or a `.pem`, `.key`, `.p12`, `.pfx`, `.jks` file;
- changes a lock file without its manifest in the same patch (`Cargo.lock` needs a
  `Cargo.toml`; `package-lock.json`, `yarn.lock`, `pnpm-lock.yaml`, `bun.lock` need a
  `package.json` in the same directory; likewise `poetry.lock`, `uv.lock`, `Pipfile.lock`, `go.sum`);
- adds or changes a file over 1 MiB, or is over 8 MiB in all;
- deletes a test file (a path under `tests/`, `test/`, `__tests__/`, `e2e/`, `evals/`, a
  `test_*` file, or a `*_test.*`, `*.test.*`, `*.spec.*` file), or removes more test
  functions from a file than it adds;
- contains a rename or copy, a symbolic link, a submodule, or a file mode change;
- uses a path that is absolute, contains `..`, a `.git` component or `.gitmodules`, or needs quoting;
- cannot be parsed.

## Outcome

The job summary and the `result.json` artifact carry the same fields, in the shape a later
server callback will send:

    { "request_id": "cr_...", "outcome": "opened" | "failed", "branch": "dev/cr_..." | null,
      "pull_request_url": "https://..." | null, "check": "passed" | "failed" | "not_run",
      "reason": null | "invalid_request" | "not_configured" | "agent_failed" | "no_changes"
                | "patch_refused" | "patch_does_not_apply" | "push_failed" | "pull_request_failed",
      "canary_id": null }

A failing check still opens the draft, titled `[check failing] ...` with the log tail in the
body. Reporting back to the server is not built: its callback route does not exist yet.

## Advice for the owner

- Protect the default branch: require a pull request, require the `ci` check, and require a
  review by someone other than the person who made the request. The workflow's token can push
  `dev/*` branches and open pull requests, so keep it from pushing to the default branch.
- Consider a ruleset that limits who can push branches matching `dev/**` to this workflow.
- Do not enable auto-merge for `dev/**` pull requests.
- Add `.github/CODEOWNERS` entries for `.github/`, `scripts/dev/`, `deploy/` and `AGENTS.md`.
  The guard already refuses those paths; CODEOWNERS covers a human edit of them.
- Keep the agent key on a separate account with a spending limit. The agent job runs
  arbitrary code the agent decides to run, with the key and with network access.
- Only people the server marks with dev access can dispatch. Anyone with `actions: write`
  on the repository can also dispatch by hand, with any text.

## First run

1. Set `KO_DEV_AGENT_CMD` and `KO_DEV_AGENT_KEY`.
2. In the Actions tab, run `dev-request` by hand with a made-up id such as
   `cr_` plus 22 letters, and a small harmless request.
3. Check: the draft pull request, the job summary, `result.json`, and that the agent job's
   log shows no secret.

## Tests

`scripts/dev/test.sh` runs offline: id and text validation with hostile input, the prompt
builder, the pull request body, `guard_patch.py` against patches for every refused class and
for allowed ones, static checks of the workflow file, and a full local dry run with a stub
agent in a throwaway repository (patch, guard, apply, push to a local bare remote with a
stub `gh`, `result.json`). It is not part of `scripts/check.sh`; the lead can add it.
