#!/usr/bin/env bash
# Specs 0079 and 0083: sign in through the real UI against a real identity provider (Dex in
# Docker), over https with a throwaway CA, with a first sign-in, a rotated signing key and
# server restarts. Containers are named w83-*; Dex has --network host.
# Ports 39100 (Dex, https), 39101 (server), 39102 (a server that does not trust the CA).
# Database ko_w83 on 127.0.0.1:55432 (dropped and recreated each run). Exit 0 only if every
# numbered item of spec 0083 passed.
#   scripts/real/oidc.sh            UI_OUT_DIR=... to use another built UI
set -uo pipefail
cd "$(dirname "$0")/../.."
REPO=$PWD
DEX_PORT=39100 SRV_PORT=39101 NEG_PORT=39102
WORK=$(mktemp -d "${TMPDIR:-/tmp}/ko-oidc.XXXXXX")
UI=${UI_OUT_DIR:-$REPO/apps/ui/.nsh/out/KnowledgeOps}
PG=(-h 127.0.0.1 -p 55432 -U ko)
export WORK REPO DEX_PORT SRV_PORT UI
export OIDC_RESULTS=$WORK/results.jsonl

# The issuer name: this machine's host name when /etc/hosts or DNS maps it to loopback (so the
# server sees a name that is not "localhost" and not an IP), else localhost.
ISSUER_HOST=localhost
hn=$(hostname 2>/dev/null || true)
if [ -n "$hn" ] && getent ahostsv4 "$hn" 2>/dev/null | head -1 | grep -q '^127\.'; then ISSUER_HOST=$hn; fi
export ISSUER_HOST

# shellcheck source=scripts/real/oidc-lib.sh
. "$REPO/scripts/real/oidc-lib.sh"
oidc_env

report() { node scripts/real/oidc-report.mjs record "$@"; }
cleanup() {
  for p in "$SRV_PORT" "$NEG_PORT"; do server_stop "$p" 2>/dev/null || true; done
  docker rm -f "$DEX_NAME" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

[ -f "$UI/index.html" ] || { echo "no built UI at $UI (see apps/ui/README.md)"; exit 2; }
src=$REPO/target/debug/ko-server
[ -x "$src" ] || CARGO_INCREMENTAL=0 cargo build -q -p ko-api --bin ko-server
cp "$src" "$WORK/ko-server"

echo "== setup"
for _ in $(seq 60); do docker info >/dev/null 2>&1 && break; sleep 1; done
docker info >/dev/null 2>&1 || { echo "docker is not running"; exit 2; }
for _ in $(seq 30); do pg_isready -q -h 127.0.0.1 -p 55432 && break; sleep 1; done
dropdb "${PG[@]}" --if-exists ko_w83 && createdb "${PG[@]}" ko_w83 || { echo "cannot reset database ko_w83"; exit 2; }
echo "database ko_w83 recreated; issuer host: $ISSUER_HOST"
gen_certs
export OIDC_CHROMIUM_ARGS="--ignore-certificate-errors-spki-list=$(cat "$WORK/dex/spki.b64")"
export NODE_EXTRA_CA_CERTS=$WORK/dex/ca.pem
echo "== dex (https, private CA)"
dex_start || { echo "dex did not start"; exit 1; }
echo "dex is up: $(docker image inspect --format '{{index .RepoDigests 0}}' dexidp/dex:latest 2>/dev/null || echo dexidp/dex:latest)"
echo "certificate: $(openssl x509 -in "$WORK/dex/dex.pem" -noout -subject -issuer -ext subjectAltName 2>/dev/null | tr '\n' ' ')"
ISSUER=https://$ISSUER_HOST:$DEX_PORT/dex
echo "does the system trust it? $(curl -sS -o /dev/null -w '%{http_code}' "$ISSUER/.well-known/openid-configuration" 2>&1 | head -c 120) (curl, no private CA)"

echo "== what Dex sends"
if node scripts/real/oidc-probe.mjs "$ISSUER"; then
  report 1 passed "Dex serves discovery, keys and tokens over https at $ISSUER (probe, private CA given to node)"
else
  report 1 failed "the probe of Dex over https failed"
fi

echo "== server (trusts the CA through SSL_CERT_FILE, no dev token)"
if server_start nodb; then
  echo "ko-server is up on :$SRV_PORT"
else
  report 1 failed "ko-server did not start with an https issuer and SSL_CERT_FILE set to the private CA"
  node scripts/real/oidc-report.mjs summary; exit 1
fi
echo "== a server that does not trust the CA (SSL_CERT_FILE and SSL_CERT_DIR unset)"
if (server_start nodb notrust "$NEG_PORT"); then
  code=$(curl -sS -o "$WORK/neg.body" -w '%{http_code}' "http://127.0.0.1:$NEG_PORT/auth/login" 2>&1 || true)
  echo "GET /auth/login on the server without the CA: $code $(head -c 200 "$WORK/neg.body" 2>/dev/null)"
  case "$code" in
    3*) report 1 failed "a server without the private CA still started a login: HTTP $code" ;;
    *)  report 1 passed "a server that does not have the CA cannot start a login (HTTP $code), so the trust comes from SSL_CERT_FILE and nothing else" ;;
  esac
else
  echo "the untrusting server did not start"
  report 1 failed "the untrusting server did not start (discovery at start?), so the negative check is unproven"
fi
server_stop "$NEG_PORT"

echo "== browser: the 0079 tests, now over https"
status=0
OIDC_ORIGIN=http://localhost:$SRV_PORT DEX_ORIGIN=https://$ISSUER_HOST:$DEX_PORT OIDC_SHOTS=${OIDC_SHOTS:-$WORK/shots} \
  node --test --test-concurrency=1 --test-reporter=spec apps/ui/tests/oidc-real.test.mjs || status=$?
if [ "$status" -eq 0 ]; then
  report 1 passed "the 0079 browser tests (sign-in, wrong password, API with cookie, reload, sign-out, domain refusal, CSP) pass over https"
else
  report 1 failed "the 0079 browser tests fail over https (exit $status)"
fi

echo "== browser: spec 0083 items"
mkdir -p "$WORK/shots"
t83=0
OIDC_ORIGIN=http://localhost:$SRV_PORT DEX_ORIGIN=https://$ISSUER_HOST:$DEX_PORT OIDC_SHOTS=${OIDC_SHOTS:-$WORK/shots} \
OIDC_CTL=$REPO/scripts/real/oidc-ctl.sh NEG_ORIGIN=http://localhost:$NEG_PORT \
  node --test --test-concurrency=1 --test-reporter=spec apps/ui/tests/oidc-real-0083.test.mjs || t83=$?

echo "== server log (sign-in lines)"
sed -E 's/\x1b\[[0-9;]*m//g' "$WORK"/server-$SRV_PORT.log | grep -iE "sign|token|oidc|auth|refus|warn|error|postgres" | cut -c1-240 | tail -40 || true
echo "== dex log (tail)"
docker logs "$DEX_NAME" 2>&1 | cut -c1-240 | tail -8

echo "== results"
node scripts/real/oidc-report.mjs summary
rc=$?
[ "$status" -ne 0 ] || [ "$t83" -ne 0 ] && rc=1
[ "$rc" -eq 0 ] && echo "oidc.sh: PASS" || echo "oidc.sh: FAIL"
exit "$rc"
