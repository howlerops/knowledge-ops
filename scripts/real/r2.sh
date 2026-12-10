#!/usr/bin/env bash
# Spec 0109: the persistent store on Cloudflare R2 (a measurement, run by hand with the owner's account).
#
#   scripts/real/r2.sh setup            # derive credentials, create the bucket ko-fencing-test (once)
#   scripts/real/r2.sh probe            # point 1: conditional writes, directly, plus a race
#   scripts/real/r2.sh flow             # point 2: scripts/real/s3.sh's flow, default guard on
#   scripts/real/r2.sh fence            # point 3: two server processes on one tenant prefix
#   scripts/real/r2.sh size 500 5000    # point 4: tests/read_cost_at_size.rs against R2
#   scripts/real/r2.sh cleanup          # delete every object and the bucket, show the bucket list
#
# Needs CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID in the environment (never printed, never written).
# The S3 access key id is the token's id (GET /client/v4/accounts/<account>/tokens/verify) and the secret is the
# SHA-256 hex digest of the token value; both are derived here at run time, kept in shell variables that are not
# exported, and handed to a child process only through that one command's environment (`with_s3`, `run_server`).
# Every line printed passes through `mask`, which replaces the account id. The AWS_* variables of the caller's
# environment are removed from the server's environment. Outbound HTTPS uses the session's standard proxy variables
# and CA bundle (/root/.ccr/README.md); TLS verification is never disabled.
# Only the bucket $BUCKET is touched. Ports 39600..39699. Work files live in /var/tmp/ko-r2 (removed by `cleanup`).
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SCAN="$ROOT/scripts/real/r2_scan.py"
W="${KO_R2_WORK:-/var/tmp/ko-r2}"
BIN="$W/bin/ko-server-omnigraph"
BUCKET="ko-fencing-test"
BASEPORT="${KO_R2_PORT:-39600}"
CA="${SSL_CERT_FILE:-/root/.ccr/ca-bundle.crt}"
MIN_FREE_GB=8
PIDS=""
mkdir -p "$W"

# ---- never leak -----------------------------------------------------------------------------------
mask() { sed -u "s/${CLOUDFLARE_ACCOUNT_ID:-@@none@@}/<account>/g; s/[0-9a-f]\{32\}\.r2\.cloudflarestorage\.com/<account>.r2.cloudflarestorage.com/g"; }
exec > >(mask) 2> >(mask >&2)
say()  { printf '\n== %s\n' "$*"; }
note() { printf '   %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
for t in curl jq python3 openssl sha256sum; do command -v "$t" >/dev/null || { echo "missing tool: $t" >&2; exit 2; }; done
[ -n "${CLOUDFLARE_API_TOKEN:-}" ] && [ -n "${CLOUDFLARE_ACCOUNT_ID:-}" ] || { echo "CLOUDFLARE_API_TOKEN / CLOUDFLARE_ACCOUNT_ID are not set" >&2; exit 2; }
free_gb() { df -BG --output=avail / | tail -1 | tr -dc '0-9'; }
[ "$(free_gb)" -ge "$MIN_FREE_GB" ] || fail "only $(free_gb) GB free on / (limit $MIN_FREE_GB)"

# ---- credentials (shell variables only) -----------------------------------------------------------
AK="$(printf 'header = "Authorization: Bearer %s"\n' "$CLOUDFLARE_API_TOKEN" \
  | curl -sS -m 30 -K - "https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID/tokens/verify" 2>&1 \
  | jq -r '.result.id // empty' 2>/dev/null)"
SK="$(printf '%s' "$CLOUDFLARE_API_TOKEN" | sha256sum | cut -d' ' -f1)"
[ -n "$AK" ] || fail "could not derive the S3 access key id from the token (tokens/verify failed)"
ENDPOINT="https://$CLOUDFLARE_ACCOUNT_ID.r2.cloudflarestorage.com"

# Runs "$@" with the S3 settings of the scan helper in that command's environment only.
with_s3() ( export S3_ENDPOINT="$ENDPOINT" S3_REGION=auto S3_BUCKET="$BUCKET" S3_ACCESS_KEY="$AK" S3_SECRET_KEY="$SK"; exec "$@" )
scan() { with_s3 python3 -I "$SCAN" "$@"; }

# The engine's environment: no AWS_* from the caller, only these.
run_server() { # logfile -- env assignments are passed as arguments NAME=VALUE ...
  local log="$1"; shift
  ( for v in $(compgen -e | grep '^AWS_' || true); do unset "$v"; done
    export AWS_ENDPOINT_URL="$ENDPOINT" AWS_REGION=auto AWS_ACCESS_KEY_ID="$AK" AWS_SECRET_ACCESS_KEY="$SK" \
           AWS_CA_BUNDLE="$CA" SSL_CERT_FILE="$CA" \
           NO_PROXY="127.0.0.1,localhost" no_proxy="127.0.0.1,localhost"
    exec env "$@" "$BIN" >> "$log" 2>&1 ) &
  echo $!
}

stop_pid() { [ -n "${1:-}" ] && kill -0 "$1" 2>/dev/null && { kill "$1" 2>/dev/null; wait "$1" 2>/dev/null; }; return 0; }
trap 'for p in $PIDS; do stop_pid "$p"; done' EXIT

# ---- stages ---------------------------------------------------------------------------------------
stage_setup() {
  say "bucket $BUCKET"
  scan buckets-count --expect-absent >/dev/null 2>&1 || note "(the bucket already exists, or the listing failed; creating is idempotent)"
  scan bucket-create || note "create did not answer 200 (it may already exist)"
  scan bucket-check || fail "the bucket is not usable"
  scan buckets-count
}

stage_probe() {
  say "point 1: conditional writes on R2, directly"
  scan probe; local rc=$?
  [ "$rc" = 0 ] && note "probe: every check held" || note "probe: a check FAILED (see above)"
  return 0
}

prep_server_files() { # dir
  mkdir -p "$1/server" "$1/vault"
  [ -f "$1/master.key" ] || openssl rand -base64 32 > "$1/master.key"
}

server_env() { # dir port token tenant-slug -> NAME=VALUE lines for run_server
  local d="$1" port="$2" tok="$3" slug="$4"
  printf '%s\n' "KO_DATA_DIR=$d/server" "KO_GRAPH_ROOT=s3://$BUCKET/${PREFIX:-graphs}" "KO_BIND=127.0.0.1:$port" \
    "KO_DEV_TOKEN=$tok" "KO_DEV_TENANT=$slug" "KO_DEV_ADMIN_EMAIL=admin@r2.example" "KO_VAULT_DIR=$d/vault" \
    "KO_MASTER_KEY=$(cat "$d/master.key")" "KO_PROVIDER=openai" "KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4" \
    "KO_MODEL=glm-5.4" "KO_MODEL_THINKING=off" "OPENAI_API_KEY=placeholder" "RUST_LOG=${RUST_LOG:-info}"
}
start_server() { # dir port token slug logfile -> sets SERVER_PID, waits until it answers
  local d="$1" port="$2" tok="$3" slug="$4" log="$5"
  mapfile -t ENVV < <(server_env "$d" "$port" "$tok" "$slug")
  SERVER_PID="$(run_server "$log" "${ENVV[@]}")"
  PIDS="$PIDS $SERVER_PID"
  local t0; t0=$(date +%s.%N)
  for _ in $(seq 1 240); do
    kill -0 "$SERVER_PID" 2>/dev/null || { tail -20 "$log" | mask; fail "the server exited"; }
    FIRST="$(curl -s -o /dev/null -w '%{time_total}' -H "Authorization: Bearer $tok" "http://127.0.0.1:$port/v1/files")" && {
      note "up (pid $SERVER_PID), first GET /v1/files ${FIRST}s, ready after $(python3 -c "print(round($(date +%s.%N) - $t0, 1))")s"; return 0; }
    sleep 1
  done
  tail -20 "$log" | mask; fail "the server did not answer"
}
api() { local port="$1" tok="$2" m="$3" p="$4"; shift 4; curl -sS --max-time 600 -X "$m" -H "Authorization: Bearer $tok" "$@" "http://127.0.0.1:$port$p"; }
timed() { # port tok method path -> prints seconds
  local t0 t1; t0=$(date +%s.%N); api "$@" >/dev/null; t1=$(date +%s.%N); python3 -c "print(round($t1 - $t0, 3))"
}

stage_flow() {
  say "point 2: scripts/real/s3.sh's flow on R2, default guard on (no KO_S3_ALLOW_UNCONDITIONAL_POINTER)"
  [ -x "$BIN" ] || fail "no server binary at $BIN (copy backends/omnigraph/target/debug/ko-server-omnigraph there)"
  local D="$W/flow" PORT=$((BASEPORT + 1)) TOKEN="dev-$(openssl rand -hex 12)"
  PREFIX=graphs; rm -rf "$D"; prep_server_files "$D"
  local MARKER="ZQX-R2-$(openssl rand -hex 6)" BODY="BODYTEXT-$(openssl rand -hex 6)"
  start_server "$D" "$PORT" "$TOKEN" r2 "$D/server.log"; local SP="$SERVER_PID"
  printf 'Payment terms for %s are net 45 days. %s is in the body.\n' "$MARKER" "$BODY" > "$D/note.txt"
  local T0 T1; T0=$(date +%s.%N)
  local UP; UP="$(api "$PORT" "$TOKEN" POST /v1/files -F placement=company -F "file=@$D/note.txt;filename=$MARKER-terms.txt;type=text/plain")"
  T1=$(date +%s.%N)
  local FID; FID="$(printf '%s' "$UP" | jq -r '.id // empty')"
  [ -n "$FID" ] || { echo "$UP" | head -c 400; fail "upload failed"; }
  note "uploaded file $FID in $(python3 -c "print(round($T1 - $T0, 2))")s"
  local TXT=""
  for _ in $(seq 1 90); do TXT="$(api "$PORT" "$TOKEN" GET "/v1/files/$FID/text")"; printf '%s' "$TXT" | grep -q "$MARKER" && break; sleep 1; done
  printf '%s' "$TXT" | grep -q "$MARKER" || fail "file text not readable before the restart"
  note "text read back through the API"
  say "objects now, and a search for the marker (must be found, or the later search proves nothing)"
  scan list --prefix "graphs/" --limit 12
  scan scan --prefix "graphs/" --expect-present "$MARKER" || fail "marker not in the bucket after the write"
  say "ask once (Z.ai through the session's proxy, as s3.sh does)"
  T0=$(date +%s.%N)
  local ASK; ASK="$(api "$PORT" "$TOKEN" POST /v1/ask -H 'Content-Type: application/json' -d '{"question":"What are the payment terms?"}' | head -c 1500)"
  T1=$(date +%s.%N)
  note "ask took $(python3 -c "print(round($T1 - $T0, 2))")s; answer stream: $(printf '%s' "$ASK" | tr '\n' ' ' | head -c 400)"
  say "restart"
  stop_pid "$SP"; start_server "$D" "$PORT" "$TOKEN" r2 "$D/server.log"; SP="$SERVER_PID"
  TXT="$(api "$PORT" "$TOKEN" GET "/v1/files/$FID/text")"
  printf '%s' "$TXT" | grep -q "$MARKER" || fail "file text lost after the restart"
  [ "$(api "$PORT" "$TOKEN" GET "/v1/files?q=$MARKER" | jq '[.items[]?] | length')" -ge 1 ] || fail "file list lost after the restart"
  note "after the restart the file and its text are read from R2"
  for what in "GET /v1/admin/erasures" "GET /v1/files" "GET /v1/files"; do note "timing: $what $(timed "$PORT" "$TOKEN" ${what%% *} "${what#* }")s (real network)"; done
  say "erase (default guard on), purge, scan every object for the erased text"
  T0=$(date +%s.%N)
  local ER; ER="$(api "$PORT" "$TOKEN" DELETE "/v1/files/$FID")"; T1=$(date +%s.%N)
  note "erase response after $(python3 -c "print(round($T1 - $T0, 2))")s: $(printf '%s' "$ER" | head -c 300)"
  [ "$(printf '%s' "$ER" | jq -r '.erased')" = "true" ] || fail "erase refused"
  if [ "$(printf '%s' "$ER" | jq -r '.purge.state')" != "done" ]; then
    note "RESULT point 2: the purge did NOT complete with the guard on: $(printf '%s' "$ER" | jq -c '.purge')"
    scan scan --prefix "graphs/" "$MARKER" || true
    stop_pid "$SP"; return 0
  fi
  scan list --prefix "graphs/" --limit 6
  scan scan --prefix "" --expect-absent "$MARKER" "net 45" "$BODY" || fail "erased text is still in the bucket"
  say "restart after the purge"
  stop_pid "$SP"; start_server "$D" "$PORT" "$TOKEN" r2 "$D/server.log"; SP="$SERVER_PID"
  api "$PORT" "$TOKEN" GET /v1/admin/erasures | jq -e '.erasures | length >= 1' >/dev/null || fail "erasure list lost"
  api "$PORT" "$TOKEN" GET /v1/files | jq -e '(.items // []) | length == 0' >/dev/null || fail "an erased file is still listed"
  note "ok"
  say "second purge: the pointer is replaced (If-Match path)"
  local TD; TD="$(scan list --prefix "graphs/" | awk '/graph.current/ {print $2}' | sed 's|/graph.current||')"
  [ -n "$TD" ] || fail "no graph.current in the bucket"
  local P1; P1="$(scan cat --prefix "$TD/graph.current" | head -1)"; note "pointer after the first purge: $P1"
  [ "$(scan count --prefix "$TD/graph.omni/")" = "0" ] || fail "the first generation is still in the bucket"
  local M2="ZQX-R2C-$(openssl rand -hex 6)"
  printf 'The renewal date for %s is June 1.\n' "$M2" > "$D/note2.txt"
  local U2 F2; U2="$(api "$PORT" "$TOKEN" POST /v1/files -F placement=company -F "file=@$D/note2.txt;filename=$M2.txt;type=text/plain")"
  F2="$(printf '%s' "$U2" | jq -r '.id // empty')"; [ -n "$F2" ] || fail "third upload failed"
  scan scan --prefix "graphs/" --expect-present "$M2" || fail "marker 2 not in the bucket before its erasure"
  local ER2; ER2="$(api "$PORT" "$TOKEN" DELETE "/v1/files/$F2")"
  [ "$(printf '%s' "$ER2" | jq -r '.purge.state')" = "done" ] || fail "second purge not done: $(printf '%s' "$ER2" | head -c 300)"
  local P2; P2="$(scan cat --prefix "$TD/graph.current" | head -1)"; note "pointer after the second purge: $P2"
  [ "$P1" != "$P2" ] || fail "the pointer did not move"
  [ "$(scan count --prefix "$TD/$P1/")" = "0" ] || fail "the replaced generation $P1 is still in the bucket"
  scan scan --prefix "" --expect-absent "$M2" "$MARKER" || fail "erased text in the bucket after the second purge"
  stop_pid "$SP"; start_server "$D" "$PORT" "$TOKEN" r2 "$D/server.log"; SP="$SERVER_PID"
  api "$PORT" "$TOKEN" GET /v1/admin/erasures | jq -e '.erasures | length >= 2' >/dev/null || fail "erasure list lost after the second purge"
  stop_pid "$SP"
  say "RESULT point 2: every step passed on R2 with the default guard on"
}

stage_fence() {
  say "point 3: two server processes on one tenant prefix, writing at once"
  [ -x "$BIN" ] || fail "no server binary at $BIN"
  local N="${FENCE_WRITES:-12}" RUN; RUN="$(openssl rand -hex 4)"
  local A="$W/fence-a" B="$W/fence-b" C="$W/fence-c" PA=$((BASEPORT + 11)) PB=$((BASEPORT + 12)) PC=$((BASEPORT + 13))
  local TOKEN="dev-$(openssl rand -hex 12)"
  PREFIX=fence; rm -rf "$A" "$B" "$C"; prep_server_files "$A"
  start_server "$A" "$PA" "$TOKEN" r2 "$A/server.log"; local SA="$SERVER_PID"
  api "$PA" "$TOKEN" POST /v1/memory -H 'Content-Type: application/json' -d "{\"text\":\"FENCE-$RUN-seed\"}" | head -c 200; echo
  # Process B shares the tenant: the same registry file, vault and master key, its own port and process.
  prep_server_files "$B"; cp "$A/master.key" "$B/master.key"; cp "$A/server/tenants.json" "$B/server/tenants.json"; cp -r "$A/vault/." "$B/vault/" 2>/dev/null
  start_server "$B" "$PB" "$TOKEN" r2 "$B/server.log"; local SB="$SERVER_PID"
  note "tenant directories in the bucket: $(scan list --prefix "fence/" | head -1)"
  scan list --prefix "fence/" --limit 4
  say "both writers: $N sequential POST /v1/memory each, started together"
  local writer; writer() { # name port
    local name="$1" port="$2" i
    for i in $(seq 1 "$N"); do
      local code body t0 t1; t0=$(date +%s.%N)
      body="$(curl -sS --max-time 300 -o "$W/fence-$name-$i.out" -w '%{http_code}' -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
        -d "{\"text\":\"FENCE-$RUN-$name-$i\"}" "http://127.0.0.1:$port/v1/memory")"; t1=$(date +%s.%N)
      echo "$name $i $body $(python3 -c "print(round($t1 - $t0, 2))")" >> "$W/fence-results.txt"
    done
  }
  : > "$W/fence-results.txt"
  writer A "$PA" & local WA=$!
  local WB=""
  # FENCE_SINGLE=1: control run, only writer A writes (B is up but idle): are the 404s caused by the second writer?
  [ -n "${FENCE_SINGLE:-}" ] || { writer B "$PB" & WB=$!; }
  wait "$WA" ${WB:+"$WB"}
  note "results per writer (HTTP status: count):"
  for w in A B; do note "writer $w: $(awk -v w=$w '$1==w {c[$3]++} END {for (k in c) printf "%s: %d  ", k, c[k]}' "$W/fence-results.txt")"; done
  for w in A B; do
    for i in $(seq 1 "$N"); do [ "$(awk -v w=$w -v i=$i '$1==w && $2==i {print $3}' "$W/fence-results.txt")" != 201 ] && note "writer $w write $i answered: $(head -c 200 "$W/fence-$w-$i.out")"; done
  done
  note "server logs, lines that mention a conflict, pointer, manifest or error (A then B):"
  grep -iE "conflict|stale|precondition|412|fenc|refus|error|warn" "$A/server.log" | tail -8 | sed 's/^/     A: /' | cut -c1-260
  grep -iE "conflict|stale|precondition|412|fenc|refus|error|warn" "$B/server.log" | tail -8 | sed 's/^/     B: /' | cut -c1-260
  stop_pid "$SA"; stop_pid "$SB"
  say "a fresh process reads what is in the bucket (neither writer's cache)"
  prep_server_files "$C"; cp "$A/master.key" "$C/master.key"; cp "$A/server/tenants.json" "$C/server/tenants.json"; cp -r "$A/vault/." "$C/vault/" 2>/dev/null
  start_server "$C" "$PC" "$TOKEN" r2 "$C/server.log"; local SC="$SERVER_PID"
  local MEM; MEM="$(api "$PC" "$TOKEN" GET /v1/memory)"; echo "$MEM" > "$W/fence-mem.json"
  note "memory listing: $(printf '%s' "$MEM" | jq -c '[.. | objects | select(has("text")) | .text] | length') memories"
  for w in A B; do
    local acked present missing; acked=0; present=0; missing=""
    for i in $(seq 1 "$N"); do
      if [ "$(awk -v w=$w -v i=$i '$1==w && $2==i {print $3}' "$W/fence-results.txt")" = 201 ]; then
        acked=$((acked + 1))
        if grep -q "FENCE-$RUN-$w-$i\"" "$W/fence-mem.json"; then present=$((present + 1)); else missing="$missing $w$i"; fi
      fi
    done
    note "writer $w: acknowledged $acked, present afterwards $present, missing:${missing:- none}"
  done
  stop_pid "$SC"
  say "RESULT point 3 (see the counts above)"
}

stage_size() {
  say "point 4: tests/read_cost_at_size.rs against R2 (wall times are real network times; no request log exists on R2)"
  local TESTBIN="$W/bin/read_cost_at_size"
  [ -x "$TESTBIN" ] || fail "no test binary at $TESTBIN (cargo test --no-run in backends/omnigraph, then copy it there)"
  local SIZE_SECS="${SIZE_SECS:-1200}" OUT="$W/size"; mkdir -p "$OUT"
  for size in "$@"; do
    [ "$(free_gb)" -ge "$MIN_FREE_GB" ] || fail "free disk under $MIN_FREE_GB GB"
    say "size $size"
    ( for v in $(compgen -e | grep '^AWS_' || true); do unset "$v"; done
      export AWS_ENDPOINT_URL="$ENDPOINT" AWS_REGION=auto AWS_ACCESS_KEY_ID="$AK" AWS_SECRET_ACCESS_KEY="$SK" AWS_CA_BUNDLE="$CA" SSL_CERT_FILE="$CA"
      export KO_TEST_S3_URI="s3://$BUCKET/sizes" KO_READ_COST_SIZES="$size" KO_READ_COST_LOAD_SECS="${KO_READ_COST_LOAD_SECS:-900}"
      cd "$ROOT/backends/omnigraph" && timeout "$SIZE_SECS" "$TESTBIN" --nocapture --test-threads=1 ) > "$OUT/size-$size.log" 2>&1
    local rc=$?
    mask < "$OUT/size-$size.log" > "$OUT/size-$size.masked.log"
    note "exit $rc$([ "$rc" = 124 ] && echo ' (timed out: size stopped)'); log $OUT/size-$size.masked.log"
    grep -E "^(DATA|RESULT)|not reached" "$OUT/size-$size.masked.log" | cut -c1-330
  done
}

stage_cleanup() {
  say "cleanup: delete every object of $BUCKET, delete the bucket, show the bucket list"
  scan purge --prefix "" || note "purge reported a problem"
  scan count --prefix "" | sed 's/^/   objects left: /'
  scan bucket-delete || note "bucket delete reported a problem"
  scan buckets-count --expect-absent
  rm -rf "$W"
  [ ! -e "$W" ] && note "removed $W"
}

cmd="${1:-}"; shift || true
case "$cmd" in
  setup) stage_setup ;; probe) stage_probe ;; flow) stage_flow ;; fence) stage_fence ;;
  size) stage_size "$@" ;; cleanup) stage_cleanup ;;
  *) echo "usage: $0 setup|probe|flow|fence|size N...|cleanup" >&2; exit 2 ;;
esac
