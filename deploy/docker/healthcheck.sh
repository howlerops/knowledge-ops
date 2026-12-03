#!/bin/sh
# The image's health check: asks the server's own /healthz on the address it binds (KO_BIND,
# default 127.0.0.1:8080), so a server bound to another port is not reported dead. POSIX sh.
#
# - A wildcard address (0.0.0.0, [::]) is probed through loopback; a specific address is probed
#   as it is, because the server does not listen anywhere else.
# - No proxy is used, whatever http_proxy, HTTPS_PROXY or ALL_PROXY say (the probe never leaves
#   the container), and no curlrc is read.
# - Exit 0 when /healthz answers 2xx, 1 otherwise (also for a KO_BIND that is not host:port).
#
# KO_HEALTHCHECK_TIMEOUT (seconds, default 3) bounds the request.
set -eu

bind="${KO_BIND:-127.0.0.1:8080}"
case "$bind" in
    \[*\]:*)
        host="${bind%%\]:*}]"
        port="${bind##*\]:}"
        ;;
    *:*)
        host="${bind%:*}"
        port="${bind##*:}"
        ;;
    *)
        echo "healthcheck: KO_BIND is not host:port" >&2
        exit 1
        ;;
esac

case "$port" in
    '' | *[!0-9]*)
        echo "healthcheck: KO_BIND has no numeric port" >&2
        exit 1
        ;;
esac
if [ "$port" -lt 1 ] || [ "$port" -gt 65535 ]; then
    echo "healthcheck: KO_BIND port is out of range" >&2
    exit 1
fi

case "$host" in
    0.0.0.0) host=127.0.0.1 ;;
    '[::]') host='[::1]' ;;
    '') host=127.0.0.1 ;;
esac

timeout="${KO_HEALTHCHECK_TIMEOUT:-3}"
case "$timeout" in
    '' | *[!0-9]*) timeout=3 ;;
esac

exec curl -q --fail --silent --show-error --noproxy '*' --max-time "$timeout" \
    "http://$host:$port/healthz" -o /dev/null
