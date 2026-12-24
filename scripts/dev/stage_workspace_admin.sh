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
# Environment: KO_WORKSPACE_ADMIN_EMAIL, FLY_API_TOKEN (read by flyctl), KO_DEV_FLYCTL (default
# flyctl; the tests use a stub).
set -euo pipefail

app="${1:?usage: stage_workspace_admin.sh APP}"
flyctl_cmd="${KO_DEV_FLYCTL:-flyctl}"
email="${KO_WORKSPACE_ADMIN_EMAIL:-}"

if [ -z "$email" ]; then
  echo "no repository secret KO_WORKSPACE_ADMIN_EMAIL: no second workspace is asked for"
  exit 0
fi
case "$email" in
  *[[:space:]]* | *@*@* | @* | *@ | *@.* | *. ) ok=no ;;
  *@*.*) ok=yes ;;
  *) ok=no ;;
esac
if [ "$ok" = no ]; then
  echo "::warning::KO_WORKSPACE_ADMIN_EMAIL is not one email address, with nothing around it. It was not copied to Fly."
  exit 0
fi
printf '%s' "$email" | "$flyctl_cmd" secrets set --stage --app "$app" "KO_WORKSPACE_ADMIN_EMAIL=-" >/dev/null
echo "KO_WORKSPACE_ADMIN_EMAIL staged on $app"
