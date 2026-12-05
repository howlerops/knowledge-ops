#!/bin/sh
# Fly entrypoint: make the volume writable for the server's user, then drop to that user and
# hand over to the image's own entrypoint (which sets KO_UI_DIR when the image has a UI).
# `exec` all the way: the server ends up as the process that receives SIGTERM.
set -eu

uid=10001
gid=10001
data="${KO_DATA_DIR:-/data}"

if [ "$(id -u)" = 0 ]; then
    mkdir -p "$data"
    # Only when the owner is wrong: a recursive chown of a large volume on every start would
    # be a cost on every cold start.
    if [ "$(stat -c %u "$data")" != "$uid" ]; then
        chown -R "$uid:$gid" "$data"
    fi
    exec setpriv --reuid="$uid" --regid="$gid" --clear-groups -- /usr/local/bin/ko-entrypoint "$@"
fi
exec /usr/local/bin/ko-entrypoint "$@"
