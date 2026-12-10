# 0103: Deploy to Fly with scale to zero

- **Wave:** 48
- **Crates:** `ko-api` (shutdown and idle exit only)
- **Depends on:** 0078, 0084, 0092, 0093
- **Plan reference:** `docs/DEPLOY.md`, `docs/adr/0005-agent-hosts.md`

## Goal

The owner asked whether this can run on Fly and scale to zero. Make it so for a small
deployment: one Machine running the persistent server, stopped when idle, started by the
next request, with nothing lost and no background duty silently skipped.

## Files you own

`deploy/fly/**` (new), `docs/DEPLOY-FLY.md` (new), `scripts/real/idle_exit.sh` (new),
`crates/api/src/serve.rs`, `crates/api/src/idle.rs` (new), `crates/api/tests/idle_exit.rs`
(new), and a one-line module addition in `crates/api/src/lib.rs` (another agent is
editing that file: add your line and nothing else). `deploy/docker/**` is read-only;
report what it needs.

## Behaviour

1. **Shutdown on SIGTERM as well as SIGINT** (today only ctrl-c is handled): stop
   accepting, let in-flight requests and the running job finish within a grace period
   (`KO_SHUTDOWN_GRACE_SECONDS`, default 25), then exit 0. A job cut off by the deadline
   must be one the queue will run again; say which queue backends guarantee that (the
   in-memory queue does not survive a stop: state it and what the Fly setup uses instead).
2. **Idle exit** (`KO_EXIT_WHEN_IDLE_SECONDS`, unset = never): the process exits 0 when,
   for that long, there has been no request in flight (streams count as in flight), the
   job queue is empty with nothing leased, and no background duty is due before the next
   wake (see 3). It logs why it stays up when asked at debug. Fly restarts the Machine on
   the next request (`auto_start_machines`), so the app decides when it is safe to stop
   rather than the proxy guessing.
3. **Duties that need the process when nobody is asking**: list every one by reading the
   code (purge of erased data and its deadline, connector syncs, Slack reply-deletion
   retries, drains, interview follow-ups, anything on a timer) and for each say: does
   it block idle exit, and what wakes the Machine for it. No new route: log, and expose in `/healthz` (unauthenticated, so only a
   timestamp, no tenant detail) the earliest time work is due, and document a scheduled
   wake (a Fly scheduled Machine or any cron calling `/healthz`) so due work is not late
   by more than its interval. An erasure's purge deadline must never be missed because
   the Machine slept: show how.
4. **`deploy/fly/fly.toml`** and notes for: the persistent server image, one Machine,
   a volume for local-disk graphs or a bucket (`KO_GRAPH_ROOT=s3://...`), secrets by
   `fly secrets` (names only), `auto_stop_machines = "off"` with idle exit (or the
   alternative, argued), `auto_start_machines = true`, `min_machines_running = 0`,
   health checks that do not keep it awake, `kill_signal`/`kill_timeout` matching 1.
   State what must not scale to zero or needs its own always-on home (Postgres for
   sessions and the queue; say what works without it), and that more than one Machine
   per tenant graph is not supported.
5. **Measure cold start here** (`scripts/real/idle_exit.sh`, persistent debug server on
   local disk): start, write, go idle, exit 0, start again, first request served, data
   intact, time from start to first answer; with a queued job at stop time (it runs after
   the restart); with a stream open (no exit). Garage for the bucket variant if time
   allows (image `dxflrs/garage:v1.0.1` is present; `--network host`).
6. **Docs** (`docs/DEPLOY-FLY.md`): steps, what scale to zero costs (first request after
   idle waits for start plus tenant open; numbers from 5 and spike 0092), what is not
   verified (nothing here was deployed to Fly; the bucket's conditional-write support on
   Fly's object storage is untested and the server refuses to purge on a bucket without
   it unless told otherwise).

## Acceptance tests

- `crates/api/tests/idle_exit.rs` (injectable clock, no sleeps): exits when idle; does not
  with a request or stream in flight, a queued or leased job, or a duty due sooner than
  the wake interval; SIGTERM path finishes an in-flight request.
- `scripts/real/idle_exit.sh` exits 0 with the measurements printed.
- All `ko-api` tests pass unchanged.
