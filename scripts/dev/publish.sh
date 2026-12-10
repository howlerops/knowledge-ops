#!/usr/bin/env bash
# Apply the guarded patch on a new branch, push it and open a draft pull request.
# Runs in the one job that holds a token able to push. Never merges, never marks ready.
#
# usage: scripts/dev/publish.sh REQUEST_DIR AGENT_DIR CHECK_DIR WORK_DIR   (from the repo root)
#
#   REQUEST_DIR  rebuilt in this job from the dispatch inputs (not taken from the agent job)
#   AGENT_DIR    changes.patch and summary.md from the agent job (untrusted)
#   CHECK_DIR    outcome.txt and tail.txt from the check job
#   WORK_DIR     receives pr-title.txt, pr-body.md, branch.txt, pr-url.txt, reason.txt
#
# Environment: GH_TOKEN (for gh), KO_DEV_BASE (branch the pull request targets),
# KO_DEV_REMOTE_URL (default: https://github.com/$GITHUB_REPOSITORY), KO_DEV_AUTH_HEADER
# (the extra header that carries the token, built by the workflow), KO_DEV_GH (gh command).
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
request_dir="${1:?usage}"
agent_dir="${2:?usage}"
check_dir="${3:?usage}"
work_dir="${4:?usage}"
mkdir -p "$work_dir"
gh_cmd="${KO_DEV_GH:-gh}"

fail() { # fail REASON MESSAGE
  printf '%s\n' "$1" >"$work_dir/reason.txt"
  printf '::error::%s\n' "$2"
  exit 1
}

request_id="$(tr -d '\n' <"$request_dir/request_id.txt")"
if ! python3 -c 'import sys; sys.path.insert(0, sys.argv[1]); from common import valid_request_id as v; sys.exit(0 if v(sys.argv[2]) else 1)' "$here" "$request_id"; then
  fail invalid_request "The request id is not valid."
fi
branch="dev/$request_id"
base="${KO_DEV_BASE:?KO_DEV_BASE is not set}"
remote="${KO_DEV_REMOTE_URL:-https://github.com/${GITHUB_REPOSITORY:?}}"
patch="$agent_dir/changes.patch"

# Guard first: nothing is applied, committed or pushed for a refused patch.
if ! python3 "$here/guard_patch.py" "$patch"; then
  fail patch_refused "The patch was refused by scripts/dev/guard_patch.py. Nothing was pushed."
fi

if ! git apply --index --whitespace=nowarn "$patch"; then
  fail patch_does_not_apply "The patch does not apply to the current checkout. Nothing was pushed."
fi
if ! python3 "$here/guard_patch.py" "$patch" --tree .; then
  fail patch_refused "The applied patch was refused by scripts/dev/guard_patch.py. Nothing was pushed."
fi

python3 "$here/build_pr_body.py" "$request_dir" "$agent_dir/summary.md" "$check_dir" "$work_dir"
mv "$work_dir/title.txt" "$work_dir/pr-title.txt"
mv "$work_dir/body.md" "$work_dir/pr-body.md"

git switch -q -c "$branch"
git -c user.name="ko-dev-request" -c user.email="ko-dev-request@users.noreply.github.com" \
  -c core.hooksPath=/dev/null \
  commit -q -F - <<MSG
Dev request $request_id

Change made by the dev-request workflow from a change request in the app.
Review it like any other change.
MSG
printf '%s\n' "$branch" >"$work_dir/branch.txt"

push=(git)
if [ -n "${KO_DEV_AUTH_HEADER:-}" ]; then
  push+=(-c "http.https://github.com/.extraheader=$KO_DEV_AUTH_HEADER")
fi
# No force: an existing branch for this request id makes this fail rather than be rewritten.
if ! "${push[@]}" push -q "$remote" "HEAD:refs/heads/$branch"; then
  fail push_failed "Pushing the branch failed (does dev/$request_id already exist?)."
fi

url=""
if ! url="$("$gh_cmd" pr create --draft --head "$branch" --base "$base" \
  --title "$(cat "$work_dir/pr-title.txt")" --body-file "$work_dir/pr-body.md")"; then
  fail pull_request_failed "The branch was pushed but the pull request could not be opened."
fi
url="$(printf '%s\n' "$url" | tail -n 1 | tr -d '\r')"
if ! printf '%s' "$url" | grep -Eq '^https://[A-Za-z0-9.-]+/[A-Za-z0-9._/-]+$'; then
  url=""
fi
printf '%s\n' "$url" >"$work_dir/pr-url.txt"
echo "opened draft pull request for $branch"
