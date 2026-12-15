#!/usr/bin/env bash
# Spec 0103: the persistent server stops by itself when idle, and starts again with its data.
#
# Runs a real ko-server-omnigraph (debug build, graphs on local disk, control plane in a
# throwaway Postgres database) and checks, over HTTP and signals:
#   1. start, write, go idle, exit 0 by itself (no request in flight, no job, no duty due)
#   2. start again, first request served, the write is still there; time from start to first answer
#   3. a job queued at stop time runs after the restart; time to first answer with it queued
#   4. a request stream held open keeps the process up past the idle period; after the client
#      leaves, the detached-work allowance keeps it up
#   5. a job nobody can run (tenant not served here) keeps it up; /healthz shows work is due
#   6. SIGTERM: idle exits 0 at once; with a stream in flight it waits for the grace period
#      and exits 0
#   7. (when the Garage image is present; NO_GARAGE=1 skips) the same start, write, idle exit,
#      restart with the graphs in a bucket (KO_GRAPH_ROOT=s3://...) on Garage in Docker
# Prints every measurement. Exits non-zero on any failed check.
#
# Needs: curl, jq, python3, openssl, psql, and a built
#   (cd backends/omnigraph && CARGO_INCREMENTAL=0 cargo build --bin ko-server-omnigraph)
# Ports 39900..39999 only (BASE_PORT, default 39910); the container is named w103-garage (host network). Postgres on 127.0.0.1:55432 (user ko, trust
# auth): the script makes the database ko_w103 and drops it at the end. Nothing here touches a
# network beyond loopback, and no model is called (the model URL is a local socket that never
# answers, which is what holds the stream open).
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SERVER_BIN="${SERVER_BIN:-$ROOT/backends/omnigraph/target/debug/ko-server-omnigraph}"
BASE="${BASE_PORT:-39910}"
SERVER_PORT=$((BASE + 1))
HOLD_PORT=$((BASE + 2))
PG_HOST="${PG_HOST:-127.0.0.1}"; PG_PORT="${PG_PORT:-55432}"; PG_USER="${PG_USER:-ko}"
DB="ko_w103"
WORK="${W103_WORK:-$(mktemp -d /tmp/w103-idle.XXXXXX)}"
TOKEN="dev-$(openssl rand -hex 12)"
IDLE_AFTER="${IDLE_AFTER:-4}"          # KO_EXIT_WHEN_IDLE_SECONDS
GRACE="${GRACE:-6}"                    # KO_SHUTDOWN_GRACE_SECONDS
SERVER_PID=""; HOLD_PID=""
DATA_DIR=""
EXTRA_ENV=()
GARAGE_IMAGE="${GARAGE_IMAGE:-dxflrs/garage:v1.0.1}"; GARAGE="w103-garage"
FAILED=0
T_BUCKET_EMPTY="" T_BUCKET_DATA=""
T_FIRST_EMPTY="" T_FIRST_DATA="" T_FIRST_JOB="" T_IDLE_EXIT="" T_TERM_IDLE="" T_TERM_BUSY=""

say()  { printf '\n== %s\n' "$*"; }
note() { printf '   %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; FAILED=1; tail -n 25 "$WORK/server.log" 2>/dev/null | sed 's/^/   | /' >&2; cleanup; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || { echo "missing tool: $1" >&2; exit 2; }; }
now()  { date +%s.%N; }
since() { python3 -c "print(round($(now) - $1, 2))"; }
psql_() { psql -h "$PG_HOST" -p "$PG_PORT" -U "$PG_USER" -X -q -t -A "$@"; }

cleanup() {
  if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then kill -KILL "$SERVER_PID" 2>/dev/null; fi
  if [ -n "$HOLD_PID" ] && kill -0 "$HOLD_PID" 2>/dev/null; then kill "$HOLD_PID" 2>/dev/null; fi
  docker rm -f "$GARAGE" >/dev/null 2>&1
  psql_ -d postgres -c "DROP DATABASE IF EXISTS $DB WITH (FORCE)" >/dev/null 2>&1
  if [ -z "${KEEP_WORK:-}" ]; then rm -rf "$WORK"; fi
}
trap 'cleanup' EXIT

for t in curl jq python3 openssl psql; do need "$t"; done
[ -x "$SERVER_BIN" ] || { echo "build first: (cd backends/omnigraph && CARGO_INCREMENTAL=0 cargo build --bin ko-server-omnigraph)" >&2; exit 2; }
export NO_PROXY="127.0.0.1,localhost${NO_PROXY:+,$NO_PROXY}" no_proxy="127.0.0.1,localhost${no_proxy:+,$no_proxy}"
DATA_DIR="$WORK/data"
mkdir -p "$DATA_DIR" "$WORK/vault"
openssl rand -base64 32 > "$WORK/master.key"

psql_ -d postgres -c "DROP DATABASE IF EXISTS $DB WITH (FORCE)" >/dev/null || fail "cannot reach Postgres on $PG_HOST:$PG_PORT"
psql_ -d postgres -c "CREATE DATABASE $DB" >/dev/null || fail "cannot create $DB"
PGURL="postgres://$PG_USER@$PG_HOST:$PG_PORT/$DB"

# A socket that accepts and never answers: the "model", so a question stays in flight.
python3 -I - "$HOLD_PORT" > "$WORK/hold.log" 2>&1 <<'PY' &
import socket, sys, threading, time
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", int(sys.argv[1]))); s.listen(16)
keep = []
while True:
    c, _ = s.accept(); keep.append(c)
PY
HOLD_PID=$!

api() { # method path [curl args...]
  local m="$1" p="$2"; shift 2
  curl -sS --noproxy '*' --max-time 30 -X "$m" -H "Authorization: Bearer $TOKEN" "$@" "http://127.0.0.1:$SERVER_PORT$p"
}

start_server() { # [extra env...]: starts the server, sets SERVER_PID and START_AT
  START_AT="$(now)"
  env \
    KO_DATA_DIR="$DATA_DIR" KO_BIND="127.0.0.1:$SERVER_PORT" KO_DEV_TOKEN="$TOKEN" \
    KO_DEV_TENANT=idle KO_DEV_ADMIN_EMAIL=admin@idle.example \
    KO_VAULT_DIR="$WORK/vault" KO_MASTER_KEY="$(cat "$WORK/master.key")" \
    KO_DATABASE_URL="$PGURL" KO_JOB_POLL_SECS=1 \
    KO_PROVIDER=openai KO_MODEL=none KO_OPENAI_BASE_URL="http://127.0.0.1:$HOLD_PORT" OPENAI_API_KEY=placeholder \
    KO_EXIT_WHEN_IDLE_SECONDS="$IDLE_AFTER" KO_WAKE_INTERVAL_SECONDS=3600 KO_SHUTDOWN_GRACE_SECONDS="$GRACE" \
    RUST_LOG="${RUST_LOG:-info,ko_api=debug}" "${EXTRA_ENV[@]}" "$@" \
    "$SERVER_BIN" >> "$WORK/server.log" 2>&1 &
  SERVER_PID=$!
}

first_answer() { # waits for the first authenticated read; prints seconds since START_AT
  local out
  for _ in $(seq 1 1200); do
    kill -0 "$SERVER_PID" 2>/dev/null || fail "the server exited before it answered"
    if out="$(api GET /v1/threads 2>/dev/null)" && printf '%s' "$out" | jq -e . >/dev/null 2>&1; then
      since "$START_AT"; return 0
    fi
    sleep 0.05
  done
  fail "no answer within 60 s"
}

wait_exit() { # seconds-limit -> sets EXIT_CODE; returns 1 if still running at the limit
  local limit="$1" i=0
  while kill -0 "$SERVER_PID" 2>/dev/null; do
    sleep 0.1; i=$((i + 1))
    [ "$i" -lt $((limit * 10)) ] || return 1
  done
  wait "$SERVER_PID"; EXIT_CODE=$?; SERVER_PID=""
  return 0
}

healthz() { curl -sS --noproxy '*' --max-time 5 "http://127.0.0.1:$SERVER_PORT/healthz"; }

# ---------------------------------------------------------------------------------------------
say "1. first start (new data directory, new database): provisions the tenant, then a write"
start_server
T_FIRST_EMPTY="$(first_answer)"
note "start to first answer, empty data directory (provisions the tenant): ${T_FIRST_EMPTY}s"
H="$(healthz)"
note "/healthz: $H"
printf '%s' "$H" | jq -e '.status == "ok" and (keys == ["built_at", "commit", "next_due_at", "status"]) and (.commit | type == "string") and (.built_at | type == "string")' >/dev/null || fail "/healthz must be {status, next_due_at, commit, built_at} and nothing else"
THREAD="$(api POST /v1/threads -H 'Content-Type: application/json' -d '{"title":"written before the idle exit"}')"
THREAD_ID="$(printf '%s' "$THREAD" | jq -r '.id // empty')"
[ -n "$THREAD_ID" ] || { echo "$THREAD"; fail "could not write a thread"; }
note "wrote thread $THREAD_ID"
TENANT_ID="$(psql_ -d "$DB" -c "SELECT id FROM tenants ORDER BY created_at LIMIT 1" 2>/dev/null)"
[ -n "$TENANT_ID" ] || TENANT_ID="$(psql_ -d "$DB" -c "SELECT id FROM tenants LIMIT 1")"
[ -n "$TENANT_ID" ] || fail "no tenant row in Postgres"
note "tenant $TENANT_ID"

say "2. idle: no request, no job, nothing due -> the process exits 0 by itself"
LAST="$(now)"
if ! wait_exit $((IDLE_AFTER * 6 + 20)); then fail "the server did not exit by itself"; fi
T_IDLE_EXIT="$(since "$LAST")"
[ "$EXIT_CODE" = 0 ] || fail "exit code $EXIT_CODE, expected 0"
note "exited 0, ${T_IDLE_EXIT}s after the last request (idle period ${IDLE_AFTER}s, look every 1 s)"
grep -q "idle: no request, job or due duty" "$WORK/server.log" || fail "the log does not say why it exited"

say "3. start again on the same data: the first request is served and the write is there"
start_server
T_FIRST_DATA="$(first_answer)"
note "start to first answer, data on disk, no queued job: ${T_FIRST_DATA}s"
api GET /v1/threads | jq -e --arg id "$THREAD_ID" '[.. | objects | select(.id? == $id)] | length >= 1' >/dev/null || fail "the thread written before the exit is gone"
note "the thread written before the exit is there"
wait_exit $((IDLE_AFTER * 6 + 20)) || fail "the server did not exit again"
[ "$EXIT_CODE" = 0 ] || fail "second exit code $EXIT_CODE"
note "exited 0 again"

say "4. a job queued at stop time runs after the restart (Postgres queue)"
psql_ -d "$DB" -c "INSERT INTO jobs (tenant_id, payload) VALUES ('$TENANT_ID', '{\"Reindex\":{\"tenant\":\"$TENANT_ID\"}}')" >/dev/null || fail "cannot queue a job"
note "queued while the server was stopped: $(psql_ -d "$DB" -c "SELECT count(*) FROM jobs WHERE state IN ('queued','leased')") job"
start_server
T_FIRST_JOB="$(first_answer)"
note "start to first answer with a job queued: ${T_FIRST_JOB}s"
for _ in $(seq 1 100); do
  [ "$(psql_ -d "$DB" -c "SELECT count(*) FROM jobs WHERE state IN ('queued','leased')")" = 0 ] && break
  sleep 0.1
done
[ "$(psql_ -d "$DB" -c "SELECT count(*) FROM jobs")" = 0 ] || fail "the queued job did not run after the restart"
note "the job ran and left the queue"
wait_exit $((IDLE_AFTER * 6 + 20)) || fail "the server did not exit after the job"
[ "$EXIT_CODE" = 0 ] || fail "exit code $EXIT_CODE"
note "exited 0 after the job was done"

say "5. a job nobody here can run keeps it up (a queue that cannot be emptied is never 'idle')"
psql_ -d "$DB" -c "INSERT INTO jobs (tenant_id, payload) VALUES ('00000000-0000-4000-8000-0000000000aa', '{\"Reindex\":{\"tenant\":\"00000000-0000-4000-8000-0000000000aa\"}}')" >/dev/null
start_server
first_answer >/dev/null
sleep $((IDLE_AFTER * 3 + 2))
kill -0 "$SERVER_PID" 2>/dev/null || fail "the server exited with a job still queued"
note "still up $((IDLE_AFTER * 3 + 2)) s after start (idle period ${IDLE_AFTER}s) with a job in the queue"
grep -q "jobs_queued_or_leased" "$WORK/server.log" || fail "the debug log does not say why it stays up"
note "debug log: $(grep -m1 'jobs_queued_or_leased' "$WORK/server.log" | sed 's/\x1b\[[0-9;]*m//g' | grep -o 'staying up.*' | head -c 160)"
H="$(healthz)"; note "/healthz while work is queued: $H"
printf '%s' "$H" | jq -e '.next_due_at != null' >/dev/null || fail "/healthz shows no due time while a job is queued"
psql_ -d "$DB" -c "DELETE FROM jobs" >/dev/null
LAST="$(now)"
wait_exit $((IDLE_AFTER * 6 + 20)) || fail "the server did not exit once the queue was empty"
[ "$EXIT_CODE" = 0 ] || fail "exit code $EXIT_CODE"
note "queue emptied: exited 0 after $(since "$LAST") s"

say "6. a stream in flight keeps it up; the client leaving keeps it up for the allowance"
start_server
first_answer >/dev/null
# The question reaches the model URL, which never answers: the stream stays open.
curl -sS --noproxy '*' -N --max-time $((IDLE_AFTER * 3)) -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"question":"What is open?"}' "http://127.0.0.1:$SERVER_PORT/v1/ask" > "$WORK/stream.out" 2>&1 &
CURL_PID=$!
sleep $((IDLE_AFTER * 2 + 1))
kill -0 "$CURL_PID" 2>/dev/null || { cat "$WORK/stream.out" | head -c 400; fail "the question ended before the idle period passed (the test needs it open)"; }
kill -0 "$SERVER_PID" 2>/dev/null || fail "the server exited while a stream was open"
note "stream open for $((IDLE_AFTER * 2 + 1)) s (idle period ${IDLE_AFTER}s): the server is still up"
wait "$CURL_PID" 2>/dev/null
sleep $((IDLE_AFTER + 2))
kill -0 "$SERVER_PID" 2>/dev/null || fail "the server exited right after the client left a question running"
note "client left; $((IDLE_AFTER + 2)) s later it is still up (the engine task may still be running; held for 300 s)"
grep -q "detached_work_may_be_running" "$WORK/server.log" || fail "the debug log does not name the detached-work hold"

say "7. SIGTERM with the question still running: waits for the grace period, then exits 0"
# A new stream, opened now and held; the previous one is already gone.
curl -sS --noproxy '*' -N --max-time 120 -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"question":"What is open now?"}' "http://127.0.0.1:$SERVER_PORT/v1/ask" > "$WORK/stream2.out" 2>&1 &
CURL2=$!
sleep 1
kill -TERM "$SERVER_PID"
TERM_AT="$(now)"
wait_exit $((GRACE + 15)) || fail "SIGTERM did not stop the server within the grace period"
T_TERM_BUSY="$(since "$TERM_AT")"
kill "$CURL2" 2>/dev/null; wait "$CURL2" 2>/dev/null
[ "$EXIT_CODE" = 0 ] || fail "exit code $EXIT_CODE after SIGTERM, expected 0"
note "SIGTERM with a stream in flight: exited 0 after ${T_TERM_BUSY}s (grace ${GRACE}s)"
grep -q "requests were still in flight when the grace period ended" "$WORK/server.log" || fail "the log does not report the cut-off request"

say "8. SIGTERM with nothing in flight: exits 0 at once"
start_server KO_EXIT_WHEN_IDLE_SECONDS=
first_answer >/dev/null
TERM_AT="$(now)"
kill -TERM "$SERVER_PID"
wait_exit 20 || fail "SIGTERM did not stop an idle server"
T_TERM_IDLE="$(since "$TERM_AT")"
[ "$EXIT_CODE" = 0 ] || fail "exit code $EXIT_CODE after SIGTERM"
note "SIGTERM, idle: exited 0 after ${T_TERM_IDLE}s"

# ---------------------------------------------------------------------------------------------
if [ -z "${NO_GARAGE:-}" ] && command -v docker >/dev/null 2>&1 && docker image inspect "$GARAGE_IMAGE" >/dev/null 2>&1; then
  say "9. graphs in a bucket (Garage $GARAGE_IMAGE, KO_GRAPH_ROOT=s3://...): start, write, idle exit, restart"
  S3_PORT=$((BASE + 3)); RPC_PORT=$((BASE + 4)); ADMIN_PORT=$((BASE + 5)); REGION=garage; BUCKET=ko-graphs
  docker rm -f "$GARAGE" >/dev/null 2>&1
  mkdir -p "$WORK/g/meta" "$WORK/g/data" "$WORK/data-bucket"
  cat > "$WORK/g/garage.toml" <<TOML
metadata_dir = "/meta"
data_dir = "/data"
db_engine = "sqlite"
replication_factor = 1
rpc_bind_addr = "127.0.0.1:$RPC_PORT"
rpc_public_addr = "127.0.0.1:$RPC_PORT"
rpc_secret = "$(openssl rand -hex 32)"

[s3_api]
s3_region = "$REGION"
api_bind_addr = "127.0.0.1:$S3_PORT"

[admin]
api_bind_addr = "127.0.0.1:$ADMIN_PORT"
admin_token = "$(openssl rand -hex 16)"
TOML
  docker run -d --name "$GARAGE" --network host -v "$WORK/g/garage.toml:/etc/garage.toml:ro" \
    -v "$WORK/g/meta:/meta" -v "$WORK/g/data:/data" "$GARAGE_IMAGE" /garage -c /etc/garage.toml server >/dev/null || fail "cannot start Garage"
  g() { docker exec "$GARAGE" /garage -c /etc/garage.toml "$@" 2>>"$WORK/garage-cli.log"; }
  for _ in $(seq 1 60); do g status >/dev/null 2>&1 && break; sleep 1; done
  g status >/dev/null 2>&1 || fail "Garage did not come up"
  NODE="$(g node id 2>/dev/null | head -1 | cut -d@ -f1)"
  g layout assign -z dc1 -c 1G "$NODE" >/dev/null && g layout apply --version 1 >/dev/null || fail "Garage layout"
  KEYOUT="$(g key create ko-key)" || fail "Garage key"
  AK="$(printf '%s\n' "$KEYOUT" | awk '/Key ID/ {print $3}')"; SK="$(printf '%s\n' "$KEYOUT" | awk '/Secret key/ {print $3}')"
  g bucket create "$BUCKET" >/dev/null && g bucket allow --read --write --owner "$BUCKET" --key ko-key >/dev/null || fail "Garage bucket"
  # A new data directory and database: the earlier tenant's graph is on local disk, not in the bucket.
  psql_ -d postgres -c "DROP DATABASE IF EXISTS $DB WITH (FORCE)" >/dev/null && psql_ -d postgres -c "CREATE DATABASE $DB" >/dev/null || fail "cannot recreate $DB"
  DATA_DIR="$WORK/data-bucket"
  EXTRA_ENV=(AWS_ENDPOINT_URL="http://127.0.0.1:$S3_PORT" AWS_REGION="$REGION" AWS_ACCESS_KEY_ID="$AK" AWS_SECRET_ACCESS_KEY="$SK" AWS_ALLOW_HTTP=true KO_GRAPH_ROOT="s3://$BUCKET/graphs")
  start_server
  T_BUCKET_EMPTY="$(first_answer)"
  note "start to first answer, bucket empty (provisions the tenant): ${T_BUCKET_EMPTY}s"
  THREAD="$(api POST /v1/threads -H 'Content-Type: application/json' -d '{"title":"written to the bucket"}')"
  THREAD_ID="$(printf '%s' "$THREAD" | jq -r '.id // empty')"; [ -n "$THREAD_ID" ] || { echo "$THREAD"; fail "could not write a thread to the bucket"; }
  wait_exit $((IDLE_AFTER * 6 + 20)) || fail "the bucket server did not exit by itself"
  [ "$EXIT_CODE" = 0 ] || fail "bucket server exit code $EXIT_CODE"
  note "idle exit with graphs in the bucket: exited 0"
  start_server
  T_BUCKET_DATA="$(first_answer)"
  note "start to first answer, graphs in the bucket, no job: ${T_BUCKET_DATA}s"
  api GET /v1/threads | jq -e --arg id "$THREAD_ID" '[.. | objects | select(.id? == $id)] | length >= 1' >/dev/null || fail "the thread written to the bucket is gone"
  note "the thread written before the exit is read back from the bucket"
  wait_exit $((IDLE_AFTER * 6 + 20)) || fail "the bucket server did not exit again"
  [ "$EXIT_CODE" = 0 ] || fail "bucket server second exit code $EXIT_CODE"
  note "exited 0 again"
  EXTRA_ENV=()
else
  say "9. bucket variant skipped (NO_GARAGE set, or no docker, or $GARAGE_IMAGE not present)"
fi

say "measurements (debug build, local disk, loopback Postgres, one shared machine)"
note "start to first answer, empty data directory:        ${T_FIRST_EMPTY}s"
note "start to first answer, data on disk, no job:        ${T_FIRST_DATA}s"
note "start to first answer, a job queued at stop time:   ${T_FIRST_JOB}s"
note "last request to idle exit (period ${IDLE_AFTER}s):             ${T_IDLE_EXIT}s"
[ -n "$T_BUCKET_EMPTY" ] && note "start to first answer, graphs in a Garage bucket, empty / with data: ${T_BUCKET_EMPTY}s / ${T_BUCKET_DATA}s"
note "SIGTERM to exit, idle / with a stream in flight:    ${T_TERM_IDLE}s / ${T_TERM_BUSY}s (grace ${GRACE}s)"
[ "$FAILED" = 0 ] && echo "idle_exit: all checks passed"
exit "$FAILED"
