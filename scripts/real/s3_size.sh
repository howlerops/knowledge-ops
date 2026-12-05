#!/usr/bin/env bash
# Spec 0089: read cost at workspace size, on Garage (Docker) or on local disk.
#
#   scripts/real/s3_size.sh 500 2000 5000        # one fresh Garage per size
#   LOCAL=1 scripts/real/s3_size.sh 500 2000     # local disk in a temp directory, no Garage
#
# For each size: starts a fresh Garage (container w89-garage, ports 39060..39063), makes a bucket and
# key, runs `cargo test --test read_cost_at_size` from backends/omnigraph with
# KO_READ_COST_SIZES=<size>, KO_TEST_S3_URI and the engine's AWS_* variables, writes the output to
# $OUT/size-<size>-<backend>.log, then removes the container and its data. The size is skipped when
# free space on / is under MIN_FREE_GB (8), and the run is stopped after SIZE_SECS (default 2400,
# of which KO_READ_COST_LOAD_SECS, default 600, is for loading).
# GARAGE_CONTAINER=name picks the container name (default w89-garage; spec 0092 used w92-garage), S3_BASE_PORT the
# first of four ports (default 39060). KO_READ_COST_COMPACT_EVERY and KO_READ_COST_BUDGET_MB pass through to the
# store's settings (spec 0092; unset measures the defaults).
# TAG=-c20 adds a suffix to the log names (use with KO_READ_COST_COMMIT_ITEMS=20 for small bulk commits).
# Needs docker (image dxflrs/garage:v1.0.1, no other image), openssl; credentials are never printed.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
IMAGE="${GARAGE_IMAGE:-dxflrs/garage:v1.0.1}"
CONTAINER="${GARAGE_CONTAINER:-w89-garage}"
BASE="${S3_BASE_PORT:-39060}"
S3_PORT=$((BASE + 1)); RPC_PORT=$((BASE + 2)); ADMIN_PORT=$((BASE + 3))
BUCKET="ko-size"
REGION="garage"
OUT="${OUT:-/tmp/w89/out}"
MIN_FREE_GB="${MIN_FREE_GB:-8}"
SIZE_SECS="${SIZE_SECS:-2400}"
WORK=""
mkdir -p "$OUT"

free_gb() { df -BG --output=avail / | tail -1 | tr -dc '0-9'; }
cleanup() {
  docker rm -f "$CONTAINER" >/dev/null 2>&1
  [ -n "$WORK" ] && rm -rf "$WORK"
  WORK=""
}
trap cleanup EXIT

[ "$#" -gt 0 ] || { echo "usage: $0 SIZE [SIZE ...]" >&2; exit 2; }
export NO_PROXY="127.0.0.1,localhost${NO_PROXY:+,$NO_PROXY}" no_proxy="127.0.0.1,localhost${no_proxy:+,$no_proxy}"
export CARGO_INCREMENTAL=0

start_garage() {
  WORK="$(mktemp -d /tmp/w89-garage.XXXXXX)"
  mkdir -p "$WORK/meta" "$WORK/data"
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
    "$IMAGE" /garage -c /etc/garage.toml server >/dev/null || return 1
  g() { docker exec "$CONTAINER" /garage -c /etc/garage.toml "$@" 2>/dev/null; }
  for _ in $(seq 1 60); do g status >/dev/null 2>&1 && break; sleep 1; done
  g status >/dev/null 2>&1 || return 1
  local node keyout
  node="$(g node id | head -1 | cut -d@ -f1)"
  [ -n "$node" ] || return 1
  g layout assign -z dc1 -c 1G "$node" >/dev/null || return 1
  g layout apply --version 1 >/dev/null || return 1
  keyout="$(g key create ko-key)" || return 1
  AK="$(printf '%s\n' "$keyout" | awk '/Key ID/ {print $3}')"
  SK="$(printf '%s\n' "$keyout" | awk '/Secret key/ {print $3}')"
  [ -n "$AK" ] && [ -n "$SK" ] || return 1
  g bucket create "$BUCKET" >/dev/null || return 1
  g bucket allow --read --write --owner "$BUCKET" --key ko-key >/dev/null || return 1
}

cd "$ROOT/backends/omnigraph" || exit 2
for SIZE in "$@"; do
  if [ "$(free_gb)" -lt "$MIN_FREE_GB" ]; then
    echo "SKIP size $SIZE: only $(free_gb) GB free on / (limit $MIN_FREE_GB)" | tee -a "$OUT/skipped.txt"
    continue
  fi
  if [ -n "${LOCAL:-}" ]; then
    LOG="$OUT/size-$SIZE-local${TAG:-}.log"
    echo "== size $SIZE on local disk -> $LOG"
    env -u KO_TEST_S3_URI KO_READ_COST_SIZES="$SIZE" \
      timeout "$SIZE_SECS" cargo test --test read_cost_at_size -- --nocapture --test-threads=1 > "$LOG" 2>&1
    echo "   exit $?"
    continue
  fi
  LOG="$OUT/size-$SIZE-s3${TAG:-}.log"
  echo "== size $SIZE on Garage -> $LOG (free $(free_gb) GB)"
  start_garage || { echo "cannot start Garage" | tee "$LOG"; cleanup; continue; }
  env AWS_ENDPOINT_URL="http://127.0.0.1:$S3_PORT" AWS_REGION="$REGION" AWS_ACCESS_KEY_ID="$AK" \
      AWS_SECRET_ACCESS_KEY="$SK" AWS_ALLOW_HTTP=true \
      KO_TEST_S3_URI="s3://$BUCKET/sizes" KO_READ_COST_GARAGE="$CONTAINER" KO_READ_COST_SIZES="$SIZE" \
    timeout "$SIZE_SECS" cargo test --test read_cost_at_size -- --nocapture --test-threads=1 > "$LOG" 2>&1
  rc=$?
  echo "   exit $rc$([ "$rc" = 124 ] && echo ' (timed out: size stopped)'); data on disk: $(du -sh "$WORK/data" "$WORK/meta" 2>/dev/null | awk '{s=s" "$1}END{print s}')"
  [ "$rc" = 124 ] && echo "TIMEOUT size $SIZE after ${SIZE_SECS}s" >> "$OUT/skipped.txt"
  cleanup
done
echo "free on /: $(free_gb) GB"
