#!/usr/bin/env bash
# Spec 0078: ko-server-omnigraph on a real S3 API (Garage in Docker).
#
# Starts Garage, makes a bucket and key, runs the server with KO_GRAPH_ROOT=s3://..., then
# through HTTP: stores a file (its name and text carry a marker), reads it back, restarts the
# server and reads it again, erases the file, and finally lists every object in the bucket and
# searches their bytes for the marker. Exits non-zero on any failure.
#
# Needs: docker (images dxflrs/garage:v1.0.1), curl, jq, python3, openssl, and a built
# backends/omnigraph/target/debug/ko-server-omnigraph (cargo build --bin ko-server-omnigraph).
# Ports 39001..39010 and containers named w78-* are used; override with S3_BASE_PORT / W78_*.
# Spec 0086: every plain read is timed and its S3 requests are counted from Garage's request log;
# the script fails when a plain read of the small workspace takes more than READ_LIMIT_SECS (1).
# The model is only used by the file's text extraction and one question (Z.ai through the
# machine's proxy); set KO_SKIP_MODEL=1 to skip the question.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SERVER_BIN="${SERVER_BIN:-$ROOT/backends/omnigraph/target/debug/ko-server-omnigraph}"
SCAN="$ROOT/scripts/real/s3_scan.py"
IMAGE="${GARAGE_IMAGE:-dxflrs/garage:v1.0.1}"
CONTAINER="w78-garage"
BASE="${S3_BASE_PORT:-39000}"
S3_PORT=$((BASE + 1)); RPC_PORT=$((BASE + 2)); ADMIN_PORT=$((BASE + 3)); SERVER_PORT=$((BASE + 10))
WORK="${W78_WORK:-$(mktemp -d /tmp/w78-s3.XXXXXX)}"
BUCKET="ko-graphs"
PREFIX="graphs"
REGION="garage"
TOKEN="dev-$(openssl rand -hex 12)"
MARKER="ZQX-S3-$(openssl rand -hex 6)"
BODY_MARKER="BODYTEXT-$(openssl rand -hex 6)"
SERVER_PID=""
FAILED=0

say()  { printf '\n== %s\n' "$*"; }
note() { printf '   %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; FAILED=1; cleanup; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || { echo "missing tool: $1" >&2; exit 2; }; }

cleanup() {
  if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
    kill "$SERVER_PID" 2>/dev/null; wait "$SERVER_PID" 2>/dev/null
  fi
  SERVER_PID=""
  docker rm -f "$CONTAINER" >/dev/null 2>&1
  if [ -z "${KEEP_WORK:-}" ]; then rm -rf "$WORK"; fi
}
trap 'cleanup' EXIT

for t in docker curl jq python3 openssl; do need "$t"; done
[ -x "$SERVER_BIN" ] || { echo "build first: (cd backends/omnigraph && cargo build --bin ko-server-omnigraph)" >&2; exit 2; }
mkdir -p "$WORK/meta" "$WORK/data" "$WORK/server" "$WORK/vault"
export NO_PROXY="127.0.0.1,localhost${NO_PROXY:+,$NO_PROXY}" no_proxy="127.0.0.1,localhost${no_proxy:+,$no_proxy}"

# ---- Garage ---------------------------------------------------------------------------------
say "Garage ($IMAGE) on 127.0.0.1:$S3_PORT"
docker rm -f "$CONTAINER" >/dev/null 2>&1
cat > "$WORK/garage.toml" <<TOML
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
docker run -d --name "$CONTAINER" --network host -e RUST_LOG=garage_api=info \
  -v "$WORK/garage.toml:/etc/garage.toml:ro" -v "$WORK/meta:/meta" -v "$WORK/data:/data" \
  "$IMAGE" /garage -c /etc/garage.toml server >/dev/null || fail "cannot start Garage"
g() { docker exec "$CONTAINER" /garage -c /etc/garage.toml "$@" 2>>"$WORK/garage-cli.log"; }
for _ in $(seq 1 60); do g status >/dev/null 2>&1 && break; sleep 1; done
g status >/dev/null 2>&1 || { docker logs "$CONTAINER" 2>&1 | tail -20; fail "Garage did not come up"; }
NODE="$(g node id 2>/dev/null | head -1 | cut -d@ -f1)"
[ -n "$NODE" ] || fail "no node id"
g layout assign -z dc1 -c 1G "$NODE" >/dev/null || fail "layout assign"
g layout apply --version 1 >/dev/null || fail "layout apply"
KEYOUT="$(g key create ko-key)" || fail "key create"
AK="$(printf '%s\n' "$KEYOUT" | awk '/Key ID/ {print $3}')"
SK="$(printf '%s\n' "$KEYOUT" | awk '/Secret key/ {print $3}')"
[ -n "$AK" ] && [ -n "$SK" ] || fail "cannot read the new key"
g bucket create "$BUCKET" >/dev/null || fail "bucket create"
g bucket allow --read --write --owner "$BUCKET" --key ko-key >/dev/null || fail "bucket allow"
note "bucket $BUCKET, key $AK (Garage's own key, local only), region $REGION"
note "$(docker run --rm --entrypoint /garage "$IMAGE" --version 2>/dev/null | head -1)"

export S3_ENDPOINT="http://127.0.0.1:$S3_PORT" S3_REGION="$REGION" S3_BUCKET="$BUCKET" \
       S3_ACCESS_KEY="$AK" S3_SECRET_KEY="$SK"

say "what the engine needs from the server (conditional writes, deletes), probed directly"
PROBE_FAILED=0
python3 -I "$SCAN" probe || PROBE_FAILED=1
[ "$PROBE_FAILED" = 0 ] || note "FINDING: this server does not enforce the conditional writes of the pointer (see above); continuing to see what else works"

# Garage logs one line per request ("<peer> GET /<bucket>/<key>"); count those after a mark.
s3_mark() { docker logs "$CONTAINER" 2>&1 | wc -l; }
s3_since() { # mark -> "N requests (GET a, HEAD b, ...)" since that mark
  docker logs "$CONTAINER" 2>&1 | tail -n +"$(($1 + 1))" | sed 's/\x1b\[[0-9;]*m//g' \
    | grep -oE "[0-9.]+:[0-9]+ (GET|HEAD|PUT|POST|DELETE) /$BUCKET/" | awk '{print $2}' | sort | uniq -c \
    | awk '{t += $1; s = s (s ? ", " : "") $2 " " $1} END {printf "%d requests (%s)\n", t, (s ? s : "none")}'
}
# ---- the server -----------------------------------------------------------------------------
[ -f "$WORK/master.key" ] || openssl rand -base64 32 > "$WORK/master.key"
start_server() {
  env \
    AWS_ENDPOINT_URL="$S3_ENDPOINT" AWS_REGION="$REGION" AWS_ACCESS_KEY_ID="$AK" \
    AWS_SECRET_ACCESS_KEY="$SK" AWS_ALLOW_HTTP=true \
    KO_DATA_DIR="$WORK/server" KO_GRAPH_ROOT="s3://$BUCKET/$PREFIX" \
    KO_BIND="127.0.0.1:$SERVER_PORT" KO_DEV_TOKEN="$TOKEN" KO_DEV_TENANT=s3 \
    KO_DEV_ADMIN_EMAIL=admin@s3.example KO_VAULT_DIR="$WORK/vault" KO_MASTER_KEY="$(cat "$WORK/master.key")" \
    KO_PROVIDER=openai KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4 \
    KO_MODEL=glm-5.4 KO_MODEL_THINKING=off OPENAI_API_KEY=placeholder \
    ${ALLOW_UNCOND:+KO_S3_ALLOW_UNCONDITIONAL_POINTER=1} RUST_LOG=info \
    "$SERVER_BIN" >> "$WORK/server.log" 2>&1 &
  SERVER_PID=$!
  for _ in $(seq 1 120); do
    kill -0 "$SERVER_PID" 2>/dev/null || { tail -20 "$WORK/server.log"; fail "the server exited"; }
    M0="$(s3_mark)"
    FIRST="$(curl -s -o /dev/null -w '%{time_total}' -H "Authorization: Bearer $TOKEN" "http://127.0.0.1:$SERVER_PORT/v1/files")" && {
      # The first read of a process opens the tenant's graph over the network (a cold read).
      note "first GET /v1/files after the start: ${FIRST}s, $(s3_since "$M0")"
      return 0
    }
    sleep 1
  done
  tail -20 "$WORK/server.log"; fail "the server did not answer"
}
stop_server() {
  kill "$SERVER_PID" 2>/dev/null; wait "$SERVER_PID" 2>/dev/null; SERVER_PID=""
}
api() { # method path [curl args...]
  local m="$1" p="$2"; shift 2
  curl -sS --max-time 300 -X "$m" -H "Authorization: Bearer $TOKEN" "$@" "http://127.0.0.1:$SERVER_PORT$p"
}

say "start ko-server-omnigraph with KO_GRAPH_ROOT=s3://$BUCKET/$PREFIX"
start_server
note "up (pid $SERVER_PID)"

# ---- store ----------------------------------------------------------------------------------
say "store a file whose name and text carry $MARKER"
printf 'Payment terms for %s are net 45 days. %s is in the body.\n' "$MARKER" "$BODY_MARKER" > "$WORK/note.txt"
UP="$(api POST /v1/files -F placement=company -F "file=@$WORK/note.txt;filename=$MARKER-terms.txt;type=text/plain")"
FILE_ID="$(printf '%s' "$UP" | jq -r '.id // empty')"
[ -n "$FILE_ID" ] || { echo "$UP"; fail "upload failed"; }
note "uploaded file $FILE_ID: $(printf '%s' "$UP" | jq -c '{name,status:(.status // .state // null)}')"
for _ in $(seq 1 60); do
  TXT="$(api GET "/v1/files/$FILE_ID/text")"
  printf '%s' "$TXT" | grep -q "$MARKER" && break
  sleep 1
done
printf '%s' "$TXT" | grep -q "$MARKER" || { echo "$TXT" | head -c 400; fail "file text not readable before restart"; }
note "file text read back through the API"

say "objects in the bucket now, and a search for the marker (it must be found, or the later search proves nothing)"
python3 -I "$SCAN" list --prefix "$PREFIX/" --limit 12
python3 -I "$SCAN" scan --prefix "$PREFIX/" --expect-present "$MARKER" || fail "marker not found in the bucket after the write: the scan cannot prove anything"

if [ -z "${KO_SKIP_MODEL:-}" ]; then
  say "ask once (model call through Z.ai)"
  ASK="$(api POST /v1/ask -H 'Content-Type: application/json' -d '{"question":"What are the payment terms?"}' | head -c 1500)"
  note "answer stream: $(printf '%s' "$ASK" | tr '\n' ' ' | head -c 400)"
fi

# ---- restart --------------------------------------------------------------------------------
say "stop the server, start it again on the same bucket"
stop_server
start_server
note "up again (pid $SERVER_PID)"
TXT="$(api GET "/v1/files/$FILE_ID/text")"
printf '%s' "$TXT" | grep -q "$MARKER" || { echo "$TXT" | head -c 400; fail "file text lost after restart"; }
LIST="$(api GET "/v1/files?q=$MARKER")"
[ "$(printf '%s' "$LIST" | jq '[.items[]?] | length')" -ge 1 ] || { echo "$LIST" | head -c 400; fail "file list lost after restart"; }
note "after the restart the file and its text are read from the bucket"
SEARCH="$(api GET "/v1/search?q=$MARKER&limit=5")"
note "search for the marker: $(printf '%s' "$SEARCH" | jq -c '[.results // .hits // .nodes // [] | length]' 2>/dev/null)"

# ---- erase and purge ------------------------------------------------------------------------
# Erasing makes the source unreadable at once; the purge then rewrites the old versions that
# still hold its text. Phase A runs with the default guard; phase B (only when the probe showed
# the server ignores conditional writes) restarts with the explicit opt-in.
READ_LIMIT_SECS="${READ_LIMIT_SECS:-1}"
no_pending() { api GET /v1/admin/erasures | jq -e '[.erasures[] | select(.purge.state != "done")] | length == 0' >/dev/null; }
say "baseline read latency before any erasure (spec 0082, 0086)"
note "BEFORE spec 0086 (Garage v1.0.1 on this machine, one file in the workspace): GET /v1/files 4.9 to 5.5 s and 442 S3 requests (GET 189, HEAD 253: node tables opened cold for every read); GET /v1/admin/erasures 3.2 s and 294 requests"
BASE_SECS=0
for what in "GET /v1/admin/erasures" "GET /v1/files" "GET /v1/files" "GET /v1/admin/erasures"; do
  M0="$(s3_mark)"
  T0="$(date +%s.%N)"; api ${what%% *} "${what#* }" >/dev/null; T1="$(date +%s.%N)"
  BASE_SECS="$(python3 -c "print(round($T1 - $T0, 3))")"
  note "timing: $what ${BASE_SECS}s, $(s3_since "$M0")"
  python3 -c "import sys; sys.exit(0 if $BASE_SECS <= $READ_LIMIT_SECS else 1)" || fail "a plain read took ${BASE_SECS}s (limit ${READ_LIMIT_SECS}s): $what"
done
note "every plain read is within ${READ_LIMIT_SECS}s (spec 0086)"
if [ "$PROBE_FAILED" != 0 ]; then
  say "erase the file with the default guard on: a server that ignores If-None-Match/If-Match must refuse the purge"
  ER0="$(api DELETE "/v1/files/$FILE_ID")"
  note "erase response: $(printf '%s' "$ER0" | head -c 300)"
  [ "$(printf '%s' "$ER0" | jq -r '.erased')" = "true" ] || fail "erase refused"
  [ "$(printf '%s' "$ER0" | jq -r '.purge.state')" != "done" ] || fail "the purge ran on a server that does not enforce conditional writes"
  [ "$(printf '%s' "$ER0" | jq -r '.purge.blocked // empty')" = "storage_cannot_purge_safely" ] || fail "the erase response does not say the purge is blocked: $(printf '%s' "$ER0" | jq -c '.purge')"
  note "erase response says blocked: $(printf '%s' "$ER0" | jq -c '.purge')"
  # The listing shows it too, answers fast, and does not carry a path or bucket name (spec 0082).
  LIST_T0="$(date +%s.%N)"
  LIST0="$(api GET /v1/admin/erasures)"
  LIST_T1="$(date +%s.%N)"
  LIST_SECS="$(python3 -c "print(round($LIST_T1 - $LIST_T0, 3))")"
  printf '%s' "$LIST0" | jq -e '[.erasures[] | select(.purge.blocked == "storage_cannot_purge_safely" and .purge.state != "done")] | length >= 1' >/dev/null || fail "GET /v1/admin/erasures does not show blocked: $(printf '%s' "$LIST0" | head -c 400)"
  printf '%s' "$LIST0" | grep -qE "$BUCKET|$PREFIX/|s3://" && fail "the erasure listing names the bucket or a path"
  note "GET /v1/admin/erasures shows blocked, answered in ${LIST_SECS}s: $(printf '%s' "$LIST0" | jq -c '[.erasures[] | .purge | {state, blocked}]')"
  # The listing must cost what any other read costs here, not more because a purge was refused.
  python3 -c "import sys; sys.exit(0 if $LIST_SECS < 2 * $BASE_SECS + 1 else 1)" || fail "the erasure listing took ${LIST_SECS}s against ${BASE_SECS}s for a plain read while the purge is refused"
  # Where the time goes (spec 0082): the same listing again, and a plain read for comparison.
  for what in "GET /v1/admin/erasures" "GET /v1/files" "GET /v1/admin/erasures"; do
    T0="$(date +%s.%N)"; api ${what%% *} "${what#* }" >/dev/null; T1="$(date +%s.%N)"
    note "timing: $what $(python3 -c "print(round($T1 - $T0, 3))")s"
  done
  note "purge not done, as designed. Looking for the erased text in the bucket (it is expected to remain in old versions):"
  python3 -I "$SCAN" scan --prefix "$PREFIX/" "$MARKER" || fail "scan failed"
  say "restart with KO_S3_ALLOW_UNCONDITIONAL_POINTER=1 (one server process on this bucket)"
  stop_server
  ALLOW_UNCOND=1
  start_server
  note "the purge queue is in memory: the refused purge is not retried after a restart, so the next erasure's purge also rewrites it"
  say "erase a second file; its purge rewrites every erased version"
else
  say "erase the file (the server runs the purge queue inline)"
fi
if [ "$PROBE_FAILED" != 0 ]; then
  MARKER_B="ZQX-S3B-$(openssl rand -hex 6)"
  printf 'The notice period for %s is 30 days.\n' "$MARKER_B" > "$WORK/note_b.txt"
  UPB="$(api POST /v1/files -F placement=company -F "file=@$WORK/note_b.txt;filename=$MARKER_B.txt;type=text/plain")"
  FILE_B="$(printf '%s' "$UPB" | jq -r '.id // empty')"
  [ -n "$FILE_B" ] || { echo "$UPB"; fail "second upload failed"; }
  ER="$(api DELETE "/v1/files/$FILE_B")"
else
  ER="$(api DELETE "/v1/files/$FILE_ID")"
fi
note "erase response: $(printf '%s' "$ER" | head -c 300)"
[ "$(printf '%s' "$ER" | jq -r '.erased')" = "true" ] || fail "erase refused"
[ "$(printf '%s' "$ER" | jq -r '.purge.state')" = "done" ] || fail "purge is not done: $(printf '%s' "$ER" | jq -c '.purge')"
no_pending || note "(an earlier erasure still shows pending: $(api GET /v1/admin/erasures | jq -c '[.erasures[] | .purge.state]'))"

say "objects in the bucket after the purge, searched for the erased text"
python3 -I "$SCAN" list --prefix "$PREFIX/" --limit 6
python3 -I "$SCAN" scan --prefix "" --expect-absent "$MARKER" "net 45" "$BODY_MARKER" ${MARKER_B:+"$MARKER_B"} || fail "erased text is still in the bucket"

say "a restart after the purge still reads the graph"
stop_server
start_server
api GET /v1/admin/erasures | jq -e '.erasures | length >= 1' >/dev/null || fail "erasure list lost after the purge and restart"
api GET /v1/files | jq -e '(.items // []) | length == 0' >/dev/null || fail "an erased file is still listed"
note "ok"

say "second purge: the pointer is replaced (If-Match path), the old generation deleted"
TENANT_DIR="$(python3 -I "$SCAN" list --prefix "$PREFIX/" | awk '/graph.current/ {print $2}' | sed 's|/graph.current||')"
[ -n "$TENANT_DIR" ] || fail "no graph.current in the bucket"
P1="$(python3 -I "$SCAN" cat --prefix "$TENANT_DIR/graph.current" | head -1)"
note "pointer after the first purge: $P1"
[ "$(python3 -I "$SCAN" count --prefix "$TENANT_DIR/graph.omni/")" = "0" ] || fail "the first generation (graph.omni) is still in the bucket"
MARKER2="ZQX-S3C-$(openssl rand -hex 6)"
printf 'The renewal date for %s is June 1.\n' "$MARKER2" > "$WORK/note2.txt"
UP2="$(api POST /v1/files -F placement=company -F "file=@$WORK/note2.txt;filename=$MARKER2.txt;type=text/plain")"
FILE2="$(printf '%s' "$UP2" | jq -r '.id // empty')"
[ -n "$FILE2" ] || { echo "$UP2"; fail "third upload failed"; }
python3 -I "$SCAN" scan --prefix "$PREFIX/" --expect-present "$MARKER2" || fail "marker not in the bucket before its erasure"
ER2="$(api DELETE "/v1/files/$FILE2")"
[ "$(printf '%s' "$ER2" | jq -r '.purge.state')" = "done" ] || fail "second purge is not done: $(printf '%s' "$ER2" | head -c 300)"
P2="$(python3 -I "$SCAN" cat --prefix "$TENANT_DIR/graph.current" | head -1)"
note "pointer after the second purge: $P2"
[ "$P1" != "$P2" ] || fail "the pointer did not move"
[ "$(python3 -I "$SCAN" count --prefix "$TENANT_DIR/$P1/")" = "0" ] || fail "the replaced generation $P1 is still in the bucket"
python3 -I "$SCAN" scan --prefix "" --expect-absent "$MARKER2" "$MARKER" || fail "erased text is in the bucket after the second purge"
stop_server
start_server
api GET /v1/admin/erasures | jq -e '.erasures | length >= 2' >/dev/null || fail "erasure list lost after the second purge and restart"
note "ok after a restart"

if [ "$PROBE_FAILED" != 0 ]; then
  say "RESULT: the storage steps passed, but this server does NOT enforce conditional writes (see the probe): the pointer's compare-and-swap is not protected on it, so the purge ran only with KO_S3_ALLOW_UNCONDITIONAL_POINTER=1 (exit 0: every check of the script held, the finding is the server's)"
  exit 0
fi
say "RESULT: every step passed"
