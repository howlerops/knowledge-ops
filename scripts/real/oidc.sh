#!/usr/bin/env bash
# Spec 0079: sign in through the real UI against a real identity provider (Dex in Docker).
# Starts Dex (--network host, container w79-dex), starts ko-server with KO_OIDC_* pointing at it
# (no dev token, a vault, the built UI), reads what Dex sends, runs the browser test.
# Ports 39100 (Dex) and 39101 (server). Exit 0 only if everything passed.
#   scripts/real/oidc.sh            UI_OUT_DIR=... to use another built UI
set -euo pipefail
cd "$(dirname "$0")/../.."
repo=$PWD
DEX_PORT=39100 SRV_PORT=39101
work=$(mktemp -d "${TMPDIR:-/tmp}/ko-oidc.XXXXXX")
ui=${UI_OUT_DIR:-$repo/apps/ui/.nsh/out/KnowledgeOps}
server_pid=""

# Neither the server nor the browser may go through the proxy to reach Dex.
unset HTTPS_PROXY https_proxy HTTP_PROXY http_proxy ALL_PROXY all_proxy
export NO_PROXY=localhost,127.0.0.1 no_proxy=localhost,127.0.0.1

cleanup() {
  [ -n "$server_pid" ] && kill "$server_pid" 2>/dev/null || true
  docker rm -f w79-dex >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

[ -f "$ui/index.html" ] || { echo "no built UI at $ui (see apps/ui/README.md)"; exit 2; }
server=$repo/target/debug/ko-server
[ -x "$server" ] || CARGO_INCREMENTAL=0 cargo build -q -p ko-api --bin ko-server

echo "== dex"
docker rm -f w79-dex >/dev/null 2>&1 || true
docker run -d --name w79-dex --network host \
  -v "$repo/deploy/dex/config.test.yaml:/etc/dex/config.yaml:ro" \
  dexidp/dex:latest dex serve /etc/dex/config.yaml >/dev/null
for _ in $(seq 100); do
  curl -fsS "http://localhost:$DEX_PORT/dex/.well-known/openid-configuration" >/dev/null 2>&1 && break
  sleep 0.2
done
curl -fsS "http://localhost:$DEX_PORT/dex/.well-known/openid-configuration" >/dev/null \
  || { docker logs w79-dex 2>&1 | tail -20; echo "dex did not start"; exit 1; }
echo "dex is up: $(docker image inspect --format '{{index .RepoDigests 0}}' dexidp/dex:latest 2>/dev/null || echo dexidp/dex:latest)"

echo "== what Dex sends"
node scripts/real/oidc-probe.mjs "http://localhost:$DEX_PORT/dex"

echo "== server"
mkdir -p "$work/vault"
KO_BIND=127.0.0.1:$SRV_PORT \
KO_PUBLIC_URL=http://localhost:$SRV_PORT \
KO_OIDC_ISSUER=http://localhost:$DEX_PORT/dex \
KO_OIDC_CLIENT_ID=knowledge-ops \
KO_OIDC_CLIENT_SECRET=local-only-client-secret \
KO_OIDC_NAME=Dex \
KO_OIDC_ALLOWED_DOMAINS=example.com \
KO_DEV_ADMIN_EMAIL=test@example.com \
KO_VAULT_DIR="$work/vault" KO_MASTER_KEY=$(openssl rand -base64 32) \
KO_UI_DIR="$ui" \
KO_PROVIDER=openai KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4 KO_MODEL=glm-5.4 \
KO_MODEL_THINKING=off OPENAI_API_KEY=placeholder \
RUST_LOG=info,ko_api=debug,ko_auth=debug \
  "$server" >"$work/server.log" 2>&1 &
server_pid=$!
for _ in $(seq 100); do
  curl -fsS "http://127.0.0.1:$SRV_PORT/healthz" >/dev/null 2>&1 && break
  kill -0 "$server_pid" 2>/dev/null || { cat "$work/server.log"; echo "server exited"; exit 1; }
  sleep 0.2
done
curl -fsS "http://127.0.0.1:$SRV_PORT/healthz" >/dev/null || { cat "$work/server.log"; exit 1; }
echo "ko-server is up on :$SRV_PORT (no KO_DEV_TOKEN)"

echo "== browser"
status=0
OIDC_ORIGIN=http://localhost:$SRV_PORT DEX_ORIGIN=http://localhost:$DEX_PORT OIDC_SHOTS=${OIDC_SHOTS:-$work/shots} \
  node --test --test-concurrency=1 --test-reporter=spec apps/ui/tests/oidc-real.test.mjs || status=$?

echo "== server log (sign-in lines)"
sed -E 's/\x1b\[[0-9;]*m//g' "$work/server.log" | grep -iE "sign|token|oidc|auth|refus|warn|error" | cut -c1-240 | tail -30 || true
echo "== dex log (tail)"
docker logs w79-dex 2>&1 | cut -c1-240 | tail -15
[ "$status" -eq 0 ] && echo "oidc.sh: PASS" || echo "oidc.sh: FAIL ($status)"
exit "$status"
