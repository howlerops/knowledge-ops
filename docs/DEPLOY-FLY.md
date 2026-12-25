# Deploying to Fly with scale to zero

> **First deployment ran on 2026-12-09** (workflow `deploy-fly`, commit `12621e5`, app
> `knowledge-ops`, region `iad`): the check-out, the flyctl install script, `flyctl deploy
> --remote-only --ha=false` with `deploy/fly/Dockerfile.server`, the staged secrets and the
> `/healthz` check all worked as written; `/healthz` answers 200 and an unauthenticated
> `/v1/me` answers 401. One Machine, 2 shared CPUs, 2 GB. The model key was staged from the
> repository secret `OPENAI_API_KEY` by the workflow. What that run did not exercise is still
> UNVERIFIED below: a manual dispatch with inputs, a pinned flyctl version, and the Omnigraph
> variant.
>
> **Since then (2026-12-10):** three more deploys ran over the running Machine (`1c9e36e`,
> `36bd65f`, and `d7c7b91` from `main`), all successful. The image now serves the web UI: the
> workflow builds it with the released nsh v0.8.0 and passes `UI_DIR`. Sign-in with the dev
> token, the idle exit and the wake on the next request, and model calls through
> `KO_OPENAI_BASE_URL` were all exercised by the Acme seed (`docs/SEED.md`): about 2 hours,
> 150 saves, 33 files, no request failed for good.

Spec 0103. One Machine runs the persistent server (`ko-server-omnigraph`), stops by itself when
nothing needs it, and is started by the next request.

> **Nothing here was deployed to Fly.** `deploy/fly/fly.toml`, `deploy/fly/Dockerfile` and
> `deploy/fly/wake.sh` were written from Fly's documented configuration as known when they were
> written. No Fly tool was installed and no Fly API was called. The app side (shutdown, idle
> exit, `/healthz`) was run for real, locally: section 9. Every Fly setting that was not checked
> is marked **UNVERIFIED** below and in `fly.toml`; run `fly config validate` and read Fly's
> current docs before trusting any of them.

Read `docs/DEPLOY.md` first (images, environment variables, what is not production-ready) and
`docs/HANDOFF.md` (one process per tenant graph).

## First deployment

`ko-server` on the Postgres store (`KO_STORE=postgres`), the text index and the vault on a Fly
volume, deployed from GitHub by a workflow you start by hand. Configuration: `deploy/fly/fly.toml`,
image: `deploy/fly/Dockerfile.server`, workflow: `.github/workflows/deploy-fly.yml`. Spec 0152.

> **None of this was run against Fly.** No Fly tool was installed and no Fly API was called when
> it was written. Every Fly setting, flag and command below that was not checked is marked
> **UNVERIFIED**; run `fly config validate -c deploy/fly/fly.toml` and read Fly's current docs
> before trusting them. `scripts/check_fly.sh` checks only what can be checked without Fly.

**One Machine, on purpose.** A tenant's files and text index belong to one process
(`docs/HANDOFF.md`: one process per tenant graph). Neither the config nor the workflow scales the
count (the workflow passes `--ha=false`, **UNVERIFIED**). Do not run `fly scale count 2`, do not add
regions, do not point two apps at one volume.

**What the server needs at start with `KO_STORE=postgres`** (read from `crates/api/src/main.rs` and
`config.rs`; it exits with a message naming the variable otherwise):

| Needed | Why |
|---|---|
| `KO_DATABASE_URL` (secret) | Required: the registry, the job queue and the sessions must outlive the process as the graphs do. The graphs use the same URL unless `KO_STORE_DATABASE_URL` is set. |
| `KO_VAULT_DIR` and `KO_MASTER_KEY` (secret), both | `fly.toml` sets the directory on the volume. Without them the server still starts with a dev token, but stores sources unsealed and erasure is unavailable. Setting only one is a start error. |
| `ANTHROPIC_API_KEY` (secret), or `KO_PROVIDER=openai` with `KO_MODEL` | The server will not start without a model provider key. |
| `KO_DEV_TOKEN` (secret) **or** `KO_OIDC_ISSUER` | Neither set is a start error. Sign-in by emailed link does not count: it is still needed with `KO_MAIL_PROVIDER` on. |
| `KO_MAIL_API_KEY` (secret) | `fly.toml` sets `KO_MAIL_PROVIDER=resend` (sign-in by emailed link, spec 0208), and with that the server will not start without the key. It also needs `KO_MAIL_FROM` and `KO_PUBLIC_URL`, which `fly.toml` sets in `[env]`: change both for your own app. Remove `KO_MAIL_PROVIDER` from `fly.toml` to run without emailed links. |
| `KO_EXIT_WHEN_IDLE_SECONDS` | Accepted with `postgres` (refused with `memory`). `fly.toml` sets 300. |

**Sign-in by emailed link** (`docs/DEPLOY.md` section 6, "Added by spec 0208"). Two Fly secrets
go with it, set by name with `fly secrets set` and never written in `fly.toml`:
`KO_MAIL_API_KEY` (the Resend key; required while `KO_MAIL_PROVIDER` is set) and
`KO_BOOTSTRAP_ADMIN_EMAIL` (optional: the address made an admin member of the one workspace at
start if it has none; a personal address, so a secret too). **The domain of the `KO_MAIL_FROM`
address must be verified with the mail provider** (Resend's domain settings) before the first
deploy: the server does not check it at start, the sign-in request still answers 202, and a send
the provider refuses only shows as a warning in `fly logs`. `KO_PUBLIC_URL` must be
`https://<app>.fly.dev` (or your own domain), the origin the emailed link points at. With
`KO_DATABASE_URL` set, as here, pending links are kept in Postgres and survive the Machine
stopping.

`fly.toml` leaves `KO_WAKE_INTERVAL_SECONDS` unset: that setting promises an outside cron
(`deploy/fly/wake.sh`) that nothing here schedules. Unset, a known future duty (an erasure's purge
retry) keeps the Machine up instead of sleeping past it. Section 5 explains the cron if you add it.

### Steps

Run steps 1 to 4 on your own machine, with your own `flyctl` and your own Fly login. Replace `<app>`
and `<region>` throughout; the app name is global on Fly.

1. **Create the app and the volume** (one region, one Machine). **UNVERIFIED** commands:

       fly apps create <app>
       fly volumes create ko_data --region <region> --size 3 --app <app>

   In `deploy/fly/fly.toml` set `app` and `primary_region` to the same values (or leave them and
   give the workflow the `app` and `region` inputs; the volume must still be in that region).
   Commit that change if you edit the file.
2. **Get a Postgres.** Any Postgres 16 that is reachable from the Machine and **up when it
   starts**: Fly's own managed Postgres, or a hosted Postgres elsewhere. This document does not
   choose one. It must not scale to zero with the app (section 7). The role in `KO_DATABASE_URL`
   needs (`docs/DEPLOY.md` section 6, `KO_STORE_DATABASE_URL`): `CREATE` on its schema (migrations
   run at start, and one partition table is made per tenant), `pg_read_all_stats` so the erasure
   scrub sees every blocking session, and the right to run `VACUUM FULL` on the tables it owns. Use
   TLS if the database is not on Fly's private network. Keep long transactions away from it
   (`docs/DEPLOY.md`, "Erasure on Postgres"). Backups and replicas keep erased text until their
   retention ends: keep it at or below `KO_ERASURE_PURGE_DAYS` (30).
3. **Set the app's secrets**, on your machine, values from your own secret store. These go to Fly
   only; they are not in any file, not in GitHub:

       fly secrets set --app <app> --stage \
         KO_DATABASE_URL='<postgres url with user and password>' \
         KO_MASTER_KEY='<output of: openssl rand -base64 32>' \
         ANTHROPIC_API_KEY='<your provider key>' \
         KO_DEV_TOKEN='<a long random bearer token for the admin>' \
         KO_MAIL_API_KEY='<your Resend API key>' \
         KO_BOOTSTRAP_ADMIN_EMAIL='<the first admin member's email address>'

   Required: `KO_DATABASE_URL`, `KO_MASTER_KEY`, `ANTHROPIC_API_KEY` (or `OPENAI_API_KEY` plus
   `KO_PROVIDER=openai` and `KO_MODEL` in `fly.toml`), one of `KO_DEV_TOKEN` or sign-in, and
   `KO_MAIL_API_KEY` while `fly.toml` sets `KO_MAIL_PROVIDER`. `KO_BOOTSTRAP_ADMIN_EMAIL` is
   optional. Verify the `KO_MAIL_FROM` domain with the mail provider before deploying (above).
   Keep the master key somewhere safe: losing it makes the vault unreadable. Optional, by name:
   `KO_OIDC_CLIENT_SECRET` (with `KO_OIDC_ISSUER`, `KO_OIDC_CLIENT_ID` and `KO_PUBLIC_URL` as plain
   `[env]` entries in `fly.toml`; `KO_PUBLIC_URL` must be `https://<app>.fly.dev`),
   `KO_STORE_DATABASE_URL` (graphs in another database), `AWS_ACCESS_KEY_ID` and
   `AWS_SECRET_ACCESS_KEY` (only with a bucket, which `ko-server` on Postgres does not use unless
   you add one for other features), `KO_SLACK_SIGNING_SECRET` and `KO_SLACK_BOT_TOKEN`,
   `KO_EMBEDDINGS_API_KEY`. `--stage` stores them without deploying (**UNVERIFIED** flag
   behaviour); they are applied by the first deploy.
4. **Create a deploy token and add it to GitHub.** **UNVERIFIED** command:

       fly tokens create deploy -a <app>

   Copy the output and add it as a repository secret named `FLY_API_TOKEN` (repository Settings,
   Secrets and variables, Actions, New repository secret). The token is scoped to this one app;
   never paste it anywhere else. The workflow stops with a clear message if the secret is missing.
5. **Run the workflow.** Actions, `deploy-fly`, Run workflow, on `main` or
   `claude/knowledge-engine-planning-02h8j7` (no other branch deploys, and it waits for green CI:
   see "Deploys wait for CI" below). Inputs: `app` (required), `region` (optional),
   `flyctl_version` (optional), `image` (optional, a rollback: see "Rolling back"). It
   checks out the repository, installs `flyctl`, runs

       flyctl deploy --remote-only --ha=false --app <app> \
         --config deploy/fly/fly.toml --dockerfile deploy/fly/Dockerfile.server \
         --build-arg KO_BUILD_COMMIT=<commit> --build-arg KO_BUILD_TIME=<utc time>

   (Fly's builder builds the image: the first build compiles the server and takes a long time;
   nothing is built on the runner), then calls `https://<app>.fly.dev/healthz` for about five
   minutes and fails unless it answers with this commit (section 5). It never deploys on a push
   or on a schedule, except a push that changes `deploy/fly/deploy-request`.
6. **Check it.** `fly status -a <app>` shows one Machine; `fly logs -a <app>` shows
   `store="postgres"` at start; call the API with your `KO_DEV_TOKEN`. Leave it alone for
   `KO_EXIT_WHEN_IDLE_SECONDS` (300) and `fly status` shows it stopped; the next request starts it
   (section 8 for the cost).

### What the workflow does about secrets, and about flyctl

- The dev-request values (`KO_DEV_APP_ID`, `KO_DEV_APP_PRIVATE_KEY`, `KO_DEV_CALLBACK_SECRET`,
  then `KO_DEV_REPO` and `KO_UI_CANARY_DIR`) are copied from the repository secrets before the
  deploy, all or none, by standard input (docs/DEV-REQUESTS.md).
- `FLY_API_TOKEN` is read only by the deploy step, from the repository secret. The workflow has
  `contents: read` and nothing else, and prints no secret. A fork's pull request cannot start it.
- It installs `flyctl` from Fly's install script (`https://fly.io/install.sh`) instead of a
  third-party action. The other workflows in this repository pin actions by tag (`@v4`), not by
  commit SHA, and no SHA for `superfly/flyctl-actions` could be looked up offline, so none was
  invented. **UNVERIFIED:** the script URL, its version argument, and that it is not pinned: the
  script is fetched at run time. To pin, set the `flyctl_version` input, or replace that step with
  `superfly/flyctl-actions/setup-flyctl` pinned to a commit SHA you looked up yourself.
- The image is built from `deploy/fly/Dockerfile.server`, a copy of `deploy/docker/Dockerfile.server`
  plus the entrypoint that fixes the volume's owner (section 10 explains why). No CI job builds it;
  `images.yml` builds only `deploy/docker/Dockerfile.server`. The first build is the workflow's own.
  `scripts/check_fly.sh` fails if the two files' base image digests differ.

### A real workspace beside the sample one (spec 0236)

The deployment starts with one workspace, "Acme Inc.", which holds sample data. To add a real, empty
one on the same Machine and database:

1. Choose its admin's email address. It must be one the sample workspace does not have; a
   plus-address of the same mailbox (`you+real@...`) is another address and works.
2. Add it as the repository secret `KO_WORKSPACE_ADMIN_EMAIL` (Settings, Secrets and variables,
   Actions).
3. Deploy. The workflow stages the value on the app (`scripts/dev/stage_workspace_admin.sh`), and the
   server makes the workspace `KO_WORKSPACE_SLUG` (`fly.toml`) at its start. The log line is
   `KO_WORKSPACE_ADMIN_EMAIL checked` with `outcome=Created`, then `Existing` on later starts; an error
   line says why nothing was made. The sample workspace is not touched.
4. Sign out, and sign in with that address. The emailed link opens the new workspace. Its name can be
   changed in Settings.

To see what happened without the log: `KO_DATA_DIR/last-workspace.json` on the Machine holds the time,
the workspace and an outcome (`created`, `existing` or an error code), and no address.

To give the new workspace the address the sample workspace's admin has (spec 0237), also add the
repository secret `KO_BOOTSTRAP_ADMIN_MOVE_TO` with another address for the sample's admin, then deploy.
At that start the sample's admin gets the new address and keeps everything, and the workspace is made
with the old one. Take a database backup first: the move is an ordinary change, but nothing moves it back by itself. Afterwards each address signs in to its own
workspace. A browser that was signed in to the sample stays signed in to it.

There is no route or command that removes a workspace. Both workspaces share the 3 GB volume:
`KO_QUOTA_STORAGE_BYTES` counts each on its own, and `KO_MIN_FREE_MB` is what keeps it from filling.

### First deployment: not verified

- Every command above that starts with `fly` or `flyctl`, and the flags `--remote-only`, `--ha=false`,
  `--dockerfile`, `--primary-region`, `--stage`.
- Which directory Fly's remote builder uses as the build context with `--config` and `--dockerfile`
  given from the repository root (the Dockerfile needs the repository root).
- `kill_timeout`, `auto_stop_machines = "off"`, `[[restart]]`, `[deploy] strategy = "rolling"` for
  one Machine with a volume, the VM size, and whether a root-owned volume is the cause that the
  entrypoint fixes.
- That the first health check passes while the Machine runs its start-up passes, and that Fly's
  private network reaches your Postgres.

## Deploys wait for CI, rolling back, protecting main (spec 0215)

### Deploys wait for CI

`deploy-fly` and `deploy-edge` start with a job `gate` that has only `actions: read`. It:

1. fails unless the run is on `main` or `claude/knowledge-engine-planning-02h8j7` (the push trigger
   is limited to those two branches too, so merging a deploy request into any other branch starts
   no run and leaves no failed check on that commit);
2. looks up the runs of `ci` (`ci.yml`) and `ui` (`ui.yml`) whose head commit is the commit being
   deployed, across events (`ci` runs on the pull request's head commit and on pushes to `main`);
3. waits while the newest run of each event is not finished, for up to 60 minutes, and fails the
   deploy as soon as one of them ends in anything but success;
4. fails after 15 minutes if either workflow has no run on that commit at all.

The deploy job `needs: gate`. So the commit that changes `deploy-request` must itself pass `ci`
and `ui`: never put `[skip ci]` in its message, and push it to a branch with an open pull
request (today PR #6). A cancelled run counts as a failure: a newer push to the same pull
request cancels `ui` (its concurrency group), so push the deploy request last, or run the
deploy again from Actions once the newer commit is green.

**From `main`:** since spec 0224, `ui.yml` also runs on any push that changes
`deploy/fly/deploy-request` or `deploy/cloudflare/deploy-request`, on `main` as on a branch, so the
deploy commit itself has a `ui` run for the gate to wait for (and `ci.yml` runs on every push to
`main`). On the branch with an open pull request the deploy commit gets two `ui` runs, the push
and the pull request; both must pass. That run never commits screenshots back: only a push of
`apps/ui/tests/ui-request` does.

What `ci` runs since spec 0215: the whole check with the Postgres tests against a real Postgres 16
(they used to skip), the local-mods suites and the edge Worker suite (job `edge-and-mods`).
`omnigraph.yml` runs the Omnigraph backend's tests but is not part of the gate: production runs
the Postgres store.

UNVERIFIED until GitHub runs them: the gate, the rollback input and the build arguments.

### Which build is serving

`/healthz` reports `commit` and `built_at` (section 5). After a build deploy the workflow waits
until `/healthz` names the commit it deployed, so an old Machine that still answers does not pass
the check. By hand: `curl -s https://knowledge-ops.fly.dev/healthz`.

### Rolling back

Migrations run forward at start and are never undone (`crates/store-pg/src/migrate.rs`,
`crates/control-pg/src/migrate.rs`). Rolling back runs the older binary on the newer schema. That
is safe when every migration since the older build only added things (new tables, new columns
with defaults, new indexes) that the older code ignores. If one renamed, dropped or changed the
meaning of something the older code reads, do not roll back: fix forward with a new deploy.

1. Find the image that ran before: `fly releases --image -a knowledge-ops` lists each release
   with its image, for example `registry.fly.io/knowledge-ops:deployment-01J...`
   (**UNVERIFIED** flag; `fly image show -a knowledge-ops` shows the current one).
2. Actions, `deploy-fly`, Run workflow, on `main` or `claude/knowledge-engine-planning-02h8j7`:
   `app` = `knowledge-ops`, `image` = that reference. The input must be
   `registry.fly.io/<app>:<tag>` or `registry.fly.io/<app>@sha256:<64 hex>` of the same app;
   anything else stops the run before it touches Fly.
3. The gate checks the branch but does not wait for CI (that image was built and gated by an
   earlier deploy). The workflow skips the UI build and runs
   `flyctl deploy --image <image> --ha=false --app <app> --config deploy/fly/fly.toml`, then
   waits for `/healthz` and shows the commit it reports. Builds from before spec 0215 report none.
4. Deploys of one app run one at a time (one concurrency group per app). If a deploy is still
   waiting at its gate, cancel that run in Actions first, or the rollback waits behind it.
5. Without GitHub, from a machine with flyctl and the app's token: the same `flyctl deploy --image`
   command.
6. Roll forward the same way: a normal deploy of a fixed commit.

The edge has its own rollback (`docs/DEPLOY-EDGE.md`, Rollback).

### Advice for the owner: protect main

Nothing in the repository settings was changed. `main` has no branch protection today. In
Settings, Branches (or Rules), add a rule for `main`:

- require a pull request before merging, and the status checks `check`, `edge-and-mods` (both from
  `ci`) and `ui` to pass on the latest commit;
- block force pushes and deletion, and apply the rule to administrators too.

Worth considering later: a GitHub environment `production` with a required reviewer on the two
deploy jobs, and adding both `deploy-request` files to the refusals of
`scripts/dev/guard_patch.py`.

## Storage cap and free space (spec 0216)

The volume is 3 GB and is not enlarged (that costs money). Two settings in `fly.toml` `[env]` keep
one big upload from filling it:

- `KO_QUOTA_STORAGE_BYTES = "2147483648"`: the workspace's uploaded files may take 2 GiB. An
  upload in parts counts at its declared size from the moment it begins until it is finished,
  given up or expired (24 hours). Past the cap an upload answers 429 `quota_exceeded`.
- `KO_MIN_FREE_MB = "300"`: whatever the cap, 300 MB of the volume stay free. An upload, a part of
  one, or the temporary copy a video or long recording is read from, that would leave less, is
  refused: 507 `insufficient_storage`, "There isn't enough space for this file. Delete some files
  or ask an admin for more space." A video refused this way is marked failed with that reason.
  `0` turns the check off. Free space is read with `statvfs` on `$KO_VAULT_DIR/media`.

The copy a video is read from lives in `$KO_VAULT_DIR/media/tmp/job-<pid>-<id>` only while it is
read; a process that died leaves one behind, which the next process removes at its first media job
and on every tick. To see the space: `fly ssh console -C "df -h /data"`.

## 1. What this is, and what it is not

- **One Machine, one writer.** A tenant's graph, files and index belong to one process
  (`docs/HANDOFF.md`). A second Machine for the same volume or bucket is not supported: do not run
  `fly scale count 2`, do not add regions, do not run two apps on one bucket.
- **A persistent server only.** `ko-server` with the default `KO_STORE=memory` keeps everything in
  memory and loses it at exit; it refuses `KO_EXIT_WHEN_IDLE_SECONDS`. With `KO_STORE=postgres`
  (the default deployment, `deploy/fly/fly.toml`, "First deployment" below) or as
  `ko-server-omnigraph` (`deploy/fly/fly.omnigraph.toml`, section 10) it is accepted.
- **Postgres is not optional for a useful deployment** (section 7). It needs its own always-on
  home; it does not scale to zero with the server.
- **The first request after a stop is slow** (section 8): the Machine starts, the server starts,
  the tenant's graph opens.

## 2. How the server stops

`ko-server` and `ko-server-omnigraph` both call `ko_api::serve_with`, so both get everything below
(checked: `backends/omnigraph/src/bin/ko-server-omnigraph.rs` has no start path of its own; since
spec 0104 it also holds `ko_api::background_work()` across its start-up reindex and bounds the
runtime's shutdown with `shutdown_timeout(5 s)`, as `ko-server` does).

| Variable | Default | Meaning |
|---|---|---|
| `KO_SHUTDOWN_GRACE_SECONDS` | `25` (0 to 600) | How long a stop waits for requests in flight and running jobs. |
| `KO_EXIT_WHEN_IDLE_SECONDS` | unset = never (1 to 86400) | Exit 0 after everything below has been quiet this long. |
| `KO_WAKE_INTERVAL_SECONDS` | unset (1 to 604800) | The period of the scheduled wake (section 5). Unset: no wake is promised. |
| `KO_TICK_SECS` | `900` (0, or 30 to 86400) | How often scheduled work runs while the server is up (section 4, "Scheduled tick"). `0` turns it off. |
| `KO_MAX_RUNS_PER_PERSON` | `3` (1 to 20) | Answers one person may have running at once (spec 0229; `docs/DEPLOY.md` section 6). Answers run on the server and keep going when the page closes, but they live in this process's memory: a stop or restart of the Machine loses answers in flight, as it did before. |

**SIGTERM and SIGINT** (before: ctrl-c only) stop the server in this order:

1. Stop accepting connections. Requests and streams in flight keep running.
2. When the last one ends, or `KO_SHUTDOWN_GRACE_SECONDS` after the signal, stop waiting. A
   request still running at the deadline is cut off and logged at warn (`requests were still in
   flight when the grace period ended`).
3. Run queued jobs and wait for leased ones, for what is left of the grace period (jobs of
   tenants this process does not hold are not waited for: it cannot run them).
4. Stop the timers and return. The process exits **0**, also when the deadline passed.

Set Fly's `kill_timeout` above the grace period (`fly.toml`: 30 s against 25 s), so the app always
exits by itself first.

**A job cut off by the deadline** is one the queue offers again only on a durable queue:

| Queue | Survives a stop? |
|---|---|
| Postgres (`KO_DATABASE_URL`) | **Yes.** A queued job stays queued. A job leased when the process died is offered again when its lease ends (`KO_JOB_LEASE_SECS`, 30 s by default since spec 0111) and counts as a failed attempt; the third failure dead-letters it. Verified locally for a job queued while the server was stopped (section 9); a job cut off mid-run was not killed in a test. |
| In memory (no `KO_DATABASE_URL`) | **No.** Queued and leased jobs are lost at every stop. Idle exit never stops with one queued (below), but a SIGTERM from Fly (deploy, host move, crash recovery) can. **The Fly setup uses Postgres for this reason.** |

## 3. When the server exits by itself

With `KO_EXIT_WHEN_IDLE_SECONDS=N` the process exits 0 when, for N seconds in a row, **all** of
these held:

1. no request is in flight. A response stream (server-sent events) counts until its body ends or
   the client leaves; `/healthz` does not count;
2. the job queue has nothing queued and nothing leased;
3. no background duty is running, or due before the next scheduled wake (section 4);
4. the start-up passes (the purge check, the Slack retry, a search index refill) have finished.

It looks every `N/4` seconds (1 to 10). With `RUST_LOG=ko_api=debug` it logs why it stays up, as
fixed words (`request_in_flight`, `jobs_queued_or_leased`, `erasure_purge_retry_due`, ...), never
tenant detail. Anything it cannot tell makes it stay up: an unreadable erasure list, a queue that
cannot be asked, a failed purge check.

The server itself decides, not the proxy: Fly's proxy sees connections, not queued jobs, purge
retries or streams a client left. So `fly.toml` sets `auto_stop_machines = "off"` and
`auto_start_machines = true`. The alternative, `auto_stop_machines = "stop"` with
`min_machines_running = 0`, would stop a Machine that has no connection and a job still leased;
on an in-memory queue that loses the job. It is the right choice only for a deployment with no
background duty at all, which this one is not.

A new process counts as activity: a Machine woken by a request, or by the scheduled wake, stays up
for the whole period at least.

**What idle exit cannot see**, and what it does about it:

- **The engine task behind `/v1/ask` and `/v1/threads/{id}/ask`** keeps running when the client
  leaves (`crates/api/src/routes.rs`, `chat.rs`: a detached `tokio::spawn`). The server cannot
  see that task. When such a stream is cut before it ends, the process stays up for 5 minutes
  (`DETACHED_ALLOWANCE`), a fixed guess at the longest model call, not a guarantee. A SIGTERM
  does not wait for that task at all.
- **Slack handlers** acknowledge the event and run on a task. Every `/slack/*` request holds the
  process up for the same 5 minutes. SIGTERM waits for them (`SlackSurface::drain`) inside the
  grace period.
- **Interview and file jobs started in a request** are queued, so the queue rule covers them.
- **Jobs of a tenant this process does not serve** keep it up too (it cannot tell that from a
  failed lookup, and on an in-memory queue guessing wrong loses a job). A job for a tenant nobody
  serves therefore keeps the Machine awake until it is removed; the drain logs it at warn.
- **A request that arrives while the process is deciding to exit.** Once the decision is made the
  server stops accepting and finishes what is in flight; a connection the proxy had open and
  reuses at that moment can be refused. Fly's proxy normally retries a refused connection;
  **UNVERIFIED.**

## 4. Duties that need the process when nobody is asking

Every timer and background task in the code, read from it (`serve.rs`, `crates/worker`,
`crates/slack`, `crates/api/src/routes.rs`, `main.rs`, the omnigraph binary):

| Duty | What it does | Blocks idle exit? | What wakes the Machine for it |
|---|---|---|---|
| **Job drain** (`KO_JOB_POLL_SECS`, 5 s; also once at start) | Runs queued jobs: ingest, settle, interview replies, file extraction, purge, reindex. | **Yes, while a job is queued or leased** (any tenant). | A request (it queues jobs). On a Postgres queue, any start: the first drain runs at start and finds jobs queued before the stop. |
| **Erasure purge** (the `PurgeErased` job, queued when an erasure settles; runs inside the erase request) | Rewrites stored history so the erased text is gone. | Yes, as a job. | The erase request itself. |
| **Purge check** (new in this spec; at every start, then every 30 min while up) | Queues `PurgeErased` again for an erasure pending longer than an hour with no purge job waiting (`TenantRuntime::purge_tick`). | **Yes until its first pass has finished** (a failed pass blocks again). | **The scheduled wake** (section 5): every start runs it. |
| **A pending purge** (state, not a timer) | The purge must have run within `KO_ERASURE_PURGE_DAYS`. | **Yes while a purgeable erasure is pending**: busy from one hour after the erasure (the retry age), and also if its deadline falls before the next wake. An erasure the store cannot purge, or refuses to on this storage, does not keep the Machine up (staying awake would change nothing); it shows `overdue` to admins. | The scheduled wake. |
| **Slack reply-deletion retry** (`SLACK_RETRY_INTERVAL`, 300 s; now also once at start; only with Slack configured) | Tries again to delete bot replies Slack refused to delete after an erasure; they fail for good after five tries. | **Yes until its first pass, then while a reply is still pending** (due 300 s after the pass). Bounded by the five tries. | The scheduled wake (the start pass). |
| **Search index refill** (`reindex_all` at start; in `ko-server`'s `main.rs` and in the omnigraph binary) | Rebuilds the in-memory semantic index. | **Yes in `ko-server`.** **No in `ko-server-omnigraph`**: its binary does not register the work (section 12). Cut off, it is simply redone at the next start. | Every start. |
| **Crash repair** (`TenantRuntime::repair`, once per tenant after a start) | Queues ingest for sources committed but never ingested. | Yes, as queued jobs. | Every start: the purge check opens each tenant, which runs it. |
| **Spawned ask and Slack tasks** | See section 3. | Held 5 minutes after a cut stream or a Slack request. | A request. |
| **Scheduled tick** (spec 0104; `KO_TICK_SECS`, 900 s; once at start) | Queues one `Job::Tick` per tenant this process serves, unless one is already queued or leased. The tick queues `RunSkill` for each scheduled skill that is due, one `Sync` per connector, the purge retry, and rebuilds the Node packs of the 20 most asked subjects when over 24 h old. | **Yes until its first pass has finished, then only for scheduled work**: a tenant with a connector has a sync due at its next tick, and a scheduled skill keeps it up from when it falls due (a skill due before the next wake keeps it up until it has run). The timer alone does not: with no connector and no due skill it exits and the wake starts the tick again. The queued tick and what it queues are jobs, so they block as jobs. | **The scheduled wake**: every start queues a tick at once, so work that fell due while the Machine slept runs at the next wake. |
| **Scheduled interviews** | Run through a scheduled skill (skills are the only scheduled work the tick starts for people). | As skills. | As skills. |
| **Postgres lease expiry** | A job leased by a dead process is offered again after `KO_JOB_LEASE_SECS`. | Yes: a leased job counts. | The next start after the lease ends, or the Machine staying up. |

**Scheduled tick (spec 0104).** Spec 0103 found that nothing enqueued `Job::Tick`, so connector
syncs, scheduled skills and the popular pack refresh never ran on a timer, although
`docs/DEPLOY.md` said a periodic tick existed. The server now queues it. What it does, from
`crates/worker/src/worker.rs`:

- one `RunSkill` per person for every scheduled skill `SkillEngine::due` reports (UTC cron, minute
  resolution; a skill that never ran fires for a cron time in the last hour);
- one `Sync` per connector, **every tick**: there is no per-connector interval, so the tick
  interval is the sync cadence;
- the purge retry check (an erasure pending over an hour with no purge job waiting);
- the Node packs of the 20 most asked subjects, rebuilt when over 24 hours old (a no-op when
  nothing changed).

The default is 900 seconds (`KO_TICK_SECS`; 0 is off, 30 to 86400 otherwise): a scheduled skill
runs within a quarter hour of its cron time, a connector is pulled four times an hour, and the
hour of the purge retry and the 24 hours of the pack refresh are both comfortably inside it.

- **A tick with nothing due makes no model call.** It reads the graph (skills, erasures, popular
  subjects, packs), asks each connector for new pages, and queues nothing else. Model calls come
  only from what it queues: a skill run, and the ingest of sources a sync found.
- **No pile-up.** A tick is queued for a tenant only when the queue lists none queued or leased
  for it (`JobQueue::unfinished`, which the memory and Postgres queues implement), and at most one
  per interval from this process. A slow tick, a stopped worker or a restart over Postgres does
  not stack them. A queue that cannot list would rely on the interval alone.
- **Several processes.** The tenants are those this process serves (`Runtime::served_tenants`: the
  graph is here), so a process never queues a tick for a tenant it cannot run, and each leases
  only its own tenants' jobs. If two processes served one tenant they could both queue a tick at
  once; a tick is idempotent, so that costs one extra pass, not a pile.
- **Suspended tenants** get no tick; a tenant created while the server is up gets one within a
  minute.
- **What the monitor sees (`next_due_at`).** The earliest scheduled work the tick would do: the
  next tick for a tenant with a connector, and the first scheduled skill that falls due within the
  look-ahead (the wake interval, or seven days with none), no earlier than the next tick. The tick
  timer by itself is not reported. The skill's time is found by asking `SkillEngine::due` at
  sampled times and narrowing to a minute, because the worker offers no "next due" question;
  a tenant with no scheduled skill costs one graph read, and the answer is reused for a minute.
- **With a connector, set `KO_TICK_SECS` to at least `KO_WAKE_INTERVAL_SECONDS`** if the Machine
  should sleep between wakes: a sync is due at every tick, so a tick interval shorter than the wake
  keeps the Machine up for good. `ko_api::assemble` configures no connectors today (`NoConnectors`),
  so this applies only to a host that supplies them.
- A scheduled skill whose run keeps failing is due again at every tick and keeps the Machine up
  (when in doubt it stays up); watch the dead-letter log line.

## 5. `/healthz` and the scheduled wake

`GET /healthz` is unauthenticated and now answers

    {"status":"ok","next_due_at":"2026-12-05T14:03:00Z","commit":"196e4846...","built_at":"2026-12-14T10:00:00Z"}

`commit` and `built_at` (spec 0215) say which build answers: the image build sets them from the
build arguments `KO_BUILD_COMMIT` and `KO_BUILD_TIME` (`deploy/fly/Dockerfile.server`), and
`ko-api` reads them at compile time. A local build, or a value that is not a hex commit id or a
UTC time, reports `"unknown"`. They are public on purpose: a commit id and a time, nothing about
any workspace.

`next_due_at` is the earliest time work is due, now (a time that is not later than the request)
when something is queued or running, and `null` when nothing is. Since spec 0104 it also shows the
earliest scheduled work the tick would do (a scheduled skill, a connector sync), as the time it
falls due, when that is within the wake interval. No tenant, id or count. It is
reused for 30 seconds, so it cannot be used to make the server read every graph. A health check or
the scheduled wake calling it is not activity. (Only responses through `serve_with` carry the new
body; `ko_api::router` alone still answers `{"status":"ok"}`.)

**The scheduled wake.** Duties that fall due while the Machine sleeps need a start. Call
`GET /healthz` from any cron, at most `KO_WAKE_INTERVAL_SECONDS` apart (`deploy/fly/wake.sh`;
GitHub Actions `schedule`, a cron host, any monitor). The request starts the Machine through
`auto_start_machines`. A Fly scheduled Machine (`fly machine run --schedule ...`) is another way to
make the same call (**UNVERIFIED**: it is a second Machine that only runs `curl`).

The rule that ties them together: the server stays up when something is due **sooner than** the
wake interval, and exits when everything due is later, because a wake comes first. So a wake
every hour with `KO_EXIT_WHEN_IDLE_SECONDS=300` costs about 5 to 6 minutes of Machine time per
hour when nothing is happening, and work is late by at most one wake interval. With no
`KO_WAKE_INTERVAL_SECONDS` set, **any** known future duty keeps the Machine up. If you set it but
do not run the cron, anything due between now and the next customer request is late.

## 6. How an erasure's purge deadline is kept

The deadline is `KO_ERASURE_PURGE_DAYS` (1 to 365, default 30) after the erasure.

1. The erase request queues the purge and, with the inline worker, runs it before it answers or
   within seconds after. In the normal case the deadline is met in the request.
2. If the purge did not run or failed: the erasure stays pending, and a purgeable pending erasure
   **keeps the Machine from exiting** from the moment it is older than one hour (its retry age;
   until then its own job is in the queue, which also blocks exit). The purge check queues the
   job again and the drain runs it.
3. A Machine that is already asleep is started by the scheduled wake; every start runs the purge
   check before the server may exit. The latest a retry can be is the retry age plus one wake
   interval (one hour plus the wake period).
4. If the deadline itself is nearer than the next wake, the Machine cannot exit until the
   purge is done (the deadline counts as a due time).
5. Not covered: a store that cannot purge, or refuses to on this storage (a bucket without
   conditional writes, section 11). No process can fix that by staying up; admins see
   `overdue` in `GET /v1/admin/erasures`. The purge check logs it at warn every 30 minutes while
   the Machine is up.
6. Not covered either: **backups** (volume snapshots must expire within the period, as in
   `docs/DEPLOY.md`), and a purge that fails every time (then the Machine never exits: it stays up
   retrying, which is the loud outcome).

Tested: `purge_status` and the monitor in `crates/api/tests/idle_exit.rs`. The purge itself on a
real store is `ko-worker`'s and `backends/omnigraph`'s tests; no purge was run on Fly.

## 7. What needs Postgres, and what does not scale to zero

Without `KO_DATABASE_URL` the persistent server still works from its volume: graphs, files, the
vault, the tenant registry (`tenants.json`) and dev-token sign-in. Everything below is lost at
every stop, which with idle exit means after every quiet period:

| Held in memory without Postgres | Consequence on a Machine that stops |
|---|---|
| Job queue | Queued work lost on a SIGTERM; follow-up work after an erasure or ingest may be lost. |
| Cookie sessions | Everyone signs in again after every stop (OIDC). Dev tokens are unaffected. |
| Usage meter | **Daily quotas (`KO_QUOTA_*`) restart at zero after every stop**: they stop limiting anything. |
| One-time download tickets | A link issued before a stop does not open after it. |

So set `KO_DATABASE_URL` for anything beyond a trial. That Postgres:

- **must not scale to zero with the app** and has no always-on home on this setup: use a Postgres
  that is up when the Machine starts (Fly's own Postgres Machines would have to be left
  running; a managed service elsewhere works). The server's start waits for it (migrations run at
  start). **UNVERIFIED on Fly.**
- is the only thing that makes a stop safe for queued work (section 2).

Other things that do not scale to zero or need their own home:

- **Slack.** Slack expects an answer to an event within about three seconds; the first event after
  a stop waits for the cold start (section 8), which can be longer. Slack retries, and the surface
  drops a repeated event, but a Slack workspace is better served by a Machine that stays up.
  **UNVERIFIED.**
- **Scheduled skills and connector syncs** do not run on a timer at all (section 4), asleep or not.
- **OIDC** needs the public URL (`KO_PUBLIC_URL`) to be the Fly hostname; the sign-in itself runs
  on the Machine and works after a cold start.
- **More than one Machine per tenant graph** is not supported, asleep or awake.

## 8. What scale to zero costs

The first request after a stop waits for: Fly to start the Machine, the process to start, the
tenant's graph to open (and the control plane connection, with Postgres). Measured locally by
`scripts/real/idle_exit.sh` (debug build, local disk, Postgres on loopback, shared machine):

| From process start to the first authenticated answer (`GET /v1/threads`) | Local disk | Garage bucket (`KO_GRAPH_ROOT=s3://...`) |
|---|---|---|
| New, empty data (provisions the tenant) | 0.22 to 0.47 s | 0.75 s |
| Data from an earlier run, no queued job | 0.11 to 0.20 s | 0.36 s |
| Data, and a job queued while the server was stopped | 0.16 to 0.17 s (the job then ran and the process exited) | not run |

Two runs of the script, on a shared machine, a debug build, a workspace with one thread in it, Postgres and
Garage on loopback. They are the cost of the process and of opening a tiny tenant, **not** of a real
workspace and **not** of Fly. The job queued at stop time does not delay the first answer: the drain
runs it in the background. The last request to the idle exit took 4.8 to 5.0 s with a 4 s idle period
(the monitor looks every second). SIGTERM to exit: 0.11 s idle, and 6.1 s with a question stream in
flight and a 6 s grace period.

Not measured here: Fly's own Machine start time (the platform's figure applies on top; not checked),
a release build, a real object store, and a workspace beyond a few items. From `docs/spikes/0092-after.md`, the cost
of opening a tenant on a bucket grows with its history: a cold tenant open is 88 requests
(0.3 s on loopback Garage) at 500 items and 593 requests (1 s) at 100,000, about 90 ms per
request on a real bucket if they were serial, and the first search after it builds the text index
(up to 6 s at 100,000 items, debug build). On local disk the open is 40 to 350 ms in the same
spike. With a Machine on a volume you pay Fly's start and the open; with a bucket you pay both
plus the requests.

What it saves: a Machine that is stopped is not billed for CPU and memory (Fly's pricing, not
checked here); the volume and the Postgres are billed all the time.

## 9. What was run for real

`scripts/real/idle_exit.sh` (needs the omnigraph debug binary built, Postgres on `55432`):
a persistent server with idle exit on, graphs on local disk, control plane in a throwaway
database. It checks, with the output printed:

1. start, write a thread, go quiet, **exit 0 by itself**, with the reason in the log;
2. start again, the first request is served, the thread written before is there;
3. a job queued while the server was stopped runs after the restart, and the process then exits;
4. a job nobody can run keeps the process up for three idle periods, and `/healthz` shows a due
   time; removing the job lets it exit;
5. a question stream held open keeps it up; the client leaving keeps it up (detached allowance);
6. SIGTERM with a stream in flight exits 0 after the grace period; SIGTERM when idle exits 0 at once.

The unit and HTTP tests are `crates/api/tests/idle_exit.rs` (injectable clock, no sleeps; the
SIGTERM path is `Shutdown::trigger(StopReason::Terminate)`, which is what the signal listener
calls, so the test process is never signalled).

Step 9 of the script repeats start, write, idle exit and restart with the graphs in a Garage bucket
(`dxflrs/garage:v1.0.1`, `--network host`, container `w103-garage`; `NO_GARAGE=1` skips it): the
thread written before the exit is read back from the bucket after the restart. No purge was run
there (Garage does not enforce conditional writes, section 11).

Not run: any of it on Fly; a purge retry across a stop; SIGTERM while a job is
running (the job's lease and re-offer on Postgres is `ko-control-pg`'s tested behaviour).

## 10. Steps (Omnigraph variant)

These steps are for `deploy/fly/fly.omnigraph.toml` (`ko-server-omnigraph`, graphs on the volume),
which the deploy workflow does not use. Replace `fly.toml` with `fly.omnigraph.toml` in them. The
default deployment is "First deployment" below.

All **UNVERIFIED** against Fly; they are the documented flow as known.

1. Build the images (about 40 minutes cold, `docs/DEPLOY.md` section 3), then the Fly layer:

       docker build -f deploy/docker/Dockerfile.server-omnigraph -t knowledge-ops/server-omnigraph:dev .
       docker build -f deploy/fly/Dockerfile --build-arg BASE_IMAGE=knowledge-ops/server-omnigraph:dev \
         -t registry.fly.io/<app>:<tag> deploy/fly

   The Fly layer exists because a Fly volume is mounted root-owned and the base image runs as
   uid 10001: `deploy/fly/entrypoint.sh` fixes the volume's owner once and drops to 10001.
   **That file and Dockerfile were not built.**
2. Create the app and the volume (one region, one Machine):

       fly apps create <app>
       fly volumes create ko_data --region <region> --size 3 --app <app>

   Edit `app`, `primary_region` in `deploy/fly/fly.toml`.
3. Secrets, **names only here, values from your own secret store** (never in `fly.toml`):

       fly secrets set --app <app> --stage \
         KO_DEV_TOKEN=... ANTHROPIC_API_KEY=... KO_MASTER_KEY=... KO_DATABASE_URL=...
       # with sign-in:  KO_OIDC_CLIENT_SECRET (and KO_OIDC_ISSUER, KO_OIDC_CLIENT_ID,
       #                KO_PUBLIC_URL as plain env in fly.toml)
       # with a bucket: AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY
       # with Slack:    KO_SLACK_SIGNING_SECRET, KO_SLACK_BOT_TOKEN
       # openai:        OPENAI_API_KEY

   `KO_MASTER_KEY` is `openssl rand -base64 32`; losing it makes the vault unreadable.
4. Deploy: `fly deploy --config deploy/fly/fly.toml --image registry.fly.io/<app>:<tag>`; then
   `fly status`, `curl https://<app>.fly.dev/healthz`.
5. Schedule the wake: `APP_URL=https://<app>.fly.dev sh deploy/fly/wake.sh` from a cron with a
   period no longer than `KO_WAKE_INTERVAL_SECONDS`.
6. Check it stops: leave it alone for `KO_EXIT_WHEN_IDLE_SECONDS` and look at `fly status`
   (stopped), then call `/healthz` and watch it start. `fly logs` shows `idle: no request, job
   or due duty; exiting`.
7. Set backup retention at or below `KO_ERASURE_PURGE_DAYS` (`fly volumes snapshots`; Fly keeps
   daily snapshots for a number of days that you must check).

## 11. The `fly.toml`, setting by setting

| Setting | Value | Why | Verified? |
|---|---|---|---|
| `kill_signal` | `SIGTERM` | The server stops gracefully on it. | UNVERIFIED key spelling and default |
| `kill_timeout` | `30s` | Above `KO_SHUTDOWN_GRACE_SECONDS` (25). | UNVERIFIED unit and maximum |
| `[[mounts]]` | `ko_data` at `/data` | Graphs, registry, files, vault on a volume. | UNVERIFIED |
| `http_service.auto_stop_machines` | `"off"` | The app decides (section 3). | UNVERIFIED value form (`"off"` vs `false`) |
| `http_service.auto_start_machines` | `true` | The next request starts the Machine. | UNVERIFIED for a Machine that exited by itself |
| `http_service.min_machines_running` | `0` | Nothing is kept running by the platform. | UNVERIFIED (no effect with auto stop off) |
| `[[http_service.checks]]` `/healthz`, 30 s | | Does not start a Machine; the app does not count it as activity. | UNVERIFIED that checks never keep a Machine up |
| `[[restart]] policy` | `on-failure` | Exit 0 stays stopped; a crash restarts. | UNVERIFIED semantics |
| `[deploy] strategy` | `rolling` | One Machine replaced in place. | UNVERIFIED for a single Machine with a volume; with a bucket, check that two Machines never overlap |
| `[[vm]]` | shared, 2 CPU, 2 GB | A starting guess. | NOT measured |
| `[env]` | `KO_*` | See `docs/DEPLOY.md` section 6 and section 2 above. | App side verified |

**The bucket variant** (`KO_GRAPH_ROOT=s3://...` instead of graphs on the volume) is not
verified on Fly's object storage. `docs/DEPLOY.md` section 7 applies: the purge needs conditional
writes (`If-None-Match` / `If-Match`) on the pointer, the server **refuses to purge on a bucket
that does not enforce them** unless `KO_S3_ALLOW_UNCONDITIONAL_POINTER=1` (safe only with one
process per bucket, which this setup is), and Fly's object storage was not tested for it. A
bucket also makes every cold start slower (section 8), and the registry and files still need
`/data`. With a bucket, a deploy that briefly runs two Machines would run two writers.

## 12. Not verified, and not built

- Everything about Fly: the `fly.toml` keys, `auto_start_machines` for a Machine that exited, the
  restart policy, volume ownership and the Fly layer's entrypoint, the cold-start time of the
  platform, billing, a host that is full when a stopped Machine with a volume starts, the cron wake.
- The bucket variant on Fly's object storage or any real S3 or R2 (Garage only).
- A purge retried across a stop; a job cut off by SIGTERM mid-run.
- Tick-driven duties (connector sync, scheduled skills and interviews, pack refresh) now run from
  the scheduled tick (section 4). Not exercised: a real connector, or a tick on a Fly Machine.
- The in-flight tasks listed in section 3, which the server cannot see.
- What the ko-server-omnigraph binary needed from outside spec 0103's lane is done by spec 0104:
  it holds `background_work()` across the reindex, bounds the runtime's shutdown, and
  `ko_api::assemble` passes `KO_JOB_LEASE_SECS` to the Postgres queue. Still open: `deploy/docker/**`
  (`STOPSIGNAL SIGTERM` is the default; for Fly, the root-then-drop entrypoint that
  `deploy/fly/entrypoint.sh` provides).
