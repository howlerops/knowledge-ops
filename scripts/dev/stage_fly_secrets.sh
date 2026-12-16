#!/usr/bin/env bash
# Copy the dev-request values from the repository's secrets to the Fly app at deploy time, so
# the owner never runs `fly secrets set` for them (deploy-fly.yml, "Stage the dev-request
# values"). The deploy step after it applies what this stages.
#
# usage: scripts/dev/stage_fly_secrets.sh APP
#
# All or none. With KO_DEV_APP_ID, KO_DEV_APP_PRIVATE_KEY and KO_DEV_CALLBACK_SECRET all set and
# well formed, stages them and KO_DEV_REPO (this repository) and KO_UI_CANARY_DIR. With none of
# the three set, stages nothing. With only some, or one that the server would refuse at startup,
# stages nothing and prints a warning naming the value (never the value itself): the deploy goes
# on with the app's own secrets, so a half-filled setup can never stop the server from starting.
#
# Each value goes to `flyctl secrets set --stage NAME=-`, which reads it from standard input
# (at most 64 KiB): never on a command line, never in the log, and the private key keeps its
# line breaks. `flyctl secrets import` is not used here: it cuts a value at a `#`. The order (canary folder, key, App id, repository, callback secret) makes every prefix
# a setup the server starts with, should a call fail part way.
#
# Removing the repository secrets later does not remove the values from Fly (`fly secrets unset`
# does).
#
# Environment: KO_DEV_APP_ID, KO_DEV_APP_PRIVATE_KEY, KO_DEV_CALLBACK_SECRET, GITHUB_REPOSITORY,
# KO_UI_CANARY_DIR (default /data/ui-canary), FLY_API_TOKEN (read by flyctl), KO_DEV_FLYCTL
# (default flyctl; the tests use a stub).
set -euo pipefail

app="${1:?usage: stage_fly_secrets.sh APP}"
flyctl_cmd="${KO_DEV_FLYCTL:-flyctl}"
app_id="${KO_DEV_APP_ID:-}"
key="${KO_DEV_APP_PRIVATE_KEY:-}"
callback="${KO_DEV_CALLBACK_SECRET:-}"
repo="${GITHUB_REPOSITORY:-}"
canary="${KO_UI_CANARY_DIR:-/data/ui-canary}"

skip() { # skip WARNING
  printf '::warning::%s The dev-request values were not copied to Fly; the app keeps its own.\n' "$1"
  exit 0
}

set_count=0
missing=()
for name in KO_DEV_APP_ID KO_DEV_APP_PRIVATE_KEY KO_DEV_CALLBACK_SECRET; do
  if [ -n "${!name:-}" ]; then set_count=$((set_count + 1)); else missing+=("$name"); fi
done
if [ "$set_count" -eq 0 ]; then
  echo "no dev-request secrets in the repository: nothing copied to Fly"
  exit 0
fi
if [ "$set_count" -lt 3 ]; then
  skip "Missing repository secret(s): ${missing[*]}. Set all three or none."
fi

case "$app_id" in
  '' | *[!0-9]* | 0*) skip "KO_DEV_APP_ID must be the App's number (digits only)." ;;
esac
if [ "${#app_id}" -gt 19 ]; then
  skip "KO_DEV_APP_ID must be the App's number (digits only)."
fi

# One line with \n for line breaks is accepted as the server accepts it.
pem="$key"
case "$pem" in
  *$'\n'*) ;;
  *'\n'*) pem="${pem//\\n/$'\n'}" ;;
esac
if ! printf '%s\n' "$pem" | openssl rsa -check -noout >/dev/null 2>&1; then
  skip "KO_DEV_APP_PRIVATE_KEY is not an RSA private key in PEM form (the .pem file GitHub gives for the App)."
fi

case "$callback" in
  *$'\n'* | *$'\r'*) skip "KO_DEV_CALLBACK_SECRET must be one line." ;;
esac
if [ "$(printf '%s' "$callback" | wc -c)" -lt 32 ]; then
  skip "KO_DEV_CALLBACK_SECRET must be at least 32 characters."
fi

if ! printf '%s' "$repo" | grep -Eqx '[A-Za-z0-9-]+/[A-Za-z0-9._-]+'; then
  echo "::error::GITHUB_REPOSITORY is not owner/name."
  exit 1
fi
case "$canary" in
  /*) ;;
  *) echo "::error::KO_UI_CANARY_DIR must be an absolute path."; exit 1 ;;
esac

stage() { # stage NAME (value on standard input)
  "$flyctl_cmd" secrets set --stage --app "$app" "$1=-" >/dev/null
  echo "$1 staged on $app"
}

printf '%s' "$canary" | stage KO_UI_CANARY_DIR
printf '%s' "$pem" | stage KO_DEV_APP_PRIVATE_KEY
printf '%s' "$app_id" | stage KO_DEV_APP_ID
printf '%s' "$repo" | stage KO_DEV_REPO
printf '%s' "$callback" | stage KO_DEV_CALLBACK_SECRET
