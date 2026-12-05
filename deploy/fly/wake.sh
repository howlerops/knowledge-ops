#!/bin/sh
# The scheduled wake: starts the Machine so duties that fell due while it slept are done
# (an erasure's purge retry, Slack reply deletions, queued work on a durable queue).
#
# Run it from any cron at the period set in KO_WAKE_INTERVAL_SECONDS (or shorter), for example
# hourly. It needs no credential: /healthz is public and answers with a timestamp only.
#
#   APP_URL=https://<app>.fly.dev sh deploy/fly/wake.sh
#
# A request to a stopped Machine makes Fly start it (auto_start_machines) and holds the request
# until it answers: the first answer after a stop takes the cold start (docs/DEPLOY-FLY.md).
# The Machine then does its start-up passes and stays up for KO_EXIT_WHEN_IDLE_SECONDS, longer
# while anything is due. UNVERIFIED on Fly: nothing here has been run against it.
set -eu
: "${APP_URL:?set APP_URL, for example https://my-app.fly.dev}"
exec curl --fail --silent --show-error --max-time "${WAKE_TIMEOUT:-120}" "$APP_URL/healthz"
