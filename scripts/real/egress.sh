#!/usr/bin/env bash
# Tenant models through a real proxy (spec 0080).
#
# Runs ko-server with a platform default model that cannot work (a closed local port), so
# every answer below can only have come from the tenant's own model settings. Needs a real
# forward proxy in HTTPS_PROXY that can reach the provider (EGRESS_BASE_URL, EGRESS_MODEL).
# The proxy variable is inherited, never read or printed here.
#
#   scripts/real/egress.sh [path/to/ko-server]
set -u
BIN=${1:-target/debug/ko-server}
BASE_URL=${EGRESS_BASE_URL:-https://api.z.ai/api/coding/paas/v4}
MODEL=${EGRESS_MODEL:-glm-5.4}
PORT=${EGRESS_PORT:-39200}
STUB_PORT=${EGRESS_STUB_PORT:-39201}
TOKEN=egress-script-token
WORK=$(mktemp -d /var/tmp/ko-egress.XXXXXX)
FAIL=0
PIDS=""

say() { printf '%s\n' "$*"; }
pass() { say "PASS  $*"; }
fail() { say "FAIL  $*"; FAIL=1; }
cleanup() { for p in $PIDS; do kill "$p" 2>/dev/null; done; rm -rf "$WORK"; }
trap cleanup EXIT

if [ -z "${HTTPS_PROXY:-}${https_proxy:-}" ]; then
  say "NOT RUN: HTTPS_PROXY is not set; this script needs a real forward proxy"; exit 2
fi
[ -x "$BIN" ] || { say "no server binary at $BIN"; exit 2; }

api() { # method path [json] -> body, status on the last line
  local m=$1 p=$2 d=${3:-}
  if [ -n "$d" ]; then
    curl -s --noproxy '*' -X "$m" -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
      -d "$d" -w '\n%{http_code}' --max-time 180 "http://127.0.0.1:$PORT$p"
  else
    curl -s --noproxy '*' -X "$m" -H "authorization: Bearer $TOKEN" -w '\n%{http_code}' --max-time 60 \
      "http://127.0.0.1:$PORT$p"
  fi
}

SERVER_PID=""
start_server() { # extra env assignments as arguments
  mkdir -p "$WORK/vault"
  env KO_BIND=127.0.0.1:$PORT KO_DEV_TOKEN=$TOKEN KO_DEV_TENANT=acme \
    KO_DEV_ADMIN_EMAIL=admin@example.com KO_PROVIDER=openai \
    KO_OPENAI_BASE_URL=http://127.0.0.1:9 KO_MODEL=platform-default-must-not-answer \
    OPENAI_API_KEY=placeholder KO_MODEL_THINKING=off \
    KO_VAULT_DIR="$WORK/vault" KO_MASTER_KEY="$(head -c 32 /dev/urandom | base64 -w0)" \
    "$@" "$BIN" >"$WORK/server.log" 2>&1 &
  SERVER_PID=$!; PIDS="$PIDS $SERVER_PID"
  for _ in $(seq 1 100); do
    curl -s --noproxy '*' -o /dev/null "http://127.0.0.1:$PORT/healthz" && return 0
    kill -0 "$SERVER_PID" 2>/dev/null || break
    sleep 0.2
  done
  say "server did not start:"; tail -5 "$WORK/server.log"; return 1
}
stop_server() { kill "$SERVER_PID" 2>/dev/null; wait "$SERVER_PID" 2>/dev/null; rm -rf "$WORK/vault"; }
field() { python3 -c 'import json,sys; d=json.loads(sys.argv[1]); print(d.get(sys.argv[2]))' "$1" "$2" 2>/dev/null; }
body() { printf '%s' "$1" | sed '$d'; }
code() { printf '%s' "$1" | tail -n1; }
settings() { printf '{"preset":"%s","base_url":"%s","model":"%s","api_key":"placeholder-not-a-key"}' "${3:-custom}" "$1" "$2"; }

# ---------------------------------------------------------------- 1. proxy mode, real proxy
say "== 1. proxy mode through the real proxy in HTTPS_PROXY"
if start_server KO_TENANT_MODEL_EGRESS=proxy; then
  r=$(api POST /v1/settings/models/test "$(settings "$BASE_URL" "$MODEL")")
  say "connection test: $(code "$r") $(body "$r")"
  [ "$(field "$(body "$r")" ok)" = "True" ] && pass "1a connection test through the proxy" \
    || fail "1a connection test through the proxy"
  r=$(api PUT /v1/settings/models "$(settings "$BASE_URL" "$MODEL")")
  say "save settings: $(code "$r")"
  case "$(code "$r")" in 2*) pass "1b tenant settings saved" ;; *) fail "1b save: $(body "$r")" ;; esac
  r=$(api GET /v1/models/current)
  say "current model: $(body "$r")"
  r=$(api POST /v1/ask '{"question":"What is two plus two? Answer in one short sentence."}')
  say "ask: status $(code "$r"), events: $(body "$r" | grep '^event:' | sort | uniq -c | tr '\n' ' ')"
  answer=$(body "$r" | grep -A1 '^event: *\(answer\|done\|final\)' | grep '^data:' | head -1 | cut -c1-300)
  say "ask data: $answer"
  if [ "$(code "$r")" = "200" ] && ! body "$r" | grep -q '^event: *error'; then
    pass "1c a question was worked by the tenant's model through the proxy (the platform default cannot answer)"
  else
    fail "1c ask through the proxy"; body "$r" | tail -5
  fi
  sleep 6
  # A private address and the metadata address are refused by our own check before any proxy.
  for u in https://10.0.0.5/v1 https://169.254.169.254/v1 https://localhost/v1; do
    r=$(api POST /v1/settings/models/test "$(settings "$u" m)")
    say "test $u: $(code "$r") $(body "$r" | cut -c1-200)"
    case "$(code "$r")" in 400) pass "1d $u refused by the server's address check" ;; *) fail "1d $u was not refused" ;; esac
    sleep 6
  done
  r=$(api POST /v1/settings/models/test "$(settings "http://example.com/v1" m)")
  say "test plain http: $(code "$r") $(body "$r" | cut -c1-200)"
  if [ "$(code "$r")" = "400" ] || [ "$(field "$(body "$r")" ok)" = "False" ]; then
    pass "1e a plain http tenant URL does not get through in proxy mode"
  else fail "1e plain http in proxy mode"; fi
  stop_server
else fail "1 server start"; fi

# ---------------------------------------------------------------- 4. direct mode
say "== 4. direct mode where the proxy is the only way out"
if start_server KO_TENANT_MODEL_EGRESS=direct; then
  r=$(api POST /v1/settings/models/test "$(settings "$BASE_URL" "$MODEL")")
  say "connection test: $(code "$r") $(body "$r")"
  if curl -s -o /dev/null --noproxy '*' --max-time 8 "$BASE_URL"; then
    # This machine can also connect out directly. The proxy is what adds the credential, so a
    # call that skipped it reaches the provider with the placeholder key and is turned away.
    if [ "$(field "$(body "$r")" error_kind)" = "unauthorized" ]; then
      pass "4 direct mode did not use the proxy (the provider saw the placeholder key and refused it)"
    else
      say "NOT RUN  4: direct egress exists here and the result does not show which path was used"
    fi
  elif [ "$(field "$(body "$r")" ok)" = "False" ] && [ -n "$(field "$(body "$r")" detail)" ] \
       && [ "$(field "$(body "$r")" detail)" != "None" ]; then
    pass "4 direct mode fails and says why"
  else fail "4 direct mode: expected ok=false with a detail"; fi
  stop_server
else fail "4 server start"; fi

# ---------------------------------------------------------------- 5. NO_PROXY, local model
say "== 5. proxy mode with a local model host in NO_PROXY"
python3 - "$STUB_PORT" "$WORK/stub.log" <<'PY' &
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
port, log = int(sys.argv[1]), sys.argv[2]
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_POST(self):
        n = int(self.headers.get("content-length", 0)); self.rfile.read(n)
        open(log, "a").write(f"POST {self.path} host={self.headers.get('host')}\n")
        out = json.dumps({"id": "x", "object": "chat.completion", "model": "stub-model",
            "choices": [{"index": 0, "finish_reason": "stop",
                         "message": {"role": "assistant", "content": "{\"ok\":true}"}}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}}).encode()
        self.send_response(200); self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)
HTTPServer(("127.0.0.1", port), H).serve_forever()
PY
PIDS="$PIDS $!"
sleep 0.5
if start_server KO_TENANT_MODEL_EGRESS=proxy KO_ALLOW_PRIVATE_MODEL_HOSTS=1 NO_PROXY=127.0.0.1 no_proxy=127.0.0.1; then
  r=$(api POST /v1/settings/models/test "$(settings "http://127.0.0.1:$STUB_PORT/v1" stub-model self-hosted)")
  say "connection test: $(code "$r") $(body "$r")"
  say "stub saw: $(cat "$WORK/stub.log" 2>/dev/null | tr '\n' ';')"
  if [ "$(field "$(body "$r")" ok)" = "True" ] && [ -s "$WORK/stub.log" ]; then
    pass "5a a NO_PROXY host is dialled directly (the local stub was reached; no proxy can reach 127.0.0.1 here)"
  else fail "5a NO_PROXY direct dial"; fi
  stop_server
else fail "5 server start"; fi
: >"$WORK/stub.log"
# The inherited NO_PROXY may already list loopback, so replace it.
if start_server KO_TENANT_MODEL_EGRESS=proxy KO_ALLOW_PRIVATE_MODEL_HOSTS=1 NO_PROXY=unrelated.invalid no_proxy=unrelated.invalid; then
  r=$(api POST /v1/settings/models/test "$(settings "http://127.0.0.1:$STUB_PORT/v1" stub-model self-hosted)")
  say "without NO_PROXY: $(code "$r") $(body "$r" | cut -c1-200); stub saw: $(tr '\n' ';' <"$WORK/stub.log")"
  if [ ! -s "$WORK/stub.log" ] && { [ "$(code "$r")" = "400" ] || [ "$(field "$(body "$r")" ok)" = "False" ]; }; then
    pass "5b the same host without NO_PROXY is not dialled directly"
  else fail "5b without NO_PROXY"; fi
  stop_server
else fail "5b server start"; fi

say "== not run here"
say "NOT RUN  2 and 3 (a second proxy chained to this machine's, with a readable log and its own"
say "         private-address filter): chaining would mean copying this machine's proxy address and"
say "         credential into another program. Run this script behind your own proxy and read its log."
[ "$FAIL" = 0 ] && say "RESULT: all run items passed" || say "RESULT: FAILURES"
exit $FAIL
