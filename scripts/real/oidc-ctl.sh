#!/usr/bin/env bash
# Spec 0083: lets the browser test restart Dex and the server in the middle of a run.
# Only oidc.sh starts it, with the environment it exports. Not for use by hand.
#   oidc-ctl.sh dex-restart | server-restart | server-switch nodb|db | dex-kids
set -euo pipefail
: "${WORK:?run scripts/real/oidc.sh}" "${REPO:?}" "${ISSUER_HOST:?}" "${DEX_PORT:?}" "${SRV_PORT:?}" "${UI:?}"
# shellcheck source=scripts/real/oidc-lib.sh
. "$REPO/scripts/real/oidc-lib.sh"
oidc_env
case "${1:-}" in
  dex-restart) dex_restart ;;
  dex-kids) jwks_kids ;;
  server-restart) server_restart ;;
  server-switch) server_stop; server_start "${2:?nodb|db}" ;;
  *) echo "usage: oidc-ctl.sh dex-restart|dex-kids|server-restart|server-switch nodb|db" >&2; exit 2 ;;
esac
