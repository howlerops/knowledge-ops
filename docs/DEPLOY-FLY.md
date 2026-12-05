# Deploying to Fly with scale to zero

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

## 1. What this is, and what it is not

- **One Machine, one writer.** A tenant's graph, files and index belong to one process
  (`docs/HANDOFF.md`). A second Machine for the same volume or bucket is not supported: do not run
  `fly scale count 2`, do not add regions, do not run two apps on one bucket.
- **The persistent server only.** `ko-server` keeps everything in memory and loses it at exit; it
  refuses `KO_EXIT_WHEN_IDLE_SECONDS`.
- **Postgres is not optional for a useful deployment** (section 7). It needs its own always-on
  home; it does not scale to zero with the server.
- **The first request after a stop is slow** (section 8): the Machine starts, the server starts,
  the tenant's graph opens.

## 2. How the server stops

`ko-server` and `ko-server-omnigraph` both call `ko_api::serve_with`, so both get everything below
(checked: `backends/omnigraph/src/bin/ko-server-omnigraph.rs` has no start path of its own).

| Variable | Default | Meaning |
|---|---|---|
| `KO_SHUTDOWN_GRACE_SECONDS` | `25` (0 to 600) | How long a stop waits for requests in flight and running jobs. |
| `KO_EXIT_WHEN_IDLE_SECONDS` | unset = never (1 to 86400) | Exit 0 after everything below has been quiet this long. |
| `KO_WAKE_INTERVAL_SECONDS` | unset (1 to 604800) | The period of the scheduled wake (section 5). Unset: no wake is promised. |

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
| Postgres (`KO_DATABASE_URL`) | **Yes.** A queued job stays queued. A job leased when the process died is offered again when its lease ends (`KO_JOB_LEASE_SECS`, 300 s by default) and counts as a failed attempt; the third failure dead-letters it. Verified locally for a job queued while the server was stopped (section 9); a job cut off mid-run was not killed in a test. |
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
| **Connector syncs** | `Job::Tick` queues a sync per connector. | n/a | **Nothing schedules `Job::Tick`** (grep the server and both binaries: only tests enqueue it). Syncs run only when an admin calls `POST /v1/connectors/{name}/sync`. |
| **Scheduled skills** (`SkillEngine::due`) | Also driven by `Job::Tick`. | n/a | Same: **they never run on a timer**, scheduled interview invitations included. |
| **Popular pack refresh** (24 h) | Also inside `Job::Tick`. | n/a | Same. |
| **Postgres lease expiry** | A job leased by a dead process is offered again after `KO_JOB_LEASE_SECS`. | Yes: a leased job counts. | The next start after the lease ends, or the Machine staying up. |

**Finding for the lead:** `docs/DEPLOY.md` says a purge "is queued again by the periodic tick", but
nothing in the server enqueued `Job::Tick`, so before this spec nothing ever queued a purge again.
This spec adds only the purge part (the purge check above), not the connector, skill and pack
parts of the tick: starting live connector syncs on a timer is a decision for its own spec.

## 5. `/healthz` and the scheduled wake

`GET /healthz` is unauthenticated and now answers

    {"status":"ok","next_due_at":"2026-12-05T14:03:00Z"}

`next_due_at` is the earliest time work is due, now (a time that is not later than the request)
when something is queued or running, and `null` when nothing is. No tenant, id or count. It is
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

## 10. Steps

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
- Tick-driven duties (connector sync, scheduled skills and interviews, pack refresh): they do not
  run on a timer in any server; this spec does not add that.
- The in-flight tasks listed in section 3, which the server cannot see.
- What the ko-server-omnigraph binary needs from outside this lane:
  1. **`reindex_all` is not registered as background work**, so idle exit may cut the index
     refill short. In `backends/omnigraph/src/bin/ko-server-omnigraph.rs` hold
     `ko_api::background_work()` across the spawned `reindex_all`, as `crates/api/src/main.rs`
     now does.
  2. **`#[tokio::main]`'s runtime waits for blocking tasks at exit.** `ko-server` now uses
     `Runtime::shutdown_timeout(5 s)` after `serve_with` returns; the omnigraph binary should do
     the same, or an engine blocking task could keep the process past Fly's `kill_timeout`.
  3. `deploy/docker/**` (read-only for this spec): optionally `STOPSIGNAL SIGTERM` (the default)
     and, for Fly, the root-then-drop entrypoint that `deploy/fly/entrypoint.sh` provides, if the
     base image is to run on Fly without the extra layer.
  4. `ko_api::assemble` should pass `KO_JOB_LEASE_SECS` to the Postgres queue (named in spec 0075);
     it matters here because it bounds how long a job cut off by a stop waits to be offered again.
