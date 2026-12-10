#!/bin/sh
# Starts the server. Serves the web UI from /opt/ko/ui only when the image was built with one
# (the directory must contain index.html). An unset KO_UI_DIR means the API alone.
set -eu

if [ -z "${KO_UI_DIR:-}" ] && [ -f /opt/ko/ui/index.html ]; then
    KO_UI_DIR=/opt/ko/ui
    export KO_UI_DIR
fi

exec "$@"
