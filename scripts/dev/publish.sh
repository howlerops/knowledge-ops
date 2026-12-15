#!/usr/bin/env bash
# Apply the guarded patch, push it and open a draft pull request (build), or push a new commit
# to the request's existing branch and comment on its pull request (revise, docs/specs/0222
# rule 11). Runs in the one job that holds a token able to push. Never merges, never marks ready.
#
# usage: scripts/dev/publish.sh REQUEST_DIR AGENT_DIR CHECK_DIR WORK_DIR
#        (build: from the repository root; revise: from the fetched branch, scripts from the base)
#
#   REQUEST_DIR  rebuilt in this job from the dispatch inputs (not taken from the agent job):
#                request_id.txt, action.txt, lane.txt and the text files
#   AGENT_DIR    changes.patch and summary.md from the agent job (untrusted)
#   CHECK_DIR    outcome.txt and tail.txt from the check job
#   WORK_DIR     receives pr-title.txt, pr-body.md or comment.md, branch.txt, pr-url.txt,
#                head.txt, reason.txt
#
# Environment: GH_TOKEN (for gh), KO_DEV_BASE (branch the pull request targets),
# KO_DEV_REMOTE_URL (default: https://github.com/$GITHUB_REPOSITORY), KO_DEV_AUTH_HEADER
# (the extra header that carries the token, built by the workflow), KO_DEV_GH (gh command),
# KO_DEV_CI (`will_run` or `needs_a_push`, from app_token.sh), KO_DEV_EXPECTED_HEAD_FILE
# (revise: the branch head the agent worked on), KO_DEV_RUN_URL (revise: for the comment).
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
action="$(tr -d '\n' <"$request_dir/action.txt" 2>/dev/null || echo build)"
lane="$(tr -d '\n' <"$request_dir/lane.txt" 2>/dev/null || echo ui)"
case "$action" in build | revise) ;; *) fail invalid_request "The action is not build or revise." ;; esac
case "$lane" in ui | wide) ;; *) fail invalid_request "The lane is not ui or wide." ;; esac
branch="dev/$request_id"
base="${KO_DEV_BASE:?KO_DEV_BASE is not set}"
remote="${KO_DEV_REMOTE_URL:-https://github.com/${GITHUB_REPOSITORY:?}}"
patch="$agent_dir/changes.patch"
safe_git() { git -c core.hooksPath=/dev/null -c core.fsmonitor=false "$@"; }

guard() { # guard [--tree DIR]: patch_refused or outside_lane
  local status=0
  python3 "$here/guard_patch.py" "$patch" --lane "$lane" "$@" || status=$?
  if [ "$status" -eq 3 ]; then
    fail outside_lane "The change went beyond the app's screens (apps/ui/). Nothing was pushed."
  elif [ "$status" -ne 0 ]; then
    fail patch_refused "The patch was refused by scripts/dev/guard_patch.py. Nothing was pushed."
  fi
}

# A revise works on the branch head the agent worked on, or not at all.
if [ "$action" = revise ]; then
  expected="$(head -n 1 "${KO_DEV_EXPECTED_HEAD_FILE:?KO_DEV_EXPECTED_HEAD_FILE is not set}" | tr -cd '0-9a-f')"
  if [ -z "$expected" ] || [ "$(safe_git rev-parse --verify HEAD)" != "$expected" ]; then
    fail branch_changed "This tree is not the branch head the agent worked on. Nothing was pushed."
  fi
fi

# Guard first: nothing is applied, committed or pushed for a refused patch.
guard
if ! safe_git apply --index --whitespace=nowarn "$patch"; then
  fail patch_does_not_apply "The patch does not apply to the current checkout. Nothing was pushed."
fi
guard --tree .

push=(safe_git)
if [ -n "${KO_DEV_AUTH_HEADER:-}" ]; then
  push+=(-c "http.https://github.com/.extraheader=$KO_DEV_AUTH_HEADER")
fi

if [ "$action" = revise ]; then
  safe_git -c user.name="ko-dev-request" -c user.email="ko-dev-request@users.noreply.github.com" \
    commit -q -F - <<MSG
Dev request $request_id, follow-up

Change made by the dev-request workflow from a follow-up in the app.
Review it like any other change.
MSG
  # The branch must still be where the agent found it; the push is fast forward only (no force).
  now="$("${push[@]}" ls-remote "$remote" "refs/heads/$branch" | cut -f1)"
  if [ "$now" != "$expected" ]; then
    fail branch_changed "Someone changed $branch meanwhile. Nothing was pushed."
  fi
  if ! "${push[@]}" push -q "$remote" "HEAD:refs/heads/$branch"; then
    fail push_failed "Pushing to $branch failed. Nothing else was done."
  fi
  printf '%s\n' "$branch" >"$work_dir/branch.txt"
  safe_git rev-parse --verify HEAD >"$work_dir/head.txt"
  url=""
  # A fork can name its branch the same; isCrossRepository leaves those out.
  if ! url="$("$gh_cmd" pr list --head "$branch" --state open --json url,isCrossRepository \
    --jq '[.[] | select(.isCrossRepository == false)][0].url // empty')"; then
    url=""
  fi
  url="$(printf '%s\n' "$url" | tail -n 1 | tr -d '\r')"
  if ! printf '%s' "$url" | grep -Eq '^https://[A-Za-z0-9.-]+/[A-Za-z0-9._/-]+$'; then
    fail pull_request_failed "The commit was pushed but no open pull request for $branch was found."
  fi
  python3 "$here/build_pr_body.py" --comment "$request_dir" "$agent_dir/summary.md" "$check_dir" "$work_dir" "${KO_DEV_RUN_URL:-}"
  if ! "$gh_cmd" pr comment "$url" --body-file "$work_dir/comment.md" >/dev/null; then
    fail pull_request_failed "The commit was pushed but the pull request could not be told."
  fi
  printf '%s\n' "$url" >"$work_dir/pr-url.txt"
  echo "pushed a follow-up to $branch and commented on its pull request"
  exit 0
fi

python3 "$here/build_pr_body.py" "$request_dir" "$agent_dir/summary.md" "$check_dir" "$work_dir" "${KO_DEV_CI:-}"
mv "$work_dir/title.txt" "$work_dir/pr-title.txt"
mv "$work_dir/body.md" "$work_dir/pr-body.md"

safe_git switch -q -c "$branch"
safe_git -c user.name="ko-dev-request" -c user.email="ko-dev-request@users.noreply.github.com" \
  commit -q -F - <<MSG
Dev request $request_id

Change made by the dev-request workflow from a change request in the app.
Review it like any other change.
MSG
printf '%s\n' "$branch" >"$work_dir/branch.txt"
safe_git rev-parse --verify HEAD >"$work_dir/head.txt"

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
