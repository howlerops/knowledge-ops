#!/usr/bin/env bash
# Run the configured coding agent on one validated request and capture its work as a patch.
#
# usage: scripts/dev/run_agent.sh REQUEST_DIR OUT_DIR
#        (run from the tree the agent works in: the repository root for a build, the fetched
#        branch for a revise; this script and the prompt always come from the base checkout)
#
#   REQUEST_DIR  the files from prepare_request.py, outside the repo
#   OUT_DIR      receives prompt.md, changes.patch, summary.md, reason.txt; outside the repo
#
# Environment (owner's choice, never read here beyond use):
#   KO_DEV_AGENT_CMD      shell command that runs the agent. The prompt is on its standard input
#                         and in the file named by KO_DEV_PROMPT_FILE. Its standard output is the
#                         summary. It runs with the repository as the working directory.
#   KO_DEV_AGENT_KEY      the model key. Visible to the agent command and to nothing else.
#   KO_DEV_AGENT_TIMEOUT  limit for the command, default 25m.
#   KO_DEV_AGENT_MAX_TURNS  most turns the agent may take: a whole number 1 to 200, default 40
#                         (repository variable). Exported to the agent command, which passes it
#                         on (for a Claude Code style CLI: --max-turns "$KO_DEV_AGENT_MAX_TURNS").
#                         Anything else is refused with invalid_request.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
request_dir="${1:?usage: run_agent.sh REQUEST_DIR OUT_DIR}"
out_dir="${2:?usage: run_agent.sh REQUEST_DIR OUT_DIR}"
mkdir -p "$out_dir"

fail() { # fail REASON MESSAGE
  printf '%s\n' "$1" >"$out_dir/reason.txt"
  printf '::error::%s\n' "$2"
  exit 1
}

if [ -z "${KO_DEV_AGENT_CMD:-}" ]; then
  fail not_configured "No agent is configured: set the repository variable KO_DEV_AGENT_CMD (and the secret KO_DEV_AGENT_KEY). See docs/DEV-REQUESTS.md. Nothing was opened."
fi

turns="${KO_DEV_AGENT_MAX_TURNS:-}"
if [ -z "$turns" ]; then
  turns=40
fi
if ! [[ "$turns" =~ ^[1-9][0-9]{0,2}$ ]] || [ "$turns" -gt 200 ]; then
  fail invalid_request "KO_DEV_AGENT_MAX_TURNS must be a whole number from 1 to 200. Nothing was opened."
fi
export KO_DEV_AGENT_MAX_TURNS="$turns"

# Git commands here run in a tree the agent has just written to: switch off hooks and the
# file-system monitor, which are the two ways a repository setting can run a program.
safe_git() { git -c core.hooksPath=/dev/null -c core.fsmonitor=false "$@"; }

base="$(safe_git rev-parse --verify HEAD)"
python3 "$here/build_prompt.py" "$request_dir" >"$out_dir/prompt.md"

export KO_DEV_PROMPT_FILE="$out_dir/prompt.md"
export KO_DEV_REQUEST_DIR="$request_dir"
status=0
timeout "${KO_DEV_AGENT_TIMEOUT:-25m}" bash -c "$KO_DEV_AGENT_CMD" \
  <"$out_dir/prompt.md" >"$out_dir/agent-stdout.txt" 2>"$out_dir/agent-stderr.txt" || status=$?
# The step log is masked for secrets by the runner; the files are not, so only the log gets stderr.
tail -n 40 "$out_dir/agent-stderr.txt" || true
rm -f "$out_dir/agent-stderr.txt"
if [ "$status" -ne 0 ]; then
  rm -f "$out_dir/agent-stdout.txt"
  fail agent_failed "The agent command failed (exit status $status). Nothing was opened."
fi

# The summary is quoted in a pull request: keep the end of it, and never the key.
python3 - "$out_dir/agent-stdout.txt" "$out_dir/summary.md" <<'PY'
import os, sys
text = open(sys.argv[1], encoding="utf-8", errors="replace").read()
key = os.environ.get("KO_DEV_AGENT_KEY", "")
if key:
    text = text.replace(key, "***")
text = text.replace("\x00", "")
if len(text) > 6000:
    text = "(start cut)\n" + text[-6000:]
open(sys.argv[2], "w", encoding="utf-8").write(text.strip() + "\n")
PY
rm -f "$out_dir/agent-stdout.txt"

safe_git add -A
safe_git diff --cached --binary --full-index --no-renames "$base" >"$out_dir/changes.patch"
if [ ! -s "$out_dir/changes.patch" ]; then
  fail no_changes "The agent changed nothing. Nothing was opened."
fi
echo "patch: $(wc -c <"$out_dir/changes.patch") bytes, $(safe_git diff --cached --name-only "$base" | wc -l) files"
