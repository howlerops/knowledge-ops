#!/bin/sh
# Tests healthcheck.sh without Docker: starts a throwaway HTTP server on a free loopback port
# and probes it the way the image does. Needs sh, curl and python3. Run: sh deploy/docker/test_healthcheck.sh
# Kills only the server it started. Exit 0 when every case passes.
set -u

here="$(cd "$(dirname "$0")" && pwd)"
script="$here/healthcheck.sh"
work="$(mktemp -d)"
server_pid=""
fails=0
total=0

cleanup() {
    if [ -n "$server_pid" ]; then
        kill "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    rm -rf "$work"
}
trap cleanup EXIT INT TERM

cat >"$work/server.py" <<'PY'
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

host, status = sys.argv[1], int(sys.argv[2])

class H(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/healthz":
            self.send_response(status)
        else:
            self.send_response(404)
        self.end_headers()
        self.wfile.write(b"ok")
    def log_message(self, *a):
        pass

class S(HTTPServer):
    address_family = __import__("socket").AF_INET6 if ":" in host else __import__("socket").AF_INET

s = S((host, 0), H)
print(s.server_address[1], flush=True)
s.serve_forever()
PY

# Starts the server on `host` answering `status`; sets $port. Stops the previous one.
start_server() {
    if [ -n "$server_pid" ]; then
        kill "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    python3 "$work/server.py" "$1" "$2" >"$work/port" 2>"$work/err" &
    server_pid=$!
    i=0
    while [ ! -s "$work/port" ] && [ "$i" -lt 100 ]; do
        i=$((i + 1))
        sleep 0.05
    done
    port="$(cat "$work/port")"
    : >"$work/port"
}

# expect <name> <exit 0|1> <env assignments...>: runs the script with that environment.
expect() {
    name="$1"
    want="$2"
    shift 2
    total=$((total + 1))
    env -i PATH="$PATH" "$@" sh "$script" >"$work/out" 2>&1
    got=$?
    if [ "$want" = ok ] && [ "$got" -eq 0 ]; then
        echo "ok   $name"
    elif [ "$want" = fail ] && [ "$got" -ne 0 ]; then
        echo "ok   $name"
    else
        echo "FAIL $name (exit $got, wanted $want)"
        sed 's/^/     /' "$work/out"
        fails=$((fails + 1))
    fi
}

start_server 127.0.0.1 200
expect "probes the port of KO_BIND (loopback address)" ok "KO_BIND=127.0.0.1:$port"
expect "a wildcard address is probed through loopback" ok "KO_BIND=0.0.0.0:$port"
expect "a different port is not healthy" fail "KO_BIND=127.0.0.1:$((port + 1))"
expect "the old fixed port is not assumed" fail "KO_BIND=0.0.0.0:$((port + 1))"
expect "a dead proxy in the environment is not used" ok "KO_BIND=0.0.0.0:$port" \
    "http_proxy=http://127.0.0.1:9" "HTTP_PROXY=http://127.0.0.1:9" \
    "https_proxy=http://127.0.0.1:9" "ALL_PROXY=http://127.0.0.1:9"
expect "a proxy and no_proxy mix is not used either" ok "KO_BIND=127.0.0.1:$port" \
    "http_proxy=http://127.0.0.1:9" "no_proxy=example.invalid"
expect "KO_BIND without a port" fail "KO_BIND=127.0.0.1"
expect "KO_BIND with a port that is not a number" fail "KO_BIND=127.0.0.1:http"
expect "KO_BIND with a port out of range" fail "KO_BIND=127.0.0.1:70000"
expect "KO_BIND with port 0" fail "KO_BIND=127.0.0.1:0"
expect "KO_BIND that is nothing" fail "KO_BIND=banana"
# The default (unset) is 127.0.0.1:8080: healthy only when something answers there.
total=$((total + 1))
if curl -q -s --noproxy '*' --max-time 1 -o /dev/null http://127.0.0.1:8080/healthz 2>/dev/null; then
    echo "skip the default bind (something answers on 8080 here)"
else
    env -i PATH="$PATH" sh "$script" >/dev/null 2>&1
    if [ $? -ne 0 ]; then echo "ok   the default bind is 127.0.0.1:8080 (nothing there: unhealthy)"; else echo "FAIL default"; fails=$((fails + 1)); fi
fi

start_server 127.0.0.1 500
expect "a server that answers 500 is unhealthy" fail "KO_BIND=127.0.0.1:$port"

# IPv6, when this machine has a loopback for it.
if python3 -c 'import socket; s=socket.socket(socket.AF_INET6); s.bind(("::1",0))' 2>/dev/null; then
    start_server ::1 200
    expect "an IPv6 address" ok "KO_BIND=[::1]:$port"
    expect "an IPv6 wildcard is probed through ::1" ok "KO_BIND=[::]:$port"
    expect "an IPv6 address on another port" fail "KO_BIND=[::1]:$((port + 1))"
else
    echo "skip IPv6 (no ::1 here)"
fi

# The images call the script, not a fixed address.
for f in "$here/Dockerfile.server" "$here/Dockerfile.server-omnigraph"; do
    total=$((total + 1))
    if grep -q '127.0.0.1:8080' "$f"; then
        echo "FAIL $(basename "$f") still names 127.0.0.1:8080"
        fails=$((fails + 1))
    elif grep -q 'HEALTHCHECK' "$f" && grep -q 'ko-healthcheck"\]' "$f" \
        && grep -q 'healthcheck.sh /usr/local/bin/ko-healthcheck' "$f"; then
        echo "ok   $(basename "$f") uses ko-healthcheck"
    else
        echo "FAIL $(basename "$f") does not use ko-healthcheck"
        fails=$((fails + 1))
    fi
done

echo "$((total - fails)) of $total passed"
[ "$fails" -eq 0 ]
