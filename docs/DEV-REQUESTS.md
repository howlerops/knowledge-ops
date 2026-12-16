# Dev requests: how a change request becomes a pull request

A person with dev access describes a change in the app. The server stores a change request,
the person approves a plan, and the server dispatches `.github/workflows/dev-request.yml`.
The workflow runs a coding agent on the request, checks the result, opens a **draft** pull
request from `dev/<request id>`, takes before and after pictures and hands a preview build back
to the app. The person can try it, ask for a change (a new commit on the same branch) or say it
looks good (the pull request is marked ready for review). An engineer reviews and merges.
Nothing is ever merged automatically.

Design: `docs/adr/0015-dev-access-and-editing-the-running-app.md`, layer 3, and specs 0097,
0099, 0100, 0220 (requests end to end), 0221 (the plan and pointing), 0222 (preview and
iterate) and 0223 (who has access).

**Status:** written and tested offline only (`scripts/dev/test.sh`, and the server's tests).
It has never run on GitHub. Run it once by hand before relying on it (see "First run").

## What the owner must set up

Nothing here is set by the code. Without these settings the app runs, the tests pass, and the
app or the workflow says plainly what is missing. Prices are not given here: they depend on
your plans and change over time.

### On the server (Fly secrets and environment)

`KO_DEV_APP_ID`, `KO_DEV_APP_PRIVATE_KEY` and `KO_DEV_CALLBACK_SECRET` need not be set on Fly by
hand. Each deploy (`deploy-fly.yml`, "Stage the dev-request values") copies them from the
repository secrets of the same names, with `KO_DEV_REPO` (this repository) and `KO_UI_CANARY_DIR`
(`/data/ui-canary`), all three or none: with only some set, or one the server would refuse at
startup, nothing is copied and the run shows a warning naming it (`scripts/dev/stage_fly_secrets.sh`).
They take effect with that deploy. Removing a repository secret later does not remove it from Fly
(`fly secrets unset` does). A rollback (`image`) copies nothing, and an image from before the App
change refuses to start with `KO_DEV_REPO` and no `KO_DEV_DISPATCH_TOKEN`.

| Name | Kind | What it does | Cost |
|---|---|---|---|
| `KO_DEV_REPO` | secret | `owner/name` of this repository. Turns building on. Without it, approved requests are saved and nobody builds them. | free |
| `KO_DEV_APP_ID`, `KO_DEV_APP_PRIVATE_KEY` | secrets | **Preferred.** The GitHub App below (its numeric id and its private key, the PEM file GitHub gives; one line with `\n` for line breaks also works). The server makes an hour-long token limited to this repository and Actions write, only to start the workflow. Set both or neither. | free; each build uses Actions minutes (below) |
| `KO_DEV_DISPATCH_TOKEN` | secret | Instead of the App: a fine-grained token with Actions write on this one repository. It can start this workflow and nothing else. Used only when the App's two values are unset. | as above |
| `KO_DEV_REF` | env | The branch the workflow is started on (default `main`). The workflow file must be on it: GitHub only starts a workflow on a branch that holds it. | free |
| `KO_DEV_CALLBACK_SECRET` | secret | At least 32 characters. Checks what the workflow sends back. Set the **same value** as a repository secret (below). | free |
| `KO_DEV_ACCESS` | secret | `tenant-slug:email,...`: engineers, always allowed. | free |
| `KO_DEV_OPERATORS` | secret | `tenant-slug:email,...`: who may edit the access list in the app (spec 0223). | free |
| `KO_DEV_SHAPING` | env | `on` lets the server's own model ask a question or two and write the plan. **Off by default**: the plan is then the person's own words, with no questions. | `on` uses the server's model (`KO_PROVIDER`, `KO_MODEL`, the operator's key): at most two short calls per request; the price depends on the provider and model |
| `KO_DEV_SHAPES_PER_PERSON_DAY` | env | Shaping calls per person per day, default 30. | bounds model use |
| `KO_DEV_MAX_RUNNING` | env | Builds at once, 1 to 5, default 1. The rest wait their turn. | bounds parallel minutes |
| `KO_DEV_RUNS_PER_PERSON_MONTH` | env | Builds per person per calendar month (UTC), default 10. 0 blocks everyone without their own number. | bounds minutes and model use |
| `KO_DEV_RUNS_PER_MONTH` | env | Builds for everyone per month, default 40. 0 blocks. | as above |
| `KO_DEV_RUN_STALE_MINUTES` | env | A build with no word for this long is marked lost and frees its place, default 240. | none |
| `KO_UI_CANARY_DIR` | env | Where preview builds are kept, for example `/data/ui-canary` on the existing volume. Created if missing. Without it there is no "Try it". | no new resource; a bundle is about 24 MB |
| `KO_DEV_CANARY_KEEP` | env | Preview builds kept, default 10 (older ones are removed). | bounds disk use |
| `KO_MIN_FREE_MB` | env | A preview is refused when the volume would have less free space than this, default 300. | none |
| `KO_MAIL_PROVIDER`, `KO_MAIL_API_KEY`, `KO_MAIL_FROM`, `KO_PUBLIC_URL` | secrets (exist, sign-in) | Reused to email "ready to try", "needs you", "shipped" and "ready for review". Without them the notices are only in the app. | each email counts toward the mail provider's plan |

Without `KO_DATABASE_URL` requests are kept in memory and lost on a restart (the server says
so once in its log).

### In the repository (Settings, Secrets and variables, Actions)

| Name | Kind | What it does | Cost |
|---|---|---|---|
| `KO_DEV_AGENT_CMD` | variable | The shell command that runs your coding agent (contract below). Without it a build stops with a clear message and opens nothing. | none by itself |
| `KO_DEV_AGENT_KEY` | secret | The key for that agent. Only the "Run the agent" step sees it. | model use per build, which depends on the agent, the model and the turns. Keep the key on an account with a spending limit |
| `KO_DEV_AGENT_MAX_TURNS` | variable | Most turns the agent may take, a whole number from 1 to 200, default 40. Anything else stops the build with `invalid_request`. | bounds model use |
| `KO_DEV_SERVER_URL` | variable | The app's public https address, with no path (for example `https://app.example.com`). Where the workflow sends results. | free |
| `KO_DEV_CALLBACK_SECRET` | secret | The same value as the server's. Signs what the workflow sends. | free |
| `KO_DEV_APP_ID`, `KO_DEV_APP_PRIVATE_KEY` | secrets, optional | A GitHub App installed on this repository with Actions write, Contents write and Pull requests write (the same App and values as the server's). Its token pushes the branch and opens the pull request, so CI starts on it. | the App is free; the CI it starts uses Actions minutes |

Without `KO_DEV_SERVER_URL` and `KO_DEV_CALLBACK_SECRET`, the `report` job still writes
`result.json` and the summary, then fails with: "The app was not told the result: set the
repository variable KO_DEV_SERVER_URL and the secret KO_DEV_CALLBACK_SECRET (see
docs/DEV-REQUESTS.md)." The `start` job only warns with the same words.

Without the GitHub App, the workflow pushes with its own token. GitHub does not start other
workflows for such a push, so CI does not run on the pull request, and its body says so:
"CI did not start on this pull request because the workflow pushed it with its own token. Push
any commit to the branch, or add the GitHub App described in docs/DEV-REQUESTS.md." The app
shows `ci: needs_a_push`. With the App, `scripts/dev/app_token.sh` makes a ten minute JWT with
`openssl`, asks for a token limited to this repository with those two permissions, and masks it
in the log. If the App is set but does not work, the run warns and falls back to its own token.

### GitHub Actions minutes

On a private repository, Linux minutes come from the account's monthly included minutes, then
are billed per minute at a rate that depends on the plan and the runner size (see GitHub's
billing page). Upper limits per build, from the job limits: `start` 10, `agent` 30, `check` 120,
`pr` 15, `report` 10, `preview` 45 (two UI builds and two pictures), `deliver` 10. Real times are
unknown until the first run. With the GitHub App, CI on the pull request also runs (`ci.yml`, and
`ui.yml` for `apps/ui/**`, up to 90 minutes), and again after every "Ask for a change". `ready`
and the closed workflow use a few minutes each.

## The agent command contract

`scripts/dev/run_agent.sh` runs `bash -c "$KO_DEV_AGENT_CMD"` in the tree the agent works on
(the repository for a build, the request's branch for a revise) with:

- the prompt on standard input, and also in the file named by `$KO_DEV_PROMPT_FILE`;
- `$KO_DEV_AGENT_KEY` and `$KO_DEV_AGENT_MAX_TURNS` in the environment;
- a time limit (`KO_DEV_AGENT_TIMEOUT`, default 25 minutes; the job limit is 30).

Standard output becomes the summary quoted in the pull request (the key is blanked out of
it). The command edits files in the working tree. It must not commit or push; the workflow
takes the difference from the starting commit. A non-zero exit status stops the build.

### Two worked examples (examples only, not a recommendation)

Check each against the tool's current documentation before use: flags change, and neither
was run from here.

1. A Claude Code style CLI that reads a prompt from standard input:

       ANTHROPIC_API_KEY="$KO_DEV_AGENT_KEY" npx --yes @anthropic-ai/claude-code -p --permission-mode acceptEdits --max-turns "$KO_DEV_AGENT_MAX_TURNS"

   Pin a version in `npx` rather than taking whatever is latest. To run on a Claude
   subscription instead of an API key, store the token from `claude setup-token` as
   `KO_DEV_AGENT_KEY` and start the command with `CLAUDE_CODE_OAUTH_TOKEN="$KO_DEV_AGENT_KEY"`
   in place of `ANTHROPIC_API_KEY=...`. Builds then share that plan's usage limits. The secret
   must be named `KO_DEV_AGENT_KEY`: it is the only one the agent step receives.

2. A Codex style CLI that takes the prompt as an argument (if your tool has no turn limit
   flag, leave it out; the time limit still holds):

       OPENAI_API_KEY="$KO_DEV_AGENT_KEY" npx --yes @openai/codex exec --full-auto --max-turns "$KO_DEV_AGENT_MAX_TURNS" "$(cat "$KO_DEV_PROMPT_FILE")"

Any command that follows the contract works, including one that calls a script you keep
elsewhere. Do not put a key in the variable's value: variables are visible to the repository.

## The workflow

Trigger: `workflow_dispatch` only, with ten string inputs (GitHub allows at most ten):
`request_id`, `title`, `description`, `route`, `action` (`build`, `revise` or `ready`), `lane`
(`ui` or `wide`), `iteration` (1 to 99), `plan` (the approved plan, up to 6000 characters),
`follow_up` (the person's message for a revise, up to 4000) and `pointed` (one line on what the
person pointed at, up to 1000). A hand dispatch with only the first four is a `build` in the
`ui` lane, try 1.

`concurrency: dev-request-<request id>` keeps two runs of one request from overlapping. The
server, not GitHub, limits builds at once: a concurrency group keeps only one pending run and
cancels the others.

### The three actions

- **build**: the agent works the request from the base branch; a new branch `dev/<id>` and a
  draft pull request.
- **revise** ("Ask for a change"): the request's branch is fetched beside the workspace, which
  keeps the checkout of `github.sha`; every script runs from that checkout. The agent works in
  the branch, with the follow-up as a third data block and the note "This is a follow-up on the
  same branch. The earlier changes are already in the working tree. Change only what the
  follow-up asks." The `pr` job checks that the branch has not moved since the agent started
  (else `branch_changed`, nothing pushed), pushes a new commit without force, finds the open
  pull request for `dev/<id>` on this repository (none: `pull_request_failed`) and comments on
  it with the follow-up and the agent's summary in code fences and a link to this run's preview.
  If the earlier try left no branch, the server sends a `build` that carries the follow-up.
- **ready** ("Looks good"): finds the open pull request for `dev/<id>` from this repository,
  marks it ready for review (`gh pr ready`) and sends `ready_for_review` with its link; any
  failure sends `ready_failed`. Nothing else runs.

### Jobs

| Job | When | Permissions | Secrets | What it does |
|---|---|---|---|---|
| `start` (10 min) | build, revise | `contents: read` | callback | Tells the app the build started, with the run's link. No agent code. Only warns when it cannot. |
| `agent` (30 min) | build, revise | `contents: read` | `KO_DEV_AGENT_KEY`, only in "Run the agent" | Validates the request, runs the agent, uploads `changes.patch`, `summary.md` and, for a revise, `branch_head.txt`. |
| `check` (120 min) | build, revise | `contents: read`, `actions: read` | none | Guards the patch, applies it, runs `scripts/check.sh`. A failing check does not stop the build. |
| `pr` (15 min) | build, revise | `contents: write`, `pull-requests: write`, `actions: read` | the App's, if set | Rebuilds the request from the inputs, chooses the token, guards again, pushes, opens the draft pull request or comments on it. No agent runs here. |
| `report` (10 min) | build, revise, always | `contents: read`, `actions: read` | callback | Writes `result.json` and the summary, then tells the app. Fails the run unless a pull request was opened. |
| `preview` (45 min) | after `pr` | `contents: read` | none | Builds the web UI from `github.sha` ("before") and from the commit just pushed ("after") with nsh v0.8.0 as `ui.yml` does, takes a window picture of each with `scripts/dev/preview.mjs` and `apps/ui/tests/mock-api.mjs` from the `github.sha` checkout, and zips the "after" build. Runs code the agent wrote and holds nothing worth stealing. |
| `deliver` (10 min) | after `preview` | `contents: read`, `actions: read` | callback | `scripts/dev/deliver.py` checks sizes and PNG bytes, sends the bundle, both pictures, then the result again with the preview's id. A failure is only a warning: the request keeps its result without a preview. |
| `ready` (10 min) | ready | `contents: read`, `pull-requests: write` | callback; the App's, if set | Marks the pull request ready for review and tells the app. |

`.github/workflows/dev-request-closed.yml` runs on `pull_request_target: closed` for pull
requests from this repository's own `dev/cr_` branches. It checks out `github.sha` (the base
branch, never the pull request), and `scripts/dev/callback.py closed` sends `merged` or
`closed`. The app then shows "Shipped" or "Not shipped" and removes the stored preview.

The jobs that run code the agent wrote (`check`, `preview`) hold no secret. Top-level
`permissions` is empty. Only `actions/upload-artifact@v4`, `dtolnay/rust-toolchain@stable` and
`actions/setup-node@v4` are used, all already used by the other workflows. No dependency cache
is used: these jobs build code an agent wrote, and a cache they saved could be restored by a
trusted run. This repository uses SHA-256 object ids, so every job checks out with `git`
directly, like `ci.yml`.

### How the request text is kept as data

Title, description, route, plan, follow-up and pointed were typed by a person, or built by the
server from what a person typed. They are hostile text.

- They reach the workflow only as `env:` values (`KO_REQUEST_*`) of the "Validate the request"
  steps. No `run:` block, ref, path, file name, job name or artifact name contains `inputs.`. The
  only other uses of an input are the job `if:` conditions (`inputs.action` against a constant)
  and the concurrency group.
- `scripts/dev/prepare_request.py` validates every input and writes it to a file
  (`request_id.txt`, `title.txt`, `description.md`, `route.txt`, `action.txt`, `lane.txt`,
  `iteration.txt`, `plan.md`, `follow_up.md`, `pointed.txt`). Scripts read the files, never the
  inputs. Lines become one line; control characters are replaced; limits match the server.
- The request id must match `^cr_[A-Za-z0-9_-]{22}$`, so the branch name `dev/<id>` is always safe.
- The prompt (`scripts/dev/PROMPT.md`) quotes the request, the plan, what was pointed at and the
  follow-up each in its own block, every line starting with `| `, between begin and end lines
  tagged with a hash of the text. It says these are data, that the agent must do what the plan
  says will change and nothing it says will not, and "If the plan cannot be done safely, change
  nothing and explain why."
- The agent step has no request variables in its environment; the validation step has no key.
- The `pr` job rebuilds the request from the inputs; it does not trust files from the agent job.
- The pull request body and comment quote the description, plan, pointed line, follow-up, the
  agent's summary and the check log inside code fences, so none can mention a person or team or
  write markup. They are built from files and passed with `--body-file`.
- `scripts/dev/test.sh` checks every `${{ }}` expression in both workflow files against the
  contexts GitHub allows where it stands, that no `if:` reads `secrets`, and that `on:` holds
  only known triggers. A file GitHub cannot parse shows as a failed run with no jobs on every
  push (the 40 such runs of December 9 and 10 came from reading `runner` in a job-level `env:`).

### What the guard refuses

`scripts/dev/guard_patch.py` runs in `check` and again in `pr`, before anything is pushed. It
reads the patch (`git diff --binary --full-index --no-renames`), and after applying it looks at
the files on disk. A refused patch pushes nothing. It refuses a patch that:

- in the `ui` lane (every request starts there), touches any path not under `apps/ui/`
  (reason `outside_lane`: "The change went beyond the app's screens. An engineer can allow
  that."). An engineer can set the request's lane to `wide` in the app;
- touches `.github/**` or `scripts/dev/**`;
- touches `AGENTS.md` or `CLAUDE.md` anywhere;
- touches, under `deploy/`: `.env*` files (except `.env.example`), `values*.yaml` files, or
  anything named like a secret, token, password, credential, key or certificate; or, anywhere,
  an `.env*` file other than `.env.example` or a `.pem`, `.key`, `.p12`, `.pfx`, `.jks` file;
- changes a lock file without its manifest in the same patch;
- adds or changes a file over 1 MiB, or is over 8 MiB in all;
- deletes a test file, or removes more test functions from a file than it adds;
- contains a rename or copy, a symbolic link, a submodule, or a file mode change;
- uses a path that is absolute, contains `..`, a `.git` component or `.gitmodules`, or needs quoting;
- cannot be parsed.

## What the workflow sends back

`scripts/dev/callback.py` (standard library only) posts to `POST /v1/dev/requests/{id}/result`
with `X-KO-Signature: t=<unix seconds>,v1=<hex>`, where `v1` is HMAC-SHA256 of `"<t>." + body`.
Uploads (`PUT /v1/dev/requests/{id}/canary/{canary_id}` for the preview build and
`PUT /v1/dev/requests/{id}/iterations/{n}/screenshots/{before|after}` for the pictures) sign
`"<t>." + "PUT " + <path> + "." + body`, so a signed upload cannot be replayed to another path.
It retries three times when the app does not answer or answers 5xx (1, 2 and 4 seconds apart,
30 seconds each, so a sleeping machine wakes on the first). It never prints the address or the
secret.

`result.json` (from `scripts/dev/write_result.py`) is the body:

    { "request_id": "cr_...", "outcome": "opened" | "refused" | "failed",
      "iteration": 1, "branch": "dev/cr_..." | null, "pull_request_url": "https://..." | null,
      "check": "passed" | "failed" | "not_run", "reason": null | "<code>", "canary_id": null,
      "run_url": "https://github.com/<repo>/actions/runs/<n>" | null,
      "ci": "will_run" | "needs_a_push" | null }

`outcome` is `refused` for `no_changes`, `patch_refused` and `outside_lane`, else `failed` when
no pull request was opened. The other outcomes are `started` (the `start` job),
`ready_for_review` and `ready_failed` (the `ready` job), and `merged` and `closed` (the closed
workflow). The app turns each reason code into a plain sentence; a result for an older try
changes nothing.

## Notifications

The app tells the person who asked when a try is ready ("Ready to try"), when it needs them
("Needs you"), and when it ships or does not ("Shipped", "Not shipped"); engineers hear "Ready
for review". They show as a count on the Dev panel buttons and as a "New" list in the panel, and
are emailed when the mail settings are set. An email carries the request's title, never its
description.

## Advice for the owner

- Protect the default branch: require a pull request, require the `ci` check, and require a
  review by someone other than the person who made the request. The workflow's token can push
  `dev/*` branches and open pull requests, so keep it from pushing to the default branch.
- Consider a ruleset that limits who can push branches matching `dev/**` to this workflow (and
  the GitHub App, if you add one).
- Do not enable auto-merge for `dev/**` pull requests.
- Add `.github/CODEOWNERS` entries for `.github/`, `scripts/dev/`, `deploy/` and `AGENTS.md`.
  The guard already refuses those paths; CODEOWNERS covers a human edit of them.
- Keep the agent key on a separate account with a spending limit. The agent job runs arbitrary
  code the agent decides to run, with the key and with network access.
- Only people the server allows can start a build. Anyone with `actions: write` on the
  repository can also dispatch by hand, with any text.

## First run

1. Merge the workflow files to the branch named by `KO_DEV_REF` (default `main`): the dispatch
   API only starts a workflow on a branch that holds it.
2. Set `KO_DEV_AGENT_CMD`, `KO_DEV_AGENT_KEY`, `KO_DEV_SERVER_URL` and `KO_DEV_CALLBACK_SECRET`
   (and optionally `KO_DEV_AGENT_MAX_TURNS` and the GitHub App). With the App's two values and
   the callback secret in the repository, the next deploy copies them to Fly (above).
3. In the Actions tab, run `dev-request` by hand with a made-up id such as `cr_` plus 22
   letters, and a small harmless request in `apps/ui`. The app answers 404 for an id it does not
   know, so the `start` job warns and `report` fails at "Tell the app the result": that is
   expected for a made-up id.
4. Check: the draft pull request, the job summary, `result.json`, the `dev-request-preview`
   artifact, and that no job's log shows a secret.
5. Then make a real request in the app and follow it through: try it, ask for a change, say it
   looks good, merge or close the pull request.

## Tests

`scripts/dev/test.sh` runs offline, with no network, GitHub, model or secrets: input validation
with hostile text, the prompt builder, the pull request body and comment, `guard_patch.py` for
every refused class and both lanes, the turn limit, `result.json`, the callback's signatures
against the server's fixed vectors and its retries on a loopback stub, the App token with a stub
`curl` and a throwaway key, the copy of the dev values to Fly with a stub `flyctl` (all or none,
by standard input), a revise against a local bare remote with a stub `gh`, the ready and
closed results, the preview's route, view and zip, the deliver uploads, and static checks of both
workflow files (every expression's context, no secret in any `if:`, the inputs, permissions and
secrets of every job). It runs `actionlint` and `shellcheck` when they are installed and parses
every workflow file with PyYAML. It is not part of `scripts/check.sh`; the lead can add it.
