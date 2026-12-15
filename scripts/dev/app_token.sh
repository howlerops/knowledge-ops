#!/usr/bin/env bash
# Choose the token that pushes the branch and opens the pull request (docs/specs/0220 rule 6).
#
# usage: scripts/dev/app_token.sh OUT_DIR
#
# With both KO_DEV_APP_ID and KO_DEV_APP_PRIVATE_KEY set, makes a GitHub App token limited to
# this repository with contents: write and pull_requests: write: a JWT signed with openssl
# (RS256, about ten minutes), then GET /repos/{owner}/{repo}/installation and
# POST /app/installations/{id}/access_tokens. A push made with that token starts CI on the pull
# request, so OUT_DIR/ci.txt says `will_run`. The token is masked in the log.
#
# Otherwise, or when making the App token fails (a warning says so), the token is
# KO_DEV_FALLBACK_TOKEN (the workflow's own github.token) and ci.txt says `needs_a_push`:
# GitHub does not start workflows for a push made with the workflow's own token.
#
# Writes OUT_DIR/token (mode 600) and OUT_DIR/ci.txt. Nothing else is printed about the token.
# Environment: GITHUB_REPOSITORY, KO_DEV_APP_ID, KO_DEV_APP_PRIVATE_KEY, KO_DEV_FALLBACK_TOKEN,
# KO_DEV_GITHUB_API (default https://api.github.com), KO_DEV_CURL (default curl; the tests use a
# stub).
set -euo pipefail

out_dir="${1:?usage: app_token.sh OUT_DIR}"
umask 077
mkdir -p "$out_dir"
api="${KO_DEV_GITHUB_API:-https://api.github.com}"
curl_cmd="${KO_DEV_CURL:-curl}"
repo="${GITHUB_REPOSITORY:-}"

fallback() { # fallback [WARNING]
  if [ -n "${1:-}" ]; then printf '::warning::%s\n' "$1"; fi
  if [ -z "${KO_DEV_FALLBACK_TOKEN:-}" ]; then
    echo "::error::No token to push with."
    exit 1
  fi
  printf '%s' "$KO_DEV_FALLBACK_TOKEN" >"$out_dir/token"
  echo needs_a_push >"$out_dir/ci.txt"
  echo "token: the workflow's own; CI will not start on the pull request until a commit is pushed"
  exit 0
}

if [ -z "${KO_DEV_APP_ID:-}" ] || [ -z "${KO_DEV_APP_PRIVATE_KEY:-}" ]; then
  fallback ""
fi
if ! [[ "$KO_DEV_APP_ID" =~ ^[0-9]{1,20}$ ]]; then
  fallback "KO_DEV_APP_ID is not a number, so the GitHub App was not used."
fi
if ! [[ "$repo" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]]; then
  fallback "GITHUB_REPOSITORY is not set, so the GitHub App was not used."
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
printf '%s\n' "$KO_DEV_APP_PRIVATE_KEY" >"$work/key.pem"

b64url() { openssl base64 -A | tr '+/' '-_' | tr -d '='; }
now="$(date +%s)"
header="$(printf '{"alg":"RS256","typ":"JWT"}' | b64url)"
# Issued a minute in the past for clock drift; expires nine minutes ahead: ten minutes in all.
payload="$(printf '{"iat":%d,"exp":%d,"iss":"%s"}' "$((now - 60))" "$((now + 540))" "$KO_DEV_APP_ID" | b64url)"
if ! signature="$(printf '%s.%s' "$header" "$payload" | openssl dgst -sha256 -sign "$work/key.pem" -binary | b64url)"; then
  fallback "The GitHub App key could not sign, so the App was not used."
fi
jwt="$header.$payload.$signature"
# Headers go through a file so the JWT and the token never appear on a command line.
printf 'Authorization: Bearer %s\nAccept: application/vnd.github+json\nX-GitHub-Api-Version: 2022-11-28\n' "$jwt" >"$work/jwt-headers"

if ! "$curl_cmd" -fsS --max-time 30 -H "@$work/jwt-headers" "$api/repos/$repo/installation" >"$work/installation.json"; then
  fallback "The GitHub App is not installed on this repository, so it was not used."
fi
installation="$(python3 -c 'import json,re,sys; v=json.load(open(sys.argv[1])).get("id"); print(v if isinstance(v,int) and not isinstance(v,bool) else "")' "$work/installation.json" 2>/dev/null || true)"
if [ -z "$installation" ]; then
  fallback "The GitHub App's installation could not be read, so it was not used."
fi

name="${repo#*/}"
printf '{"repositories":["%s"],"permissions":{"contents":"write","pull_requests":"write"}}' "$name" >"$work/ask.json"
if ! "$curl_cmd" -fsS --max-time 30 -X POST -H "@$work/jwt-headers" --data-binary "@$work/ask.json" \
  "$api/app/installations/$installation/access_tokens" >"$work/token.json"; then
  fallback "The GitHub App token could not be made, so the App was not used."
fi
token="$(python3 -c 'import json,re,sys; v=json.load(open(sys.argv[1])).get("token"); print(v if isinstance(v,str) and re.fullmatch(r"[A-Za-z0-9_]{20,255}", v) else "")' "$work/token.json" 2>/dev/null || true)"
if [ -z "$token" ]; then
  fallback "The GitHub App token could not be read, so the App was not used."
fi
echo "::add-mask::$token"
printf '%s' "$token" >"$out_dir/token"
echo will_run >"$out_dir/ci.txt"
echo "token: the GitHub App's, limited to this repository; CI will run on the pull request"
