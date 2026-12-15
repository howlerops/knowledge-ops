#!/usr/bin/env bash
# Fetch a request's branch, dev/<request id>, into its own directory (docs/specs/0222 rule 11).
# The workspace keeps the checkout of github.sha, and every script runs from there; the agent,
# the patch, the check and the push work in the fetched tree.
#
# usage: scripts/dev/fetch_branch.sh REQUEST_DIR DEST HEAD_FILE [EXPECTED_HEAD_FILE]
#
#   REQUEST_DIR         request_id.txt from prepare_request.py (the id is never an input expression)
#   DEST                a new directory that receives the branch, checked out detached
#   HEAD_FILE           receives the branch head (branch_head.txt)
#   EXPECTED_HEAD_FILE  the head the agent worked on; a different head now is `branch_changed`
#
# Writes REQUEST_DIR/../reason.txt (`branch_changed`) when the branch is gone or moved.
# Environment: KO_DEV_REMOTE_URL (default https://github.com/$GITHUB_REPOSITORY) and
# KO_DEV_AUTH_HEADER (the extra header that carries a token, used for this fetch only).
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
request_dir="${1:?usage}"
dest="${2:?usage}"
head_file="${3:?usage}"
expected_file="${4:-}"
reason_file="$(dirname "$request_dir")/reason.txt"

fail() { # fail REASON MESSAGE
  printf '%s\n' "$1" >"$reason_file"
  printf '::error::%s\n' "$2"
  exit 1
}

request_id="$(tr -d '\n' <"$request_dir/request_id.txt")"
if ! python3 -c 'import sys; sys.path.insert(0, sys.argv[1]); from common import valid_request_id as v; sys.exit(0 if v(sys.argv[2]) else 1)' "$here" "$request_id"; then
  fail invalid_request "The request id is not valid."
fi
branch="dev/$request_id"
remote="${KO_DEV_REMOTE_URL:-https://github.com/${GITHUB_REPOSITORY:?}}"

safe_git() { git -c core.hooksPath=/dev/null -c core.fsmonitor=false "$@"; }
mkdir -p "$dest" "$(dirname "$head_file")"
safe_git -C "$dest" init -q --object-format=sha256 .
fetch=(safe_git -C "$dest")
if [ -n "${KO_DEV_AUTH_HEADER:-}" ]; then
  fetch+=(-c "http.https://github.com/.extraheader=$KO_DEV_AUTH_HEADER")
fi
if ! "${fetch[@]}" fetch -q --depth=1 "$remote" "refs/heads/$branch"; then
  fail branch_changed "The branch $branch could not be fetched. Nothing was changed."
fi
safe_git -C "$dest" checkout -q --detach FETCH_HEAD
head="$(safe_git -C "$dest" rev-parse --verify HEAD)"
if [ -n "$expected_file" ]; then
  expected="$(head -n 1 "$expected_file" | tr -cd '0-9a-f')"
  if [ "$head" != "$expected" ]; then
    fail branch_changed "The branch $branch changed after the agent started. Nothing was pushed."
  fi
fi
printf '%s\n' "$head" >"$head_file"
echo "fetched $branch at $head"
