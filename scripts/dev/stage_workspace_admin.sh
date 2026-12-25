#!/usr/bin/env bash
# Copy the address of the second workspace's admin (spec 0236) from the repository's secret to the
# Fly app at deploy time (deploy-fly.yml), so the owner never runs `fly secrets set` for it. The
# deploy step after it applies what this stages; the server then makes the workspace at its start,
# once. That is the switch: without the repository secret nothing is staged and nothing is made.
#
# usage: scripts/dev/stage_workspace_admin.sh APP
#
# The address goes to `flyctl secrets set --stage NAME=-`, which reads it from standard input: it is
# a person's, so it is never on a command line or in the log. A value that is not one address stages
# nothing and prints a warning without it. Removing the repository secret later does not remove the
# value from Fly (`fly secrets unset` does), and neither removes the workspace.
#
# KO_BOOTSTRAP_ADMIN_MOVE_TO (spec 0237, optional) is staged the same way: the new address of the
# sample workspace's member who has the address above, so that the address is free.
#
# Environment: KO_WORKSPACE_ADMIN_EMAIL, KO_BOOTSTRAP_ADMIN_MOVE_TO, FLY_API_TOKEN (read by flyctl), KO_DEV_FLYCTL (default
# flyctl; the tests use a stub).
set -euo pipefail

app="${1:?usage: stage_workspace_admin.sh APP}"
flyctl_cmd="${KO_DEV_FLYCTL:-flyctl}"

# stage NAME VALUE: 1 when the value is not one address (nothing is staged then).
stage() {
  case "$2" in
    *[[:space:]]* | *@*@* | @* | *@ | *@.* | *. ) ok=no ;;
    *@*.*) ok=yes ;;
    *) ok=no ;;
  esac
  if [ "$ok" = no ]; then
    echo "::warning::$1 is not one email address, with nothing around it. It was not copied to Fly."
    return 1
  fi
  printf '%s' "$2" | "$flyctl_cmd" secrets set --stage --app "$app" "$1=-" >/dev/null
  echo "$1 staged on $app"
}

if [ -z "${KO_WORKSPACE_ADMIN_EMAIL:-}" ]; then
  echo "no repository secret KO_WORKSPACE_ADMIN_EMAIL: no second workspace is asked for"
  exit 0
fi
# The move first: without it the server would refuse the other address, so a bad value stages neither.
if [ -n "${KO_BOOTSTRAP_ADMIN_MOVE_TO:-}" ]; then
  stage KO_BOOTSTRAP_ADMIN_MOVE_TO "$KO_BOOTSTRAP_ADMIN_MOVE_TO" || exit 0
fi
stage KO_WORKSPACE_ADMIN_EMAIL "$KO_WORKSPACE_ADMIN_EMAIL" || exit 0
