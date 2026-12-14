#!/usr/bin/env bash
# Hand a request's pull request to an engineer: mark the open draft pull request with head
# dev/<request id> on this repository ready for review (docs/specs/0222 rule 14). Nothing else.
#
# usage: scripts/dev/ready.sh REQUEST_DIR WORK_DIR
#
# Writes WORK_DIR/pr-url.txt with the pull request's link when it is ready for review, and
# exits 1 with WORK_DIR/reason.txt `ready_failed` otherwise. The workflow then sends
# ready_for_review or ready_failed with scripts/dev/callback.py.
# Environment: GH_TOKEN and GH_REPO (for gh), KO_DEV_GH (gh command; the tests use a stub).
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
request_dir="${1:?usage: ready.sh REQUEST_DIR WORK_DIR}"
work_dir="${2:?usage: ready.sh REQUEST_DIR WORK_DIR}"
mkdir -p "$work_dir"
gh_cmd="${KO_DEV_GH:-gh}"

fail() { # fail MESSAGE
  echo ready_failed >"$work_dir/reason.txt"
  printf '::error::%s\n' "$1"
  exit 1
}

request_id="$(tr -d '\n' <"$request_dir/request_id.txt")"
if ! python3 -c 'import sys; sys.path.insert(0, sys.argv[1]); from common import valid_request_id as v; sys.exit(0 if v(sys.argv[2]) else 1)' "$here" "$request_id"; then
  fail "The request id is not valid."
fi
branch="dev/$request_id"

# One line per open pull request from this repository's own branch: "<draft true|false> <url>".
# A fork can name its branch the same; isCrossRepository leaves those out.
if ! found="$("$gh_cmd" pr list --head "$branch" --state open --json url,isDraft,isCrossRepository \
  --jq '.[] | select(.isCrossRepository == false) | "\(.isDraft) \(.url)"')"; then
  fail "The pull requests of $branch could not be listed."
fi
line="$(printf '%s\n' "$found" | grep -E '^(true|false) https://[A-Za-z0-9.-]+/[A-Za-z0-9._/-]+$' | head -n 1 || true)"
if [ -z "$line" ]; then
  fail "No open pull request for $branch was found."
fi
draft="${line%% *}"
url="${line#* }"
# A pull request an engineer already marked ready is left as it is.
if [ "$draft" = true ] && ! "$gh_cmd" pr ready "$url" >/dev/null; then
  fail "The pull request for $branch could not be marked ready for review."
fi
printf '%s\n' "$url" >"$work_dir/pr-url.txt"
echo "the pull request for $branch is ready for review"
